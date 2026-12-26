//! Bounded, decoder-backed playback data for animated sleeves.
//!
//! The old page handed GIF, animated WebP and APNG to the webview's image
//! element. Native egui has no such element, so these formats are decoded into
//! real RGBA frames here. Decoding is bounded before it can become a
//! decompression bomb, and a rejected file never leaves a half-decoded loop
//! behind. The consumer owns the texture and decides when a frame is shown.

use eframe::egui::ColorImage;
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::LoopCount;
use image::{AnimationDecoder, ImageDecoder, Limits};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

pub const MAX_ANIMATED_FILE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_SOURCE_EDGE: u32 = 4096;
pub const MAX_SOURCE_PIXELS: u64 = 4 * 1024 * 1024;
pub const MAX_FRAME_COUNT: usize = 96;
pub const MAX_DECODED_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_DECODE_TIME: Duration = Duration::from_millis(750);
pub const DECODER_MAX_ALLOC: u64 = 64 * 1024 * 1024;

const MIN_FRAME_DELAY_MS: u64 = 20;
const MAX_FRAME_DELAY_MS: u64 = 60_000;
const ZERO_FRAME_DELAY_MS: u64 = 100;
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy, Debug)]
pub enum Fit {
    /// Keep the whole frame and bound its longest edge, like `room_preview`.
    Contain(u32),
    /// Centre-crop to a square, like `square_preview`.
    Square(u32),
}

/// `NotAnimated` leaves the existing static decoder in charge. `Rejected`
/// means an animated candidate exceeded a bound, was malformed, or could not
/// be read; the caller draws its placeholder rather than retrying every frame.
pub enum DecodedArt {
    NotAnimated,
    Animated(AnimationClip),
    Rejected,
}

#[derive(Clone, Copy)]
struct DecodeLimits {
    max_file_bytes: u64,
    max_source_edge: u32,
    max_source_pixels: u64,
    max_frames: usize,
    max_decoded_bytes: u64,
    max_alloc: u64,
    time_budget: Duration,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: MAX_ANIMATED_FILE_BYTES,
            max_source_edge: MAX_SOURCE_EDGE,
            max_source_pixels: MAX_SOURCE_PIXELS,
            max_frames: MAX_FRAME_COUNT,
            max_decoded_bytes: MAX_DECODED_BYTES,
            max_alloc: DECODER_MAX_ALLOC,
            time_budget: MAX_DECODE_TIME,
        }
    }
}

/// A complete, bounded animation. Durations are milliseconds after the
/// browser-like clamp (zero becomes 100ms; the range is 20ms..60s).
pub struct AnimationClip {
    frames: Vec<ColorImage>,
    delays_ms: Vec<u64>,
    /// `None` loops forever; `Some(n)` plays n complete passes and rests on
    /// the last frame. Each format's repeat metadata is normalised to the
    /// total number of passes before it reaches this count.
    plays: Option<u32>,
    aspect: f32,
}

impl AnimationClip {
    pub fn aspect(&self) -> f32 {
        self.aspect
    }

