use crate::animated::{self, AnimationClip, DecodedArt, Fit};
use crate::gravity::{lens_warp, LensFocus, MIN_VISIBLE_PULL};
use crate::relief;
use eframe::egui::{self, TextureHandle, TextureId, TextureOptions};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// One frame may be delayed by at most this much. If the app was occluded or
/// its thread stalled, playback resumes around where it stopped instead of
/// skipping through many frames at once.
const MAX_CLOCK_STEP: Duration = Duration::from_millis(250);

/// Unused thumbnails stay available across screen changes until their
/// approximate decoded memory exceeds this budget. The artwork being drawn in
/// the current pass is always kept; at most one new animation decode starts
/// per pass so a shelf of animated sleeves cannot block in a single frame.
const THUMB_CACHE_BUDGET: usize = 128 * 1024 * 1024;
/// The catalogue must paint immediately. At most this many thumbnail decoders
/// run at once; everything else waits in the UI queue and fills in over later
/// frames.
const MAX_CONCURRENT_THUMB_DECODES: usize = 2;

/// Decoded sleeves are reused in memory. Entries are touched while they are
/// painted; `end_frame` evicts untouched entries only when over budget. The
/// main cover has the usual base/relit pair, while an original-pixels animation
/// updates one texture in place as its clock selects each decoded frame.
pub struct ArtStore {
    main: Option<MainCover>,
    thumbs: HashMap<String, ThumbEntry>,
    failures: HashMap<String, u64>,
    main_failure: Option<(String, u64)>,
    frame: u64,
    reduced_motion: bool,
    animation_decode_used: bool,
    thumb_tx: Sender<ThumbDecoded>,
    thumb_rx: Receiver<ThumbDecoded>,
    thumb_queue: VecDeque<ThumbRequest>,
    /// Requests the page marked as currently visible (main cover, selected
    /// spread). These start before ordinary shelf thumbnails, while each queue
    /// still keeps its own FIFO order.
    thumb_priority_queue: VecDeque<ThumbRequest>,
    pending_thumbs: HashSet<String>,
    thumb_generation: u64,
    thumb_in_flight: usize,
}

struct ThumbRequest {
    key: String,
    path: String,
    size: u32,
    generation: u64,
    ctx: egui::Context,
}

enum ThumbImage {
    Static(egui::ColorImage),
    Animated(AnimationClip),
}

struct ThumbDecoded {
    key: String,
    generation: u64,
    image: Option<ThumbImage>,
}

impl Default for ArtStore {
    fn default() -> Self {
        let (thumb_tx, thumb_rx) = mpsc::channel();
        Self {
            main: None,
            thumbs: HashMap::new(),
            failures: HashMap::new(),
            main_failure: None,
            frame: 0,
            reduced_motion: false,
            animation_decode_used: false,
            thumb_tx,
            thumb_rx,
            thumb_queue: VecDeque::new(),
            thumb_priority_queue: VecDeque::new(),
            pending_thumbs: HashSet::new(),
            thumb_generation: 0,
            thumb_in_flight: 0,
        }
    }
}

struct ThumbEntry {
    texture: TextureHandle,
    last_used: u64,
    /// Approximate CPU frames plus the uploaded texture bytes.
    weight: usize,
    player: Option<AnimationPlayer>,
}

/// Take the next thumbnail to decode. Priority requests always run first;
/// requests inside one queue keep the order in which the page asked for them.
fn next_queued_request(
    priority: &mut VecDeque<ThumbRequest>,
    normal: &mut VecDeque<ThumbRequest>,
) -> Option<ThumbRequest> {
    priority.pop_front().or_else(|| normal.pop_front())
}

struct AnimationPlayer {
    clip: AnimationClip,
    texture: TextureHandle,
    index: usize,
    elapsed_ms: u64,
    last_tick: Option<Instant>,
    running: bool,
}

impl AnimationPlayer {
    fn new(clip: AnimationClip, texture: TextureHandle) -> Self {
        Self {
            clip,
            texture,
            index: 0,
            elapsed_ms: 0,
            last_tick: None,
            running: false,
        }
    }

    /// Advance from a monotonic UI timestamp and return the delay to the next
    /// frame. Only this path requests a repaint. A paused/reduced/finished
    /// player (and every single-frame GIF) schedules nothing.
    fn sync(&mut self, now: Instant, reduced: bool) -> Option<Duration> {
        if !self.clip.is_animated() {
            return None;
        }
        if reduced {
            self.elapsed_ms = 0;
            self.last_tick = None;
            self.running = false;
            if self.index != 0 {
                self.index = 0;
                self.texture
                    .set(self.clip.frame(0).clone(), TextureOptions::LINEAR);
            }
            return None;
        }
        if !self.running {
            self.running = true;
            self.last_tick = Some(now);
        } else if let Some(last) = self.last_tick {
            let step = now.saturating_duration_since(last).min(MAX_CLOCK_STEP);
            self.elapsed_ms = self.elapsed_ms.saturating_add(step.as_millis() as u64);
            self.last_tick = Some(now);
        }
        let (index, next) = self.clip.frame_at(self.elapsed_ms);
        if index != self.index {
            self.texture
                .set(self.clip.frame(index).clone(), TextureOptions::LINEAR);
            self.index = index;
        }
        if next.is_none() {
            self.running = false;
        }
        next
    }
}