    pub fn frame(&self, index: usize) -> &ColorImage {
        &self.frames[index]
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// CPU memory held by the decoded frames. Artwork caching uses this to
    /// bound retained previews without guessing from the compressed file size.
    pub fn retained_bytes(&self) -> usize {
        self.frames
            .iter()
            .map(|frame| frame.pixels().len() * std::mem::size_of::<egui::Color32>())
            .sum()
    }

    /// The frame at an elapsed time and the delay until its successor. `None`
    /// as the delay means there is nothing more to schedule: a still image, a
    /// finished finite loop, or a single-frame GIF which must stay on its
    /// original pixels instead of being relit.
    pub fn frame_at(&self, elapsed_ms: u64) -> (usize, Option<Duration>) {
        let count = self.frames.len();
        if count <= 1 {
            return (0, None);
        }
        let cycle: u64 = self.delays_ms.iter().copied().sum();
        if cycle == 0 {
            return (count - 1, None);
        }
        let (position, done) = match self.plays {
            None => (elapsed_ms % cycle, false),
            Some(plays) => {
                let total = cycle.saturating_mul(u64::from(plays));
                if elapsed_ms >= total {
                    (0, true)
                } else {
                    (elapsed_ms % cycle, false)
                }
            }
        };
        if done {
            return (count - 1, None);
        }
        let mut end = 0u64;
        for (index, delay) in self.delays_ms.iter().copied().enumerate() {
            end = end.saturating_add(delay);
            if position < end {
                return (
                    index,
                    Some(Duration::from_millis(end.saturating_sub(position))),
                );
            }
        }
        (count - 1, None)
    }
}

/// Probe an installed artwork path. Content, not its extension, decides the
/// format. Oversized files are inspected only for an animation signature:
/// ordinary oversized stills keep using the existing static path.
pub fn probe_file(path: &str, fit: Fit) -> DecodedArt {
    probe_file_with_limits(path, fit, &DecodeLimits::default())
}

fn probe_file_with_limits(path: &str, fit: Fit, limits: &DecodeLimits) -> DecodedArt {
    let Ok(metadata) = std::fs::metadata(path) else {
        return DecodedArt::Rejected;
    };
    if !metadata.is_file() {
        return DecodedArt::Rejected;
    }
    if metadata.len() > limits.max_file_bytes {
        return probe_oversized_file(path);
    }
    let Ok(file) = File::open(path) else {
        return DecodedArt::Rejected;
    };
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    if file
        .take(limits.max_file_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
    {
        return DecodedArt::Rejected;
    }
    if bytes.len() as u64 > limits.max_file_bytes {
        return probe_oversized_file(path);
    }
    probe_bytes_with_limits(&bytes, fit, limits, Instant::now())
}

fn probe_oversized_file(path: &str) -> DecodedArt {
    match file_animation_header(path) {
        AnimationHeader::NoAnimation => DecodedArt::NotAnimated,
        // An exhausted or failed scan cannot authorize bypassing the
        // animation file-size bound. Only a definite still may use the
        // ordinary static decoder without bringing the whole file in memory.
        AnimationHeader::Animated | AnimationHeader::Unknown => DecodedArt::Rejected,
    }
}

fn probe_bytes_with_limits(
    bytes: &[u8],
    fit: Fit,
    limits: &DecodeLimits,
    started: Instant,
) -> DecodedArt {
    let result = if is_gif(bytes) {
        decode_gif(bytes, fit, limits, started)
    } else if bytes.starts_with(PNG_SIGNATURE) {
        decode_png(bytes, fit, limits, started)
    } else if is_webp(bytes) {
        decode_webp(bytes, fit, limits, started)
    } else {
        return DecodedArt::NotAnimated;
    };
    match result {
        Ok(Some(clip)) => DecodedArt::Animated(clip),
        Ok(None) => DecodedArt::NotAnimated,
        Err(()) => DecodedArt::Rejected,
    }
}

fn is_gif(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn decoder_limits(limits: &DecodeLimits) -> Limits {
    let mut result = Limits::default();
    result.max_image_width = Some(limits.max_source_edge);
    result.max_image_height = Some(limits.max_source_edge);
    result.max_alloc = Some(limits.max_alloc);
    result
}

fn source_dimensions_are_bounded(width: u32, height: u32, limits: &DecodeLimits) -> bool {
    width > 0
        && height > 0
        && width <= limits.max_source_edge
        && height <= limits.max_source_edge
        && u64::from(width) * u64::from(height) <= limits.max_source_pixels
}

fn decode_gif(
    bytes: &[u8],
    fit: Fit,
    limits: &DecodeLimits,
    started: Instant,
) -> Result<Option<AnimationClip>, ()> {
    // image's GIF adapter maps both an omitted loop extension and the explicit
    // Netscape count zero to LoopCount::Infinite. For GIF those mean opposite
    // things: no extension plays once, while zero repeats forever. The raw gif
    // decoder keeps that distinction (no extension = Finite(0)).
    let raw = gif::DecodeOptions::new()
        .read_info(Cursor::new(bytes))
        .map_err(|_| ())?;
    let plays = gif_total_plays(raw.repeat());
    let mut decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|_| ())?;
    let (width, height) = decoder.dimensions();
    if !source_dimensions_are_bounded(width, height, limits) {
        return Err(());
    }
    decoder.set_limits(decoder_limits(limits)).map_err(|_| ())?;
    let clip = collect_clip(decoder, fit, limits, started, width, height, plays)?;
    // A one-frame GIF is not animated, but the old page never applied relief
    // to any .gif. Keeping it in this "original pixels" route preserves that.
    Ok(Some(clip))
}

fn decode_png(
    bytes: &[u8],
    fit: Fit,
    limits: &DecodeLimits,
    started: Instant,
) -> Result<Option<AnimationClip>, ()> {
    // A still PNG is decoded by the ordinary artwork path regardless of its
    // resolution. Apply the animation bounds only after the container says
    // there are multiple APNG frames to decode.
    // Every PNG chunk consumes at least 12 bytes, so this scan budget covers
    // all chunks in an already loaded (bounded) file exactly once.
    let header = png_animation_header(&mut Cursor::new(bytes), bytes.len() / 12 + 1);
    if header == AnimationHeader::NoAnimation {
        return Ok(None);
    }
    // While identifying an animation, retain the allocation bound but not the
    // animated source-size bound: a still must be allowed back to its normal
    // static decoder before those animation limits are applied.
    let mut inspection = decoder_limits(limits);
    inspection.max_image_width = None;
    inspection.max_image_height = None;
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), inspection).map_err(|_| ())?;
    let (width, height) = decoder.dimensions();
    if !decoder.is_apng().map_err(|_| ())? {
        return Ok(None);
    }
    if header != AnimationHeader::Animated {
        return Err(());
    }
    if !source_dimensions_are_bounded(width, height, limits) {
        return Err(());
    }
    let decoder = decoder.apng().map_err(|_| ())?;
    let plays = plays_from(decoder.loop_count());
    let clip = collect_clip(decoder, fit, limits, started, width, height, plays)?;
    if clip.is_animated() {
        Ok(Some(clip))
    } else {
        // acTL with a single displayed frame is a still the old probe also
        // sent through the ordinary still-image path.
        Ok(None)
    }
}

fn decode_webp(
    bytes: &[u8],
    fit: Fit,
    limits: &DecodeLimits,
    started: Instant,
) -> Result<Option<AnimationClip>, ()> {
    let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(|_| ())?;
    if !decoder.has_animation() {
        return Ok(None);
    }
    let (width, height) = decoder.dimensions();
    if !source_dimensions_are_bounded(width, height, limits) {
        return Err(());
    }
    let plays = plays_from(decoder.loop_count());
    let clip = collect_clip(decoder, fit, limits, started, width, height, plays)?;
    // The old animation probe treats the WebP animation flag/ANIM chunk as
    // authoritative even if the container contains only one displayed frame.
    // Keep that frame on the original-pixel route rather than relighting it.
    Ok(Some(clip))
}

fn plays_from(loop_count: LoopCount) -> Option<u32> {
    match loop_count {
        LoopCount::Infinite => None,
        LoopCount::Finite(n) => Some(n.get()),
    }
}

/// A GIF's omitted loop extension is `Finite(0)` in the raw decoder and plays
/// once. A present Netscape loop value N is the number of additional passes
/// after the first, so its total is N + 1. The decoder has already turned an
/// explicit zero (forever) into `Infinite`.
fn gif_total_plays(repeat: gif::Repeat) -> Option<u32> {
    match repeat {
        gif::Repeat::Infinite => None,
        gif::Repeat::Finite(additional) => Some(u32::from(additional) + 1),
    }
}

fn collect_clip<'a, D: AnimationDecoder<'a>>(
    decoder: D,
    fit: Fit,
    limits: &DecodeLimits,
    started: Instant,
    source_width: u32,
    source_height: u32,
    plays: Option<u32>,
) -> Result<AnimationClip, ()> {
    let frames = decoder.into_frames();
    let mut images = Vec::new();
    let mut delays = Vec::new();
    let mut decoded_bytes = 0u64;
    for next in frames {
        if limits.time_budget.is_zero() || started.elapsed() >= limits.time_budget {
            return Err(());
        }
        if images.len() >= limits.max_frames {
            return Err(());
        }
        let frame = next.map_err(|_| ())?;
        let delay_ms = frame_delay_ms(frame.delay());
        let buffer = frame.into_buffer();
        let (width, height, resized) = transform_frame(&buffer, fit)?;
        if width == 0 || height == 0 {
            return Err(());
        }
        let rgba = resized.into_raw();
        let frame_bytes = rgba.len() as u64;
        decoded_bytes = decoded_bytes.saturating_add(frame_bytes);
        if decoded_bytes > limits.max_decoded_bytes {
            return Err(());
        }
        let image = ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
        images.push(image);
        delays.push(delay_ms);
    }
    if images.is_empty() {
        return Err(());
    }
    Ok(AnimationClip {
        frames: images,
        delays_ms: delays,
        plays,
        aspect: source_width as f32 / source_height as f32,
    })
}

fn frame_delay_ms(delay: image::Delay) -> u64 {
    let (numerator, denominator) = delay.numer_denom_ms();
    let raw = if denominator == 0 {
        0
    } else {
        (u64::from(numerator) + u64::from(denominator) / 2) / u64::from(denominator)
    };
    if raw == 0 {
        ZERO_FRAME_DELAY_MS
    } else {
        raw.clamp(MIN_FRAME_DELAY_MS, MAX_FRAME_DELAY_MS)
    }
}

fn transform_frame(
    source: &image::RgbaImage,
    fit: Fit,
) -> Result<(u32, u32, image::RgbaImage), ()> {
    let (width, height) = source.dimensions();
    if width == 0 || height == 0 {
        return Err(());
    }
    match fit {
        Fit::Contain(max_edge) => {
            let max_edge = max_edge.max(1);
            let longest = width.max(height);
            if longest <= max_edge {
                return Ok((width, height, source.clone()));
            }
            let scale = max_edge as f32 / longest as f32;
            let scaled_width = ((width as f32 * scale).round() as u32).max(1);
            let scaled_height = ((height as f32 * scale).round() as u32).max(1);
            let resized = image::imageops::resize(
                source,
                scaled_width,
                scaled_height,
                image::imageops::FilterType::Lanczos3,
            );
            Ok((scaled_width, scaled_height, resized))
        }
        Fit::Square(max_side) => {
            let max_side = max_side.max(1);
            let side = width.min(height);
            let x = (width - side) / 2;
            let y = (height - side) / 2;
            let square = image::imageops::crop_imm(source, x, y, side, side).to_image();
            let resized = image::imageops::resize(
                &square,
                max_side,
                max_side,
                image::imageops::FilterType::Lanczos3,
            );
            Ok((max_side, max_side, resized))
        }
    }
}

/// Oversized candidates are not decoded. This reads only headers/chunk
/// envelopes to tell an animation apart from an oversized ordinary still.
fn file_animation_header(path: &str) -> AnimationHeader {
    let Ok(mut file) = File::open(path) else {
        return AnimationHeader::Unknown;
    };
    let mut prefix = [0u8; 16];
    let mut read = 0;
    while read < prefix.len() {
        match file.read(&mut prefix[read..]) {
            Ok(0) => break,
            Ok(count) => read += count,
            Err(_) => return AnimationHeader::Unknown,
        }
    }
    if is_gif(&prefix[..read]) {
        return AnimationHeader::Animated;
    }
    if read >= 8 && &prefix[..8] == PNG_SIGNATURE {
        return png_animation_header(&mut file, MAX_HEADER_SCAN_CHUNKS);
    }
    if read >= 12 && is_webp(&prefix[..read]) {
        return webp_animation_header(&mut file);
    }
    AnimationHeader::NoAnimation
}