struct MainCover {
    key: String,
    rgb: Vec<u8>,
    width: u32,
    height: u32,
    aspect: f32,
    base: TextureHandle,
    lit: Option<TextureHandle>,
    shaded: Option<egui::ColorImage>,
    lens: Option<TextureHandle>,
    lens_key: String,
    light_key: String,
    /// Present for animated originals and single-frame GIFs: the old page
    /// always kept GIF on its original pixels and never relief-lit any
    /// explicitly animated WebP/APNG.
    original_animation: Option<AnimationPlayer>,
}

impl MainCover {
    fn ensure_lit(
        &mut self,
        ctx: &egui::Context,
        depth: f32,
        intensity: f32,
        breath: f32,
    ) -> Option<TextureHandle> {
        // Quantize the breathing light so most frames reuse the same texture.
        // The settings store depth as 0..100; it is normalized only inside
        // relight. The cache key must use those same units, otherwise every
        // depth above 1 looked identical and a changed depth kept stale light.
        let bucket = (breath.clamp(-1.0, 1.0) * 24.0).round() as i32;
        let light_key = format!(
            "{:.3}:{:.3}:{}",
            depth.clamp(0.0, 100.0),
            intensity.clamp(0.0, 1.0),
            bucket
        );
        if self.lit.is_none() || self.light_key != light_key {
            let image = relief::relight(
                &self.rgb,
                self.width,
                self.height,
                depth,
                intensity,
                bucket as f32 / 24.0,
            );
            self.shaded = Some(image.clone());
            if let Some(texture) = &mut self.lit {
                texture.set(image, TextureOptions::LINEAR);
            } else {
                self.lit = Some(ctx.load_texture(
                    format!("muran-relief-{}", self.key),
                    image,
                    TextureOptions::LINEAR,
                ));
            }
            self.light_key = light_key;
            self.lens_key.clear();
        }
        self.lit.clone()
    }
}