/// Whether a file can be animated without decoding all of its pixels. Static
/// image formats return false; GIF and animated-capable PNG/WebP containers
/// return true so the artwork cache can pace their (potentially expensive)
/// synchronous first decode.
pub(crate) fn may_be_animated(path: &str) -> bool {
    // This only paces work. An uncertain result takes the paced route; the
    // decoder probe above remains responsible for the actual accept/reject.
    file_animation_header(path) != AnimationHeader::NoAnimation
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnimationHeader {
    Animated,
    NoAnimation,
    Unknown,
}

const MAX_HEADER_SCAN_CHUNKS: usize = 100_000;

fn png_animation_header<R: Read + Seek>(reader: &mut R, max_scan_chunks: usize) -> AnimationHeader {
    if reader.seek(SeekFrom::Start(8)).is_err() {
        return AnimationHeader::Unknown;
    }
    let mut accepted_single_frame = false;
    for _ in 0..max_scan_chunks {
        let mut header = [0u8; 8];
        if reader.read_exact(&mut header).is_err() {
            return AnimationHeader::Unknown;
        }
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let kind = &header[4..8];
        if kind == b"acTL" {
            if length < 8 {
                return AnimationHeader::Unknown;
            }
            let mut data = [0u8; 8];
            if reader.read_exact(&mut data).is_err() {
                return AnimationHeader::Unknown;
            }
            if accepted_single_frame {
                // The real decoder rejects a second acTL after accepting one.
                return AnimationHeader::Unknown;
            }
            let frames = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
            let plays = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            // These are the ignored-chunk conditions in png 0.18.1's
            // parse_actl. An ignored acTL does not describe the animation;
            // a later valid one still can.
            if frames != 0 && frames <= 0x7fff_ffff && plays <= 0x7fff_ffff {
                if frames > 1 {
                    return AnimationHeader::Animated;
                }
                // Keep looking through IDAT: a second acTL would be a
                // duplicate the real decoder rejects, not a still.
                accepted_single_frame = true;
            }
            let rest = i64::from(length) - 8 + 4;
            if reader.seek(SeekFrom::Current(rest)).is_err() {
                return AnimationHeader::Unknown;
            }
            continue;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return AnimationHeader::NoAnimation;
        }
        let skip = i64::from(length) + 4;
        if reader.seek(SeekFrom::Current(skip)).is_err() {
            return AnimationHeader::Unknown;
        }
    }
    // Exhausting the cheap scan is not proof that the PNG is still. Hand the
    // file to the bounded decoder instead of silently bypassing APNG limits.
    AnimationHeader::Unknown
}

fn webp_animation_header(file: &mut File) -> AnimationHeader {
    if file.seek(SeekFrom::Start(12)).is_err() {
        return AnimationHeader::Unknown;
    }
    for _ in 0..MAX_HEADER_SCAN_CHUNKS {
        let mut header = [0u8; 8];
        let mut first = [0u8; 1];
        match file.read(&mut first) {
            Ok(0) => return AnimationHeader::NoAnimation,
            Ok(1) => header[0] = first[0],
            Ok(_) | Err(_) => return AnimationHeader::Unknown,
        }
        if file.read_exact(&mut header[1..]).is_err() {
            return AnimationHeader::Unknown;
        }
        // RIFF chunks put the four-character code before the little-endian
        // size (unlike PNG's size-then-type envelope).
        let kind = &header[0..4];
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if kind == b"ANIM" || kind == b"ANMF" {
            return AnimationHeader::Animated;
        }
        if kind == b"VP8X" {
            let mut flags = [0u8; 1];
            if file.read_exact(&mut flags).is_err() {
                return AnimationHeader::Unknown;
            }
            if flags[0] & 0x02 != 0 {
                return AnimationHeader::Animated;
            }
            let remaining = i64::from(length) - 1 + i64::from(length & 1);
            if remaining < 0 || file.seek(SeekFrom::Current(remaining)).is_err() {
                return AnimationHeader::Unknown;
            }
            continue;
        }
        let skip = i64::from(length) + i64::from(length & 1);
        if file.seek(SeekFrom::Current(skip)).is_err() {
            return AnimationHeader::Unknown;
        }
    }
    AnimationHeader::Unknown
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::codecs::png::PngEncoder;
    use image::codecs::webp::WebPEncoder;
    use image::{ExtendedColorType, Frame, ImageEncoder, Rgba, RgbaImage};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba(rgba))
    }

    pub fn gif_bytes(images: &[RgbaImage], delays_ms: &[u32], repeat: Repeat) -> Vec<u8> {
        assert_eq!(images.len(), delays_ms.len());
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder.set_repeat(repeat).unwrap();
            for (image, delay) in images.iter().zip(delays_ms) {
                let delay = image::Delay::from_numer_denom_ms(*delay, 1);
                encoder
                    .encode_frame(Frame::from_parts(image.clone(), 0, 0, delay))
                    .unwrap();
            }
        }
        bytes
    }

    /// Three solid 8x4 frames with different colours. GIF's delay unit is
    /// 10ms, so these delays survive the encoder exactly.
    pub fn gif_animation() -> Vec<u8> {
        gif_bytes(
            &[
                solid(8, 4, [230, 30, 40, 255]),
                solid(8, 4, [30, 210, 70, 255]),
                solid(8, 4, [35, 70, 230, 255]),
            ],
            &[50, 80, 120],
            Repeat::Infinite,
        )
    }

    pub fn gif_still() -> Vec<u8> {
        gif_bytes(&[solid(8, 4, [230, 30, 40, 255])], &[50], Repeat::Infinite)
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn adler32(bytes: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &byte in bytes {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        (b << 16) | a
    }

    fn zlib_stored(raw: &[u8]) -> Vec<u8> {
        assert!(!raw.is_empty() && raw.len() <= u16::MAX as usize);
        let mut out = vec![0x78, 0x01, 0x01];
        let length = raw.len() as u16;
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(!length).to_le_bytes());
        out.extend_from_slice(raw);
        out.extend_from_slice(&adler32(raw).to_be_bytes());
        out
    }

    fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let crc_start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[crc_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    fn scanlines(image: &RgbaImage) -> Vec<u8> {
        let (width, height) = image.dimensions();
        let stride = width as usize * 4;
        let mut raw = Vec::with_capacity((stride + 1) * height as usize);
        for row in image.as_raw().chunks_exact(stride) {
            raw.push(0); // PNG filter type: None
            raw.extend_from_slice(row);
        }
        raw
    }

    /// Hand-built APNG: every frame is a full-canvas RGBA image with its own
    /// zlib stream. This keeps the fixture self-contained and exercises the
    /// real PNG animation decoder, fcTL/fdAT sequencing and embedded delays.
    pub fn apng_bytes(images: &[RgbaImage], delays_ms: &[u16], num_plays: u32) -> Vec<u8> {
        assert!(!images.is_empty());
        assert_eq!(images.len(), delays_ms.len());
        let (width, height) = images[0].dimensions();
        let mut out = PNG_SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        png_chunk(&mut out, b"IHDR", &ihdr);
        let mut actl = Vec::new();
        actl.extend_from_slice(&(images.len() as u32).to_be_bytes());
        actl.extend_from_slice(&num_plays.to_be_bytes());
        png_chunk(&mut out, b"acTL", &actl);

        let mut sequence = 0u32;
        for (index, (image, delay)) in images.iter().zip(delays_ms).enumerate() {
            assert_eq!(image.dimensions(), (width, height));
            let mut fctl = Vec::new();
            fctl.extend_from_slice(&sequence.to_be_bytes());
            sequence += 1;
            fctl.extend_from_slice(&width.to_be_bytes());
            fctl.extend_from_slice(&height.to_be_bytes());
            fctl.extend_from_slice(&0u32.to_be_bytes());
            fctl.extend_from_slice(&0u32.to_be_bytes());
            fctl.extend_from_slice(&delay.to_be_bytes());
            fctl.extend_from_slice(&1000u16.to_be_bytes());
            fctl.extend_from_slice(&[0, 0]); // dispose: none, blend: source
            png_chunk(&mut out, b"fcTL", &fctl);
            let compressed = zlib_stored(&scanlines(image));
            if index == 0 {
                png_chunk(&mut out, b"IDAT", &compressed);
            } else {
                let mut data = Vec::with_capacity(4 + compressed.len());
                data.extend_from_slice(&sequence.to_be_bytes());
                sequence += 1;
                data.extend_from_slice(&compressed);
                png_chunk(&mut out, b"fdAT", &data);
            }
        }
        png_chunk(&mut out, b"IEND", &[]);
        out
    }

    pub fn apng_animation() -> Vec<u8> {
        apng_bytes(
            &[
                solid(6, 3, [230, 30, 40, 255]),
                solid(6, 3, [30, 210, 70, 255]),
                solid(6, 3, [35, 70, 230, 255]),
            ],
            &[40, 70, 110],
            0,
        )
    }

    pub fn png_with_leading_ancillary_chunks(original: &[u8], count: usize) -> Vec<u8> {
        let split = 8 + 12 + 13;
        assert_eq!(&original[12..16], b"IHDR");
        assert_eq!(&original[8..12], &13u32.to_be_bytes()[..]);
        let mut out = Vec::with_capacity(original.len() + count * 12);
        out.extend_from_slice(&original[..split]);
        for _ in 0..count {
            png_chunk(&mut out, b"ruSt", &[]);
        }
        out.extend_from_slice(&original[split..]);
        out
    }

    pub fn png_with_leading_actl(original: &[u8], frames: u32, plays: u32) -> Vec<u8> {
        let split = 8 + 12 + 13;
        assert_eq!(&original[12..16], b"IHDR");
        let mut out = Vec::with_capacity(original.len() + 20);
        out.extend_from_slice(&original[..split]);
        let mut data = Vec::new();
        data.extend_from_slice(&frames.to_be_bytes());
        data.extend_from_slice(&plays.to_be_bytes());
        png_chunk(&mut out, b"acTL", &data);
        out.extend_from_slice(&original[split..]);
        out
    }

    pub fn apng_finite() -> Vec<u8> {
        apng_bytes(
            &[
                solid(6, 3, [230, 30, 40, 255]),
                solid(6, 3, [30, 210, 70, 255]),
                solid(6, 3, [35, 70, 230, 255]),
            ],
            &[40, 70, 110],
            2,
        )
    }

    pub fn png_still() -> Vec<u8> {
        let image = solid(6, 3, [90, 130, 190, 255]);
        let mut out = PNG_SIGNATURE.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&image.width().to_be_bytes());
        ihdr.extend_from_slice(&image.height().to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        png_chunk(&mut out, b"IHDR", &ihdr);
        png_chunk(&mut out, b"IDAT", &zlib_stored(&scanlines(&image)));
        png_chunk(&mut out, b"IEND", &[]);
        out
    }

    pub fn webp_still() -> Vec<u8> {
        let image = solid(6, 3, [90, 130, 190, 255]);
        let mut out = Vec::new();
        WebPEncoder::new_lossless(&mut out)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    pub fn high_resolution_still(encoder: StillEncoder) -> Vec<u8> {
        let image = solid(2560, 1920, [90, 130, 190, 255]);
        let mut out = Vec::new();
        match encoder {
            StillEncoder::Png => PngEncoder::new(&mut out)
                .write_image(
                    image.as_raw(),
                    image.width(),
                    image.height(),
                    ExtendedColorType::Rgba8,
                )
                .unwrap(),
            StillEncoder::Webp => WebPEncoder::new_lossless(&mut out)
                .write_image(
                    image.as_raw(),
                    image.width(),
                    image.height(),
                    ExtendedColorType::Rgba8,
                )
                .unwrap(),
        }
        out
    }

    pub fn high_resolution_single_frame_apng() -> Vec<u8> {
        let original = high_resolution_still(StillEncoder::Png);
        let (width, height) = (2560u32, 1920u32);
        let mut apng_chunks = Vec::new();
        let mut actl = Vec::new();
        actl.extend_from_slice(&1u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        png_chunk(&mut apng_chunks, b"acTL", &actl);
        let mut fctl = Vec::new();
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&width.to_be_bytes());
        fctl.extend_from_slice(&height.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&1u16.to_be_bytes());
        fctl.extend_from_slice(&1000u16.to_be_bytes());
        fctl.extend_from_slice(&[0, 0]);
        png_chunk(&mut apng_chunks, b"fcTL", &fctl);
        let split = 8 + 12 + 13;
        let mut out = Vec::with_capacity(original.len() + apng_chunks.len());
        out.extend_from_slice(&original[..split]);
        out.extend_from_slice(&apng_chunks);
        out.extend_from_slice(&original[split..]);
        out
    }

    #[derive(Clone, Copy)]
    pub enum StillEncoder {
        Png,
        Webp,
    }

    fn three_byte(out: &mut Vec<u8>, value: u32) {
        assert!(value < 0x100_0000);
        out.extend_from_slice(&[value as u8, (value >> 8) as u8, (value >> 16) as u8]);
    }

    fn riff_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(kind);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() & 1 != 0 {
            out.push(0);
        }
    }

    fn vp8l_chunk(image: &RgbaImage) -> Vec<u8> {
        let mut webp = Vec::new();
        WebPEncoder::new_lossless(&mut webp)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        assert_eq!(&webp[..4], b"RIFF");
        assert_eq!(&webp[8..12], b"WEBP");
        let mut pos = 12;
        while pos + 8 <= webp.len() {
            let size = u32::from_le_bytes(webp[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let end = pos + 8 + size;
            assert!(end <= webp.len());
            if &webp[pos..pos + 4] == b"VP8L" {
                let padded_end = end + (size & 1);
                assert!(padded_end <= webp.len());
                return webp[pos..padded_end].to_vec();
            }
            pos = end + (size & 1);
        }
        panic!("the lossless encoder did not emit a VP8L chunk");
    }

    /// Hand-built extended WebP: VP8X animation+alpha, ANIM, then one full
    /// canvas ANMF per frame containing a real lossless VP8L bitstream.
    pub fn webp_bytes(images: &[RgbaImage], delays_ms: &[u32], loop_count: u16) -> Vec<u8> {
        assert!(!images.is_empty());
        assert_eq!(images.len(), delays_ms.len());
        let (width, height) = images[0].dimensions();
        assert!(width > 0 && height > 0 && width < 0x100_0000 && height < 0x100_0000);
        let mut chunks = Vec::new();
        let mut vp8x = vec![0x12, 0, 0, 0];
        three_byte(&mut vp8x, width - 1);
        three_byte(&mut vp8x, height - 1);
        riff_chunk(&mut chunks, b"VP8X", &vp8x);
        let mut anim = vec![0, 0, 0, 0];
        anim.extend_from_slice(&loop_count.to_le_bytes());
        riff_chunk(&mut chunks, b"ANIM", &anim);
        for (image, delay) in images.iter().zip(delays_ms) {
            assert_eq!(image.dimensions(), (width, height));
            let mut anmf = Vec::new();
            three_byte(&mut anmf, 0); // x / 2
            three_byte(&mut anmf, 0); // y / 2
            three_byte(&mut anmf, width - 1);
            three_byte(&mut anmf, height - 1);
            three_byte(&mut anmf, *delay);
            anmf.push(0x02); // do not blend; dispose none
            anmf.extend_from_slice(&vp8l_chunk(image));
            riff_chunk(&mut chunks, b"ANMF", &anmf);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((4 + chunks.len()) as u32).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(&chunks);
        out
    }

    pub fn webp_animation() -> Vec<u8> {
        webp_bytes(
            &[
                solid(8, 4, [230, 30, 40, 255]),
                solid(8, 4, [30, 210, 70, 255]),
                solid(8, 4, [35, 70, 230, 255]),
            ],
            &[60, 90, 120],
            0,
        )
    }

    /// A temporary artwork path owned by a test. The filename is unique per
    /// process and is removed on drop; content sniffing, not the extension,
    /// is what the production probe uses.
    pub(crate) struct TempArt(PathBuf);

    impl TempArt {
        pub(crate) fn new(extension: &str, bytes: &[u8]) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "muran-animated-test-{}-{id}.{extension}",
                std::process::id()
            ));
            std::fs::write(&path, bytes).unwrap();
            Self(path)
        }

        pub(crate) fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }

        pub(crate) fn path_buf(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempArt {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    fn default_probe(bytes: &[u8], fit: Fit) -> DecodedArt {
        probe_bytes_with_limits(bytes, fit, &DecodeLimits::default(), Instant::now())
    }

    fn clip_of(bytes: &[u8], fit: Fit) -> AnimationClip {
        match default_probe(bytes, fit) {
            DecodedArt::Animated(clip) => clip,
            DecodedArt::NotAnimated => panic!("expected an animated clip, got NotAnimated"),
            DecodedArt::Rejected => panic!("expected an animated clip, got Rejected"),
        }
    }

    fn assert_rejected(bytes: &[u8], fit: Fit) {
        assert!(
            matches!(default_probe(bytes, fit), DecodedArt::Rejected),
            "expected Rejected"
        );
    }

    fn assert_pixels_differ(clip: &AnimationClip) {
        assert!(clip.frames.len() >= 2);
        for index in 1..clip.frames.len() {
            assert_ne!(
                clip.frames[index].pixels(),
                clip.frames[0].pixels(),
                "frame {index} must contain different decoded pixels"
            );
        }
    }

    #[test]
    fn gif_decoder_produces_distinct_frames_delays_and_infinite_loop() {
        let bytes = gif_animation();
        assert!(bytes.starts_with(b"GIF89a"));
        let clip = clip_of(&bytes, Fit::Contain(64));
        assert_eq!(clip.frames.len(), 3);
        assert!(clip.is_animated());
        assert_eq!(clip.delays_ms, vec![50, 80, 120]);
        assert_eq!(clip.plays, None);
        assert!((clip.aspect() - 2.0).abs() < 0.001);
        // `Contain` is a bound, not an upscale: tiny source frames keep their
        // decoded resolution while the aspect still drives the room layout.
        assert_eq!(clip.frame(0).resolution(), [8, 4]);
        assert_pixels_differ(&clip);
        assert_eq!(clip.frame_at(0), (0, Some(Duration::from_millis(50))));
        assert_eq!(clip.frame_at(49), (0, Some(Duration::from_millis(1))));
        assert_eq!(clip.frame_at(50), (1, Some(Duration::from_millis(80))));
        assert_eq!(clip.frame_at(130), (2, Some(Duration::from_millis(120))));
        assert_eq!(clip.frame_at(250), (0, Some(Duration::from_millis(50))));
        let square = clip_of(&bytes, Fit::Square(32));
        assert_eq!(square.frame(0).resolution(), [32, 32]);
        assert_eq!(square.delays_ms, vec![50, 80, 120]);
    }

    #[test]
    fn gif_loop_counts_are_total_passes_and_omitted_extension_plays_once() {
        use image::codecs::gif::Repeat;

        let images = [
            solid(8, 4, [230, 30, 40, 255]),
            solid(8, 4, [30, 210, 70, 255]),
        ];
        let delays = [50, 80];
        let cycle = 130;

        // GifEncoder::set_repeat(Finite(0)) leaves the extension out.
        let once = clip_of(
            &gif_bytes(&images, &delays, Repeat::Finite(0)),
            Fit::Contain(64),
        );
        assert_eq!(once.plays, Some(1));
        assert_eq!(once.frame_at(0), (0, Some(Duration::from_millis(50))));
        assert_eq!(once.frame_at(50), (1, Some(Duration::from_millis(80))));
        assert_eq!(
            once.frame_at(cycle - 1),
            (1, Some(Duration::from_millis(1)))
        );
        assert_eq!(once.frame_at(cycle), (1, None));

        // The raw Netscape value N is additional passes; the clip exposes the
        // total number of complete passes, including the first one.
        let twice = clip_of(
            &gif_bytes(&images, &delays, Repeat::Finite(1)),
            Fit::Contain(64),
        );
        assert_eq!(twice.plays, Some(2));
        assert_eq!(twice.frame_at(cycle), (0, Some(Duration::from_millis(50))));
        assert_eq!(twice.frame_at(cycle * 2), (1, None));

        let forever = clip_of(
            &gif_bytes(&images, &delays, Repeat::Infinite),
            Fit::Contain(64),
        );
        assert_eq!(forever.plays, None);
        assert_eq!(
            forever.frame_at(cycle * 2),
            (0, Some(Duration::from_millis(50)))
        );
    }

    #[test]
    fn a_single_frame_gif_keeps_its_original_pixel_route_but_never_loops() {
        let clip = clip_of(&gif_still(), Fit::Contain(64));
        assert_eq!(clip.frames.len(), 1);
        assert!(!clip.is_animated());
        assert_eq!(clip.frame_at(0), (0, None));
        assert_eq!(clip.frame_at(u64::MAX), (0, None));
    }

    #[test]
    fn a_single_frame_animated_webp_stays_on_the_original_pixel_route() {
        let bytes = webp_bytes(&[solid(8, 4, [230, 30, 40, 255])], &[60], 0);
        let clip = clip_of(&bytes, Fit::Contain(64));
        assert_eq!(clip.frames.len(), 1);
        assert!(!clip.is_animated());
        assert_eq!(clip.frame_at(0), (0, None));
        assert_eq!(clip.frame_at(u64::MAX), (0, None));
    }

    #[test]
    fn apng_decoder_produces_real_frames_and_rests_after_a_finite_loop_count() {
        let clip = clip_of(&apng_animation(), Fit::Square(32));
        assert_eq!(clip.frames.len(), 3);
        assert_eq!(clip.delays_ms, vec![40, 70, 110]);
        assert_eq!(clip.plays, None);
        assert_eq!(clip.frame(0).resolution(), [32, 32]);
        assert!((clip.aspect() - 2.0).abs() < 0.001);
        assert_pixels_differ(&clip);
        assert_eq!(clip.frame_at(219), (2, Some(Duration::from_millis(1))));
        assert_eq!(clip.frame_at(220), (0, Some(Duration::from_millis(40))));

        let finite = clip_of(&apng_finite(), Fit::Contain(48));
        assert_eq!(finite.frames.len(), 3);
        assert_eq!(finite.plays, Some(2));
        let total = 220;
        assert_eq!(
            finite.frame_at(total * 2 - 1),
            (2, Some(Duration::from_millis(1)))
        );
        assert_eq!(finite.frame_at(total * 2), (2, None));
        assert_eq!(finite.frame_at(u64::MAX), (2, None));
    }

    #[test]
    fn animated_webp_decoder_reads_full_canvas_anmf_frames_and_delays() {
        let bytes = webp_animation();
        assert!(is_webp(&bytes));
        let clip = clip_of(&bytes, Fit::Contain(64));
        assert_eq!(clip.frames.len(), 3);
        assert_eq!(clip.delays_ms, vec![60, 90, 120]);
        assert_eq!(clip.plays, None);
        assert_eq!(clip.frame(0).resolution(), [8, 4]);
        assert_pixels_differ(&clip);
        assert_eq!(clip.frame_at(0), (0, Some(Duration::from_millis(60))));
        assert_eq!(clip.frame_at(60), (1, Some(Duration::from_millis(90))));
        assert_eq!(clip.frame_at(150), (2, Some(Duration::from_millis(120))));
        assert_eq!(clip.frame_at(270), (0, Some(Duration::from_millis(60))));
    }

    #[test]
    fn ordinary_stills_use_the_static_decoder_route() {
        assert!(matches!(
            default_probe(&png_still(), Fit::Contain(64)),
            DecodedArt::NotAnimated
        ));
        assert!(matches!(
            default_probe(&webp_still(), Fit::Contain(64)),
            DecodedArt::NotAnimated
        ));
        let one_frame_apng = apng_bytes(&[solid(4, 4, [20, 30, 40, 255])], &[40], 0);
        assert!(matches!(
            default_probe(&one_frame_apng, Fit::Contain(64)),
            DecodedArt::NotAnimated
        ));
        assert!(matches!(
            default_probe(b"not an image", Fit::Contain(64)),
            DecodedArt::NotAnimated
        ));
    }

    #[test]
    fn high_resolution_stills_stay_on_the_static_route() {
        let mut high_resolution_png = None;
        for encoder in [StillEncoder::Png, StillEncoder::Webp] {
            let bytes = high_resolution_still(encoder);
            assert!(matches!(
                default_probe(&bytes, Fit::Square(128)),
                DecodedArt::NotAnimated
            ));
            let preview =
                crate::relief::square_preview(&bytes, 128).expect("the real still must decode");
            assert_eq!((preview.0, preview.1), (128, 128));
            if matches!(encoder, StillEncoder::Png) {
                high_resolution_png = Some(bytes);
            }
        }
        let high_resolution_png = high_resolution_png.unwrap();
        let chunk_heavy_still = png_with_leading_ancillary_chunks(&high_resolution_png, 100_000);
        let single_frame_apng = high_resolution_single_frame_apng();
        let chunk_heavy_single_frame =
            png_with_leading_ancillary_chunks(&single_frame_apng, 100_000);
        for bytes in [
            &chunk_heavy_still,
            &single_frame_apng,
            &chunk_heavy_single_frame,
        ] {
            assert!(matches!(
                default_probe(bytes, Fit::Square(128)),
                DecodedArt::NotAnimated
            ));
            let preview =
                crate::relief::square_preview(bytes, 128).expect("the large still must decode");
            assert_eq!((preview.0, preview.1), (128, 128));
        }
    }

    #[test]
    fn chunk_heavy_apng_never_gets_misclassified_as_static() {
        let bytes = png_with_leading_ancillary_chunks(&apng_animation(), 100_000);
        let DecodedArt::Animated(clip) = default_probe(&bytes, Fit::Contain(64)) else {
            panic!("an APNG after many ancillary chunks must still be decoded");
        };
        assert_eq!(clip.frames.len(), 3);

        let mut limited = DecodeLimits::default();
        limited.max_source_pixels = 10;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
            DecodedArt::Rejected
        ));

        let file = TempArt::new("png", &bytes);
        let mut lowered_file_bound = DecodeLimits::default();
        lowered_file_bound.max_file_bytes = bytes.len() as u64 - 1;
        assert!(matches!(
            probe_file_with_limits(file.path(), Fit::Contain(64), &lowered_file_bound),
            DecodedArt::Rejected
        ));
        assert!(may_be_animated(file.path()));
    }

    #[test]
    fn ignored_leading_actl_does_not_hide_a_later_valid_animation() {
        for (frames, plays) in [(0u32, 0u32), (1, 0x8000_0000), (0x8000_0000, 0)] {
            let bytes = png_with_leading_actl(&apng_animation(), frames, plays);
            let DecodedArt::Animated(clip) = default_probe(&bytes, Fit::Contain(64)) else {
                panic!("an ignored acTL must not hide the valid animation after it");
            };
            assert_eq!(clip.frames.len(), 3);

            let mut limited = DecodeLimits::default();
            limited.max_source_pixels = 10;
            assert!(matches!(
                probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
                DecodedArt::Rejected
            ));

            let file = TempArt::new("png", &bytes);
            let mut lowered_file_bound = DecodeLimits::default();
            lowered_file_bound.max_file_bytes = bytes.len() as u64 - 1;
            assert!(matches!(
                probe_file_with_limits(file.path(), Fit::Contain(64), &lowered_file_bound),
                DecodedArt::Rejected
            ));
        }
    }

    #[test]
    fn truncated_inputs_are_rejected_instead_of_becoming_partial_loops() {
        let gif = gif_animation();
        assert_rejected(&gif[..gif.len() / 2], Fit::Contain(64));
        let apng = apng_animation();
        assert_rejected(&apng[..apng.len() / 2], Fit::Contain(64));
        let webp = webp_animation();
        assert_rejected(&webp[..webp.len() / 2], Fit::Contain(64));

        // A broken embedded stream/checksum is also not shown as a loop.
        let mut corrupt_apng = apng_animation();
        let idat = corrupt_apng
            .windows(4)
            .position(|w| w == b"IDAT")
            .expect("APNG fixture has IDAT");
        let byte = idat + 4 + 4 + 2;
        corrupt_apng[byte] ^= 0x55;
        assert_rejected(&corrupt_apng, Fit::Contain(64));
    }

    #[test]
    fn frame_count_and_decoded_byte_caps_reject_without_returning_partial_clips() {
        let bytes = apng_animation();
        let mut limited = DecodeLimits::default();
        limited.max_frames = 2;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
            DecodedArt::Rejected
        ));

        let mut limited = DecodeLimits::default();
        limited.max_decoded_bytes = 4_096;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Square(32), &limited, Instant::now()),
            DecodedArt::Rejected
        ));
    }

    #[test]
    fn time_and_source_dimension_caps_reject_before_a_clip_can_loop() {
        let bytes = apng_animation();
        let mut limited = DecodeLimits::default();
        limited.time_budget = Duration::ZERO;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
            DecodedArt::Rejected
        ));

        let mut limited = DecodeLimits::default();
        limited.max_source_edge = 4;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
            DecodedArt::Rejected
        ));

        let mut limited = DecodeLimits::default();
        limited.max_source_pixels = 10;
        assert!(matches!(
            probe_bytes_with_limits(&bytes, Fit::Contain(64), &limited, Instant::now()),
            DecodedArt::Rejected
        ));

        let mut oversized_header = gif_animation();
        oversized_header[6..8].copy_from_slice(&5000u16.to_le_bytes());
        assert_rejected(&oversized_header, Fit::Contain(64));
        let mut too_many_pixels = gif_animation();
        too_many_pixels[6..8].copy_from_slice(&3000u16.to_le_bytes());
        too_many_pixels[8..10].copy_from_slice(&3000u16.to_le_bytes());
        assert_rejected(&too_many_pixels, Fit::Contain(64));
    }

    #[test]
    fn oversized_files_only_use_a_cheap_animation_header_check() {
        let gif_file = TempArt::new("gif", &gif_animation());
        let mut limits = DecodeLimits::default();
        limits.max_file_bytes = 16;
        assert!(matches!(
            probe_file_with_limits(gif_file.path(), Fit::Contain(64), &limits),
            DecodedArt::Rejected
        ));

        let png_file = TempArt::new("png", &png_still());
        assert!(matches!(
            probe_file_with_limits(png_file.path(), Fit::Contain(64), &limits),
            DecodedArt::NotAnimated
        ));

        let webp_file = TempArt::new("webp", &webp_animation());
        assert!(
            matches!(
                file_animation_header(webp_file.path()),
                AnimationHeader::Animated
            ),
            "oversized WebP must be recognized from its VP8X animation flag"
        );
        assert!(matches!(
            probe_file_with_limits(webp_file.path(), Fit::Contain(64), &limits),
            DecodedArt::Rejected
        ));
        let apng_file = TempArt::new("png", &apng_animation());
        assert!(matches!(
            probe_file_with_limits(apng_file.path(), Fit::Contain(64), &limits),
            DecodedArt::Rejected
        ));
        assert!(gif_file.path_buf().is_file());
        assert!(png_file.path_buf().is_file());
        assert!(webp_file.path_buf().is_file());
        assert!(apng_file.path_buf().is_file());
    }

    #[test]
    fn content_sniffing_wins_over_a_misleading_extension() {
        let disguised_gif = TempArt::new("png", &gif_animation());
        assert!(matches!(
            probe_file(disguised_gif.path(), Fit::Contain(64)),
            DecodedArt::Animated(_)
        ));
        assert!(matches!(
            probe_file(
                "Z:\\muran-test-definitely-missing-art.gif",
                Fit::Contain(64)
            ),
            DecodedArt::Rejected
        ));
    }
}