impl ArtStore {
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.reduced_motion = reduced;
    }

    /// Drop caches immediately when a window/view stops being shown.
    pub fn clear(&mut self) {
        self.main = None;
        self.thumbs.clear();
        self.failures.clear();
        self.main_failure = None;
        self.animation_decode_used = false;
        // Results from older decoders are ignored, including ones still in
        // flight, so a stale texture can never appear after leaving the view.
        self.thumb_generation = self.thumb_generation.wrapping_add(1);
        self.pending_thumbs.clear();
        self.thumb_queue.clear();
        self.thumb_priority_queue.clear();
        self.thumb_in_flight = 0;
    }

    /// Advance the paint generation and keep recently used thumbnails cached.
    /// Over-budget memory is reclaimed from the least recently used entries
    /// that were not painted this pass. The selected room cover is kept until
    /// it is replaced or `clear` releases a hidden view.
    pub fn end_frame(&mut self) {
        let finished = self.frame;
        self.frame = self.frame.wrapping_add(1);
        self.animation_decode_used = false;
        let mut total = self
            .thumbs
            .values()
            .fold(0usize, |total, entry| total.saturating_add(entry.weight));
        if total > THUMB_CACHE_BUDGET {
            let mut unused: Vec<(u64, usize, String)> = self
                .thumbs
                .iter()
                .filter(|(_, entry)| entry.last_used != finished)
                .map(|(key, entry)| (entry.last_used, entry.weight, key.clone()))
                .collect();
            unused.sort_by_key(|(last_used, _, _)| *last_used);
            for (_, weight, key) in unused {
                if total <= THUMB_CACHE_BUDGET {
                    break;
                }
                if self.thumbs.remove(&key).is_some() {
                    total = total.saturating_sub(weight);
                }
            }
        }
        self.failures.retain(|_, used| *used == finished);
        if self
            .main_failure
            .as_ref()
            .is_some_and(|(_, used)| *used != finished)
        {
            self.main_failure = None;
        }
    }

    fn reserve_animation_decode(&mut self, ctx: &egui::Context) -> bool {
        if self.animation_decode_used {
            ctx.request_repaint();
            return false;
        }
        self.animation_decode_used = true;
        true
    }

    fn load_main(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        load: impl FnOnce() -> Option<relief::RoomPreview>,
    ) -> bool {
        let frame = self.frame;
        if let Some(main) = self.main.as_mut() {
            if main.key == key {
                return true;
            }
        }
        if let Some((failed_key, used)) = self.main_failure.as_mut() {
            if failed_key == key {
                *used = frame;
                return false;
            }
        }
        self.main = None;
        self.main_failure = None;
        if animated::may_be_animated(key) && !self.reserve_animation_decode(ctx) {
            return false;
        }
        match animated::probe_file(key, Fit::Contain(512)) {
            DecodedArt::Animated(clip) => {
                let aspect = clip.aspect();
                let base = ctx.load_texture(
                    format!("muran-art-{key}"),
                    clip.frame(0).clone(),
                    TextureOptions::LINEAR,
                );
                let player = AnimationPlayer::new(clip, base.clone());
                self.main = Some(MainCover {
                    key: key.to_owned(),
                    rgb: Vec::new(),
                    width: 0,
                    height: 0,
                    aspect,
                    base,
                    lit: None,
                    shaded: None,
                    lens: None,
                    lens_key: String::new(),
                    light_key: String::new(),
                    original_animation: Some(player),
                });
                return true;
            }
            DecodedArt::Rejected => {
                self.main_failure = Some((key.to_owned(), frame));
                return false;
            }
            DecodedArt::NotAnimated => {}
        }
        let Some(preview) = load() else {
            self.main_failure = Some((key.to_owned(), frame));
            return false;
        };
        let relief::RoomPreview {
            width,
            height,
            aspect,
            rgb,
        } = preview;
        let image = relief::relight(&rgb, width, height, 0.01, 0.0, 0.0);
        let base = ctx.load_texture(format!("muran-art-{key}"), image, TextureOptions::LINEAR);
        self.main = Some(MainCover {
            key: key.to_owned(),
            rgb,
            width,
            height,
            aspect,
            base,
            lit: None,
            shaded: None,
            lens: None,
            lens_key: String::new(),
            light_key: String::new(),
            original_animation: None,
        });
        true
    }

    /// Decode the room artwork before layout so its original proportions can
    /// choose the painted rectangle. The same decoded frame is reused by
    /// `main` below.
    pub fn main_dimensions(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        load: impl FnOnce() -> Option<relief::RoomPreview>,
    ) -> Option<f32> {
        if !self.load_main(ctx, key, load) {
            return None;
        }
        self.main.as_ref().map(|cover| cover.aspect)
    }

    /// Return the texture for the large listening-room artwork. Still covers
    /// use the optional relit texture. Animated originals stay on their own
    /// pixels regardless of the relief setting, just as the old page kept
    /// them in an ordinary `<img>`.
    pub fn main(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        load: impl FnOnce() -> Option<relief::RoomPreview>,
        relief: bool,
        depth: f32,
        intensity: f32,
        breath: f32,
        lens: Option<LensFocus>,
    ) -> Option<TextureId> {
        if !self.load_main(ctx, key, load) {
            return None;
        }
        let reduced = self.reduced_motion;
        if let Some(cover) = self.main.as_mut() {
            if let Some(player) = &mut cover.original_animation {
                if let Some(delay) = player.sync(Instant::now(), reduced) {
                    ctx.request_repaint_after(delay);
                }
                return Some(player.texture.id());
            }
        }
        let cover = self.main.as_mut()?;
        let texture = if relief {
            cover.ensure_lit(ctx, depth, intensity, breath)
        } else {
            cover.lens_key.clear();
            None
        };
        if relief {
            if let Some(focus) = lens.filter(|focus| {
                focus.strength >= MIN_VISIBLE_PULL && depth.is_finite() && depth > 0.0
            }) {
                let key = format!(
                    "{}:{}",
                    cover.light_key,
                    focus.cache_token(depth, intensity)
                );
                if cover.lens_key != key {
                    if let Some(shaded) = &cover.shaded {
                        let (image, _report) = lens_warp(shaded, focus, depth, intensity);
                        if let Some(texture) = &mut cover.lens {
                            texture.set(image, TextureOptions::LINEAR);
                        } else {
                            cover.lens = Some(ctx.load_texture(
                                format!("muran-lens-{}", cover.key),
                                image,
                                TextureOptions::LINEAR,
                            ));
                        }
                        cover.lens_key = key;
                    }
                }
                if let Some(lens) = &cover.lens {
                    return Some(lens.id());
                }
            } else if !cover.lens_key.is_empty() {
                // The cached lens is only addressed by its exact key. Leaving
                // it in place would be harmless, but clearing makes the next
                // entry visibly rebuild against the current baseline.
                cover.lens_key.clear();
            }
        }
        Some(texture.unwrap_or_else(|| cover.base.clone()).id())
    }

    fn poll_thumb_decodes(&mut self, ctx: &egui::Context) {
        loop {
            match self.thumb_rx.try_recv() {
                Ok(decoded) => {
                    if decoded.generation != self.thumb_generation {
                        continue;
                    }
                    self.pending_thumbs.remove(&decoded.key);
                    self.thumb_in_flight = self.thumb_in_flight.saturating_sub(1);
                    if self.thumbs.contains_key(&decoded.key) {
                        continue;
                    }
                    let frame = self.frame;
                    match decoded.image {
                        Some(ThumbImage::Static(image)) => {
                            let weight =
                                image.pixels().len() * std::mem::size_of::<egui::Color32>();
                            let texture = ctx.load_texture(
                                decoded.key.clone(),
                                image,
                                TextureOptions::LINEAR,
                            );
                            self.thumbs.insert(
                                decoded.key,
                                ThumbEntry {
                                    texture,
                                    last_used: frame,
                                    weight,
                                    player: None,
                                },
                            );
                        }
                        Some(ThumbImage::Animated(clip)) => {
                            let weight = clip.retained_bytes().saturating_add(
                                clip.frame(0).pixels().len() * std::mem::size_of::<egui::Color32>(),
                            );
                            let texture = ctx.load_texture(
                                format!("muran-thumb-anim-{}", decoded.key),
                                clip.frame(0).clone(),
                                TextureOptions::LINEAR,
                            );
                            let player = AnimationPlayer::new(clip, texture.clone());
                            self.thumbs.insert(
                                decoded.key,
                                ThumbEntry {
                                    texture,
                                    last_used: frame,
                                    weight,
                                    player: Some(player),
                                },
                            );
                        }
                        None => {
                            self.failures.insert(decoded.key, frame);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => break,
            }
        }
        self.start_queued_thumbs();
    }

    fn start_queued_thumbs(&mut self) {
        while self.thumb_in_flight < MAX_CONCURRENT_THUMB_DECODES {
            let Some(request) =
                next_queued_request(&mut self.thumb_priority_queue, &mut self.thumb_queue)
            else {
                break;
            };
            if request.generation != self.thumb_generation {
                continue;
            }
            self.thumb_in_flight += 1;
            let tx = self.thumb_tx.clone();
            let fallback_key = request.key.clone();
            let generation = request.generation;
            let spawned = std::thread::Builder::new()
                .name("muran-thumb-decode".into())
                .spawn(move || {
                    let image = match animated::probe_file(&request.path, Fit::Square(request.size))
                    {
                        DecodedArt::Animated(clip) => Some(ThumbImage::Animated(clip)),
                        DecodedArt::Rejected => None,
                        DecodedArt::NotAnimated => relief::from_file(&request.path, request.size)
                            .map(|(width, height, rgb)| {
                                ThumbImage::Static(rgb_to_color_image(width, height, &rgb))
                            }),
                    };
                    let _ = tx.send(ThumbDecoded {
                        key: request.key,
                        generation,
                        image,
                    });
                    request.ctx.request_repaint();
                });
            if spawned.is_err() {
                self.thumb_in_flight = self.thumb_in_flight.saturating_sub(1);
                self.pending_thumbs.remove(&fallback_key);
                self.failures.insert(fallback_key, self.frame);
            }
        }
    }

    /// Non-blocking thumbnail lookup for the catalogue. A cache hit returns
    /// immediately; a miss queues one background decode and returns `None` so
    /// the page can paint its placeholder and remain interactive.
    pub fn thumb_async(&mut self, ctx: &egui::Context, path: &str, size: u32) -> Option<TextureId> {
        self.thumb_async_queued(ctx, path, size, false)
    }

    /// Same as [`ArtStore::thumb_async`], but the request is queued ahead of
    /// ordinary shelf thumbnails. The catalogue uses this for the currently
    /// selected main cover and spread so they do not wait behind every visible
    /// 160px sleeve. Cache hits, animation sync, failure caching and pending
    /// deduplication are identical.
    pub fn thumb_async_priority(
        &mut self,
        ctx: &egui::Context,
        path: &str,
        size: u32,
    ) -> Option<TextureId> {
        self.thumb_async_queued(ctx, path, size, true)
    }

    fn thumb_async_queued(
        &mut self,
        ctx: &egui::Context,
        path: &str,
        size: u32,
        priority: bool,
    ) -> Option<TextureId> {
        self.poll_thumb_decodes(ctx);
        let key = format!("{size}:{path}");
        let frame = self.frame;
        let reduced = self.reduced_motion;
        let now = Instant::now();
        if let Some(entry) = self.thumbs.get_mut(&key) {
            entry.last_used = frame;
            if let Some(player) = &mut entry.player {
                if let Some(delay) = player.sync(now, reduced) {
                    ctx.request_repaint_after(delay);
                }
            }
            return Some(
                entry
                    .player
                    .as_ref()
                    .map_or(entry.texture.id(), |player| player.texture.id()),
            );
        }
        if let Some(used) = self.failures.get_mut(&key) {
            *used = frame;
            return None;
        }
        if self.pending_thumbs.contains(&key) {
            return None;
        }
        self.pending_thumbs.insert(key.clone());
        let request = ThumbRequest {
            key,
            path: path.to_owned(),
            size,
            generation: self.thumb_generation,
            ctx: ctx.clone(),
        };
        if priority {
            self.thumb_priority_queue.push_back(request);
        } else {
            self.thumb_queue.push_back(request);
        }
        self.start_queued_thumbs();
        None
    }

    /// Lazily decode a small sleeve from an installed path.
    pub fn thumb(&mut self, ctx: &egui::Context, path: &str, size: u32) -> Option<TextureId> {
        let key = format!("{size}:{path}");
        let frame = self.frame;
        let reduced = self.reduced_motion;
        let now = Instant::now();
        if let Some(entry) = self.thumbs.get_mut(&key) {
            entry.last_used = frame;
            if let Some(player) = &mut entry.player {
                if let Some(delay) = player.sync(now, reduced) {
                    ctx.request_repaint_after(delay);
                }
                return Some(player.texture.id());
            }
            return Some(entry.texture.id());
        }
        if let Some(used) = self.failures.get_mut(&key) {
            *used = frame;
            return None;
        }
        if animated::may_be_animated(path) && !self.reserve_animation_decode(ctx) {
            return None;
        }
        let image = match animated::probe_file(path, Fit::Square(size)) {
            DecodedArt::Animated(clip) => {
                let weight = clip.retained_bytes().saturating_add(
                    clip.frame(0).pixels().len() * std::mem::size_of::<egui::Color32>(),
                );
                let texture = ctx.load_texture(
                    format!("muran-thumb-anim-{key}"),
                    clip.frame(0).clone(),
                    TextureOptions::LINEAR,
                );
                let player = AnimationPlayer::new(clip, texture.clone());
                self.thumbs.insert(
                    key.clone(),
                    ThumbEntry {
                        texture,
                        last_used: frame,
                        weight,
                        player: Some(player),
                    },
                );
                let entry = self.thumbs.get_mut(&key)?;
                if let Some(delay) = entry.player.as_mut()?.sync(now, reduced) {
                    ctx.request_repaint_after(delay);
                }
                return entry.player.as_ref().map(|player| player.texture.id());
            }
            DecodedArt::Rejected => {
                self.failures.insert(key, frame);
                return None;
            }
            DecodedArt::NotAnimated => {
                let Some((w, h, rgb)) = relief::from_file(path, size) else {
                    self.failures.insert(key, frame);
                    return None;
                };
                rgb_to_color_image(w, h, &rgb)
            }
        };
        let weight = image.pixels().len() * std::mem::size_of::<egui::Color32>();
        let texture = ctx.load_texture(key.clone(), image, TextureOptions::LINEAR);
        let id = texture.id();
        self.thumbs.insert(
            key,
            ThumbEntry {
                texture,
                last_used: frame,
                weight,
                player: None,
            },
        );
        Some(id)
    }

    /// Catalogue covers travel inside the executable, so an uninstalled
    /// edition still has its sleeve on the shelf.
    pub fn embedded_thumb(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        size: u32,
    ) -> Option<TextureId> {
        let key = format!("emb:{size}:{id}");
        let frame = self.frame;
        if let Some(entry) = self.thumbs.get_mut(&key) {
            entry.last_used = frame;
            return Some(entry.texture.id());
        }
        if let Some(used) = self.failures.get_mut(&key) {
            *used = frame;
            return None;
        }
        let bytes = crate::classical::embedded_cover(id)?;
        let Some((w, h, rgb)) = relief::square_preview(bytes, size) else {
            self.failures.insert(key, frame);
            return None;
        };
        let texture = ctx.load_texture(
            key.clone(),
            rgb_to_color_image(w, h, &rgb),
            TextureOptions::LINEAR,
        );
        let texture_id = texture.id();
        let weight = w as usize * h as usize * std::mem::size_of::<egui::Color32>();
        self.thumbs.insert(
            key,
            ThumbEntry {
                texture,
                last_used: frame,
                weight,
                player: None,
            },
        );
        Some(texture_id)
    }
}

fn rgb_to_color_image(width: u32, height: u32, rgb: &[u8]) -> egui::ColorImage {
    let rgba: Vec<u8> = rgb
        .chunks_exact(3)
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect();
    egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animated::fixtures::{
        apng_finite, gif_animation, gif_still, png_still, webp_animation, TempArt,
    };
    use crate::animated::DecodedArt;

    fn clip_from_file(file: &TempArt, fit: Fit) -> AnimationClip {
        match animated::probe_file(file.path(), fit) {
            DecodedArt::Animated(clip) => clip,
            DecodedArt::NotAnimated => panic!("fixture must decode as animated"),
            DecodedArt::Rejected => panic!("fixture must not be rejected"),
        }
    }

    fn take_texture_set(ctx: &egui::Context, id: TextureId) -> Option<Vec<egui::Color32>> {
        let mut delta = ctx.tex_manager().write().take_delta();
        let pixels = delta
            .set
            .get(&id)
            .and_then(|updates| updates.last())
            .map(|update| match &update.image {
                egui::ImageData::Color(image) => image.pixels().to_vec(),
            });
        delta.clear();
        pixels
    }

    #[test]
    fn animation_clock_updates_one_texture_in_place_with_real_decoded_frames() {
        let file = TempArt::new("gif", &gif_animation());
        let clip = clip_from_file(&file, Fit::Contain(64));
        let frame_pixels = |index: usize| clip.frame(index).pixels().to_vec();
        let expected0 = frame_pixels(0);
        let expected1 = frame_pixels(1);
        let expected2 = frame_pixels(2);
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "animated-test",
            clip.frame(0).clone(),
            TextureOptions::LINEAR,
        );
        let texture_id = texture.id();
        let mut player = AnimationPlayer::new(clip, texture);
        assert_eq!(take_texture_set(&ctx, texture_id), Some(expected0.clone()));

        let base = Instant::now();
        assert_eq!(player.sync(base, false), Some(Duration::from_millis(50)));
        assert_eq!(player.index, 0);
        assert!(
            take_texture_set(&ctx, texture_id).is_none(),
            "starting the clock alone must not replace the first frame"
        );

        assert_eq!(
            player.sync(base + Duration::from_millis(50), false),
            Some(Duration::from_millis(80))
        );
        assert_eq!(player.index, 1);
        assert_eq!(player.texture.id(), texture_id, "one texture is reused");
        assert_eq!(take_texture_set(&ctx, texture_id), Some(expected1.clone()));

        assert_eq!(
            player.sync(base + Duration::from_millis(130), false),
            Some(Duration::from_millis(120))
        );
        assert_eq!(player.index, 2);
        assert_eq!(player.texture.id(), texture_id);
        assert_eq!(take_texture_set(&ctx, texture_id), Some(expected2));

        assert_eq!(
            player.sync(base + Duration::from_millis(250), false),
            Some(Duration::from_millis(50))
        );
        assert_eq!(player.index, 0);
        assert_eq!(player.texture.id(), texture_id);
        assert_eq!(take_texture_set(&ctx, texture_id), Some(expected0));
    }

    #[test]
    fn reduced_motion_resets_to_frame_zero_without_ticking_and_resume_starts_a_new_clock() {
        let file = TempArt::new("gif", &gif_animation());
        let clip = clip_from_file(&file, Fit::Contain(64));
        let first = clip.frame(0).pixels().to_vec();
        let second = clip.frame(1).pixels().to_vec();
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "reduced-test",
            clip.frame(0).clone(),
            TextureOptions::LINEAR,
        );
        let id = texture.id();
        let mut player = AnimationPlayer::new(clip, texture);
        assert_eq!(take_texture_set(&ctx, id), Some(first.clone()));
        let base = Instant::now();
        assert_eq!(player.sync(base, false), Some(Duration::from_millis(50)));
        assert_eq!(
            player.sync(base + Duration::from_millis(50), false),
            Some(Duration::from_millis(80))
        );
        assert_eq!(player.index, 1);
        assert_eq!(take_texture_set(&ctx, id), Some(second));

        assert_eq!(player.sync(base + Duration::from_millis(60), true), None);
        assert_eq!(player.index, 0);
        assert_eq!(player.elapsed_ms, 0);
        assert_eq!(player.last_tick, None);
        assert!(!player.running);
        assert_eq!(take_texture_set(&ctx, id), Some(first.clone()));

        assert_eq!(player.sync(base + Duration::from_millis(1000), true), None);
        assert_eq!(player.index, 0);
        assert_eq!(take_texture_set(&ctx, id), None);

        assert_eq!(
            player.sync(base + Duration::from_millis(2000), false),
            Some(Duration::from_millis(50))
        );
        assert_eq!(player.elapsed_ms, 0);
        assert_eq!(player.index, 0);
        assert_eq!(take_texture_set(&ctx, id), None);
        assert_eq!(
            player.sync(base + Duration::from_millis(2050), false),
            Some(Duration::from_millis(80))
        );
        assert_eq!(player.index, 1);
    }

    #[test]
    fn finite_animation_stops_on_its_last_frame_and_schedules_nothing_more() {
        let file = TempArt::new("png", &apng_finite());
        let clip = clip_from_file(&file, Fit::Contain(48));
        let last = clip.frame(2).pixels().to_vec();
        let ctx = egui::Context::default();
        let texture =
            ctx.load_texture("finite-test", clip.frame(0).clone(), TextureOptions::LINEAR);
        let id = texture.id();
        let mut player = AnimationPlayer::new(clip, texture);
        assert!(take_texture_set(&ctx, id).is_some());
        let base = Instant::now();
        assert_eq!(player.sync(base, false), Some(Duration::from_millis(40)));
        assert_eq!(
            player.sync(base + Duration::from_millis(40), false),
            Some(Duration::from_millis(70))
        );
        assert_eq!(
            player.sync(base + Duration::from_millis(110), false),
            Some(Duration::from_millis(110))
        );
        assert_eq!(
            player.sync(base + Duration::from_millis(220), false),
            Some(Duration::from_millis(40))
        );
        assert_eq!(player.index, 0, "a finite clip starts its second pass");
        assert!(take_texture_set(&ctx, id).is_some());

        assert_eq!(player.sync(base + Duration::from_millis(440), false), None);
        assert_eq!(player.index, 2);
        assert_eq!(take_texture_set(&ctx, id), Some(last));
        assert_eq!(player.sync(base + Duration::from_secs(10), false), None);
        assert_eq!(take_texture_set(&ctx, id), None);
        assert_eq!(player.index, 2);
    }

    #[test]
    fn room_art_uses_animated_pixels_without_relief_and_keeps_it_cached_until_cleared() {
        let file = TempArt::new("gif", &gif_animation());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let aspect = store
            .main_dimensions(&ctx, file.path(), || {
                panic!("animated art must not enter the static decoder")
            })
            .expect("animated dimensions are decoded");
        assert!((aspect - 2.0).abs() < 0.001);
        let id = store
            .main(
                &ctx,
                file.path(),
                || panic!("animated art must not enter the static decoder"),
                true,
                70.0,
                1.0,
                0.8,
                None,
            )
            .expect("animated art has a texture");
        let cover = store.main.as_ref().unwrap();
        assert!(cover.lit.is_none(), "original animation must stay un-relit");
        assert!(cover.lens.is_none());
        let player = cover.original_animation.as_ref().unwrap();
        assert_eq!(player.texture.id(), id);
        assert_eq!(player.index, 0);
        assert_eq!(store.thumbs.len(), 0);

        store.end_frame();
        assert!(store.main.is_some(), "an item drawn this pass is retained");
        store.end_frame();
        assert!(
            store.main.is_some(),
            "leaving the room keeps its single cover cached"
        );
        assert!(ctx.tex_manager().read().meta(id).is_some());
        store.clear();
        assert!(store.main.is_none());
        assert!(
            ctx.tex_manager().read().meta(id).is_none(),
            "clearing a hidden view releases the cover texture"
        );
    }

    #[test]
    fn changing_art_replaces_the_player_and_its_texture_without_reusing_old_frames() {
        let first = TempArt::new("gif", &gif_animation());
        let second = TempArt::new("webp", &webp_animation());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        assert!(store.main_dimensions(&ctx, first.path(), || None).is_some());
        let first_id = store
            .main(&ctx, first.path(), || None, true, 50.0, 1.0, 0.5, None)
            .unwrap();
        store.end_frame();
        assert!(store
            .main_dimensions(&ctx, second.path(), || None)
            .is_some());
        let second_id = store
            .main(&ctx, second.path(), || None, true, 50.0, 1.0, 0.5, None)
            .unwrap();
        assert_ne!(first_id, second_id);
        let cover = store.main.as_ref().unwrap();
        assert_eq!(cover.key, second.path());
        let player = cover.original_animation.as_ref().unwrap();
        assert_eq!(player.index, 0, "the replacement starts at its first frame");
        assert!(ctx.tex_manager().read().meta(first_id).is_none());
        assert!(ctx.tex_manager().read().meta(second_id).is_some());
    }

    #[test]
    fn animated_thumbnail_players_are_polled_only_while_painted_and_cleared_with_the_view() {
        let file = TempArt::new("gif", &gif_animation());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let id = store.thumb(&ctx, file.path(), 32).unwrap();
        assert_eq!(store.thumbs.len(), 1);
        let entry = store.thumbs.values().next().unwrap();
        assert_eq!(entry.texture.id(), id);
        assert!(entry.player.is_some());
        assert_eq!(entry.player.as_ref().unwrap().index, 0);
        store.end_frame();
        assert_eq!(store.thumbs.len(), 1, "painted this pass");
        assert_eq!(store.thumb(&ctx, file.path(), 32), Some(id));
        store.end_frame();
        assert_eq!(store.thumbs.len(), 1, "hit this pass");
        store.end_frame();
        assert_eq!(
            store.thumbs.len(),
            1,
            "an out-of-view entry stays cached while within budget"
        );
        assert_eq!(store.thumb(&ctx, file.path(), 32), Some(id));
        store.clear();
        assert!(store.thumbs.is_empty());
        assert!(ctx.tex_manager().read().meta(id).is_none());
    }

    #[test]
    fn missing_art_is_remembered_for_the_visible_pass_and_then_retryable() {
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let missing = "Z:\\muran-test-definitely-missing-thumb.gif";
        assert_eq!(store.thumb(&ctx, missing, 32), None);
        assert_eq!(store.failures.len(), 1);
        assert_eq!(store.thumb(&ctx, missing, 32), None);
        store.end_frame();
        assert_eq!(store.failures.len(), 1);
        store.end_frame();
        assert!(store.failures.is_empty());
    }

    #[test]
    fn static_png_still_keeps_the_existing_static_decoder_and_thumbnail_route() {
        let file = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let path = file.path();
        let aspect = store
            .main_dimensions(&ctx, path, || crate::relief::room_from_file(path, 512))
            .unwrap();
        assert!((aspect - 2.0).abs() < 0.001);
        let id = store
            .main(
                &ctx,
                path,
                || crate::relief::room_from_file(path, 512),
                false,
                50.0,
                1.0,
                0.0,
                None,
            )
            .unwrap();
        let cover = store.main.as_ref().unwrap();
        assert!(cover.original_animation.is_none());
        assert!(!cover.rgb.is_empty());
        assert_eq!(cover.base.id(), id);
        let thumb = store.thumb(&ctx, path, 32).unwrap();
        let entry = store.thumbs.values().next().unwrap();
        assert_eq!(entry.texture.id(), thumb);
        assert!(entry.player.is_none());
        store.end_frame();
        store.end_frame();
        assert!(store.main.is_some());
        assert_eq!(store.thumbs.len(), 1);
        store.clear();
        assert!(store.main.is_none());
        assert!(store.thumbs.is_empty());
        assert!(ctx.tex_manager().read().meta(thumb).is_none());
    }

    #[test]
    fn thumbnail_cache_evicts_least_recent_unused_entries_only_over_budget() {
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let image = || egui::ColorImage::from_rgba_unmultiplied([1, 1], &[0, 0, 0, 255]);
        let weight = 50 * 1024 * 1024;
        for (name, last_used) in [("a", 0), ("b", 1), ("c", 2)] {
            let texture = ctx.load_texture(name, image(), TextureOptions::LINEAR);
            store.thumbs.insert(
                name.to_owned(),
                ThumbEntry {
                    texture,
                    last_used,
                    weight,
                    player: None,
                },
            );
        }
        let ids: Vec<TextureId> = store
            .thumbs
            .values()
            .map(|entry| entry.texture.id())
            .collect();
        assert_eq!(store.thumbs.len(), 3);
        store.frame = 10;
        store.end_frame();
        let mut keys: Vec<&str> = store.thumbs.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["b", "c"],
            "only the oldest unused entry is evicted to get under budget"
        );
        for id in ids {
            assert_eq!(
                ctx.tex_manager().read().meta(id).is_some(),
                store.thumbs.values().any(|entry| entry.texture.id() == id)
            );
        }
    }

    #[test]
    fn only_one_new_animation_decode_starts_per_pass_while_static_art_is_not_blocked() {
        let first = TempArt::new("gif", &gif_animation());
        let second = TempArt::new("gif", &gif_animation());
        let still = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        assert!(store.thumb(&ctx, first.path(), 32).is_some());
        assert!(store.thumb(&ctx, still.path(), 32).is_some());
        assert_eq!(
            store.thumb(&ctx, second.path(), 32),
            None,
            "the second animation waits for the next pass"
        );
        assert!(!store
            .failures
            .contains_key(&format!("32:{}", second.path())));
        store.end_frame();
        assert!(store.thumb(&ctx, second.path(), 32).is_some());
        assert_eq!(store.thumbs.len(), 3);
    }

    #[test]
    fn single_frame_gif_stays_on_the_original_pixel_route_without_becoming_relit() {
        let file = TempArt::new("gif", &gif_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        assert!(store.main_dimensions(&ctx, file.path(), || None).is_some());
        let id = store
            .main(&ctx, file.path(), || None, true, 80.0, 1.0, 0.9, None)
            .unwrap();
        let cover = store.main.as_mut().unwrap();
        assert!(cover.lit.is_none());
        let player = cover.original_animation.as_mut().unwrap();
        assert_eq!(player.texture.id(), id);
        assert!(!player.clip.is_animated());
        assert_eq!(player.sync(Instant::now(), false), None);
        assert_eq!(player.index, 0);
    }

    #[test]
    fn catalogue_thumbnail_miss_returns_immediately_and_decodes_in_the_background() {
        let file = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        let started = Instant::now();
        let first = store.thumb_async(&ctx, file.path(), 160);
        assert!(
            first.is_none(),
            "a miss paints a placeholder on the first frame"
        );
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "calling thumb_async must not synchronously decode the image"
        );
        assert_eq!(store.pending_thumbs.len(), 1);
        let mut arrived = None;
        for _ in 0..300 {
            if let Some(id) = store.thumb_async(&ctx, file.path(), 160) {
                arrived = Some(id);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let id = arrived.expect("background thumbnail decode should complete");
        assert_eq!(store.thumb_async(&ctx, file.path(), 160), Some(id));
        assert_eq!(store.pending_thumbs.len(), 0);
        assert_eq!(store.thumb_in_flight, 0);
    }

    #[test]
    fn request_order_is_queued_and_concurrency_is_bounded() {
        let files: Vec<_> = (0..5).map(|_| TempArt::new("png", &png_still())).collect();
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        for file in &files {
            assert!(store.thumb_async(&ctx, file.path(), 96).is_none());
        }
        assert_eq!(store.thumb_in_flight, MAX_CONCURRENT_THUMB_DECODES);
        assert_eq!(store.thumb_queue.len(), 3);
        assert_eq!(store.pending_thumbs.len(), 5);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let loaded = files
                .iter()
                .filter(|file| store.thumb_async(&ctx, file.path(), 96).is_some())
                .count();
            if loaded == files.len() {
                break;
            }
            assert!(Instant::now() < deadline, "thumbnail queue did not drain");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.pending_thumbs.len(), 0);
        assert_eq!(store.thumb_in_flight, 0);
    }

    #[test]
    fn priority_thumb_starts_before_earlier_normal_requests_and_preserves_fifo_within_tiers() {
        let first = TempArt::new("png", &png_still());
        let second = TempArt::new("png", &png_still());
        let cover = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        // Hold both decode slots so the test controls when work is dispatched;
        // no decoder threads start while requests are being enqueued.
        store.thumb_in_flight = MAX_CONCURRENT_THUMB_DECODES;
        assert!(store.thumb_async(&ctx, first.path(), 160).is_none());
        assert!(store.thumb_async(&ctx, second.path(), 160).is_none());
        assert!(store
            .thumb_async_priority(&ctx, cover.path(), 384)
            .is_none());
        assert_eq!(store.thumb_queue.len(), 2, "ordinary requests stay FIFO");
        assert_eq!(store.thumb_priority_queue.len(), 1);
        assert_eq!(store.pending_thumbs.len(), 3);

        // One slot frees up. Even though `first` was enqueued earlier, the
        // priority cover is the request that actually starts.
        store.thumb_in_flight = MAX_CONCURRENT_THUMB_DECODES - 1;
        store.start_queued_thumbs();
        assert_eq!(store.thumb_in_flight, MAX_CONCURRENT_THUMB_DECODES);
        assert!(store.thumb_priority_queue.is_empty());
        assert_eq!(store.thumb_queue.len(), 2);
        assert_eq!(store.thumb_queue[0].path, first.path());
        assert_eq!(store.thumb_queue[1].path, second.path());

        // Once priority work is dispatched, ordinary requests resume in order.
        store.thumb_in_flight = MAX_CONCURRENT_THUMB_DECODES - 1;
        store.start_queued_thumbs();
        assert_eq!(store.thumb_in_flight, MAX_CONCURRENT_THUMB_DECODES);
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(
            store.thumb_queue[0].path,
            second.path(),
            "the second ordinary request still waits behind the first"
        );
        assert!(store
            .pending_thumbs
            .contains(&format!("384:{}", cover.path())));
        assert!(store
            .pending_thumbs
            .contains(&format!("160:{}", first.path())));
    }

    #[test]
    fn thumbnail_requests_deduplicate_across_both_queues_by_key() {
        let normal = TempArt::new("png", &png_still());
        let cover = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        store.thumb_in_flight = MAX_CONCURRENT_THUMB_DECODES;

        assert!(store.thumb_async(&ctx, normal.path(), 160).is_none());
        assert!(store.thumb_async(&ctx, normal.path(), 160).is_none());
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(store.thumb_priority_queue.len(), 0);
        assert_eq!(store.pending_thumbs.len(), 1);

        // A key already pending in the ordinary queue is not duplicated into
        // the priority queue.
        assert!(store
            .thumb_async_priority(&ctx, normal.path(), 160)
            .is_none());
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(store.thumb_priority_queue.len(), 0);
        assert_eq!(store.pending_thumbs.len(), 1);

        assert!(store
            .thumb_async_priority(&ctx, cover.path(), 384)
            .is_none());
        assert!(store
            .thumb_async_priority(&ctx, cover.path(), 384)
            .is_none());
        assert_eq!(store.thumb_priority_queue.len(), 1);
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(store.pending_thumbs.len(), 2);

        // Overtaking an ordinary key does not move it; the same key in normal
        // mode is a pending hit and must not enqueue a second decode.
        assert!(store.thumb_async(&ctx, cover.path(), 384).is_none());
        assert_eq!(store.thumb_priority_queue.len(), 1);
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(store.pending_thumbs.len(), 2);
    }

    #[test]
    fn clear_empties_priority_and_normal_thumbnail_queues() {
        let normal = TempArt::new("png", &png_still());
        let cover = TempArt::new("png", &png_still());
        let ctx = egui::Context::default();
        let mut store = ArtStore::default();
        store.thumb_in_flight = MAX_CONCURRENT_THUMB_DECODES;
        assert!(store.thumb_async(&ctx, normal.path(), 160).is_none());
        assert!(store
            .thumb_async_priority(&ctx, cover.path(), 384)
            .is_none());
        assert_eq!(store.thumb_queue.len(), 1);
        assert_eq!(store.thumb_priority_queue.len(), 1);
        assert_eq!(store.pending_thumbs.len(), 2);

        store.clear();
        assert!(store.thumb_queue.is_empty());
        assert!(store.thumb_priority_queue.is_empty());
        assert!(store.pending_thumbs.is_empty());
        assert_eq!(store.thumb_in_flight, 0);
    }
}
