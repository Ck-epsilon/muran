//! The listening room's local lens, ported from the web relief study.
//!
//! This is an image-space pull, not a physical model: it resamples pixels
//! which were already lit by `relief::relight`. A small circular ramp moves
//! samples toward the pointer and a warm screen layer sits over the same
//! area. The cover on disk, its height field and the library data are never
//! touched.

use eframe::egui::{Color32, ColorImage};
use std::time::Instant;

pub const PULL_RADIUS_FRACTION: f32 = 0.21;
pub const PULL_AMOUNT: f32 = 0.62;
pub const REFERENCE_DEPTH: f32 = 65.0;
pub const MIN_VISIBLE_PULL: f32 = 0.0005;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensFocus {
    /// Centre in normalized cover space (0..1 along each side).
    pub center: [f32; 2],
    /// 0 is identity; 1 is the fully awake pointer state.
    pub strength: f32,
    /// Multiplier for the full texture's short-side ramp radius. A cropped
    /// 16:10 view passes the visible short-side fraction so the lens keeps the
    /// same apparent size over the visible artwork instead of shrinking when
    /// the source is square or tall.
    pub radius_scale: f32,
}

impl LensFocus {
    /// Texture work is coalesced at quarter-pixel centre resolution. This is
    /// deliberately finer than the eased motion, but coarse enough that a
    /// stationary lamp uploads nothing.
    pub(crate) fn cache_token(&self, depth: f32, intensity: f32) -> String {
        let cx = (self.center[0].clamp(0.0, 1.0) * 2048.0).round() as u32;
        let cy = (self.center[1].clamp(0.0, 1.0) * 2048.0).round() as u32;
        let strength = (self.strength.clamp(0.0, 1.0) * 2048.0).round() as u32;
        let radius = (self.radius_scale.clamp(0.0, 1.0) * 2048.0).round() as u32;
        let depth = depth.clamp(0.0, 100.0).to_bits();
        format!(
            "{cx}:{cy}:{strength}:{radius}:{depth}:{}",
            intensity.to_bits()
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LensReport {
    /// Pixels whose geometry was inside the circular ramp.
    pub inside: u32,
    /// Axis clamps applied while sampling outward near a cover edge.
    pub edge_clamps: u32,
}

/// Apply the local sampling ramp and its warm halo to a copy of the already
/// relit cover. The caller uploads the result; untouched pixels stay exactly
/// equal to the baseline.
pub fn lens_warp(
    lit: &ColorImage,
    focus: LensFocus,
    depth: f32,
    intensity: f32,
) -> (ColorImage, LensReport) {
    let [width, height] = lit.resolution();
    let radius_scale = if focus.radius_scale.is_finite() {
        focus.radius_scale.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let radius = width.min(height) as f32 * PULL_RADIUS_FRACTION * radius_scale;
    let radius2 = radius * radius;
    let cx = focus.center[0].clamp(0.0, 1.0) * (width as f32 - 1.0);
    let cy = focus.center[1].clamp(0.0, 1.0) * (height as f32 - 1.0);
    let depth_gain = (depth / REFERENCE_DEPTH).clamp(0.0, 1.0);
    let strength = focus.strength.clamp(0.0, 1.0);
    let pull = strength * depth_gain;
    let glow = strength * intensity.clamp(0.0, 1.0);
    let max_source_x = width as f32 - 1.0001;
    let max_source_y = height as f32 - 1.0001;
    let mut out = lit.clone();
    let mut report = LensReport::default();
    if pull < MIN_VISIBLE_PULL && glow < MIN_VISIBLE_PULL {
        return (out, report);
    }
    for y in 0..height {
        let dy = y as f32 - cy;
        for x in 0..width {
            let dx = x as f32 - cx;
            let r2 = dx * dx + dy * dy;
            if r2 >= radius2 {
                continue;
            }
            report.inside += 1;
            let i = y * width + x;
            let src = lit.pixels()[i];
            let distance = r2.sqrt();
            let falloff = 1.0 - r2 / radius2;
            let bend = PULL_AMOUNT * pull * falloff * falloff;
            let mut sx = x as f32 + dx * bend;
            let mut sy = y as f32 + dy * bend;
            if sx < 0.0 {
                sx = 0.0;
                report.edge_clamps += 1;
            } else if sx > max_source_x {
                sx = max_source_x;
                report.edge_clamps += 1;
            }
            if sy < 0.0 {
                sy = 0.0;
                report.edge_clamps += 1;
            } else if sy > max_source_y {
                sy = max_source_y;
                report.edge_clamps += 1;
            }
            let x0 = (sx.floor() as usize).min(width - 1);
            let y0 = (sy.floor() as usize).min(height - 1);
            let x1 = (x0 + 1).min(width - 1);
            let y1 = (y0 + 1).min(height - 1);
            let fx = sx - x0 as f32;
            let fy = sy - y0 as f32;
            let p00 = lit.pixels()[y0 * width + x0];
            let p01 = lit.pixels()[y0 * width + x1];
            let p10 = lit.pixels()[y1 * width + x0];
            let p11 = lit.pixels()[y1 * width + x1];
            let w00 = (1.0 - fx) * (1.0 - fy);
            let w01 = fx * (1.0 - fy);
            let w10 = (1.0 - fx) * fy;
            let w11 = fx * fy;
            let r = p00.r() as f32 * w00
                + p01.r() as f32 * w01
                + p10.r() as f32 * w10
                + p11.r() as f32 * w11;
            let g = p00.g() as f32 * w00
                + p01.g() as f32 * w01
                + p10.g() as f32 * w10
                + p11.g() as f32 * w11;
            let b = p00.b() as f32 * w00
                + p01.b() as f32 * w01
                + p10.b() as f32 * w10
                + p11.b() as f32 * w11;
            if glow > 0.0 {
                // Two soft layers: a warm pool at the pointer (fading by 68%
                // of R) and a faint ring around 38% of R. Screen blending is
                // the native equivalent of the study's mix-blend-mode layer.
                let u = (distance / radius).clamp(0.0, 1.0);
                let pool = 0.34 * glow * (1.0 - u).powi(3);
                let ring = 0.11 * glow * (-((u - 0.42) / 0.060).powi(2)).exp();
                let over_r = ((pool + ring * 1.01) * 255.0).min(255.0);
                let over_g = ((pool * 0.965 + ring * 0.94) * 255.0).min(255.0);
                let over_b = ((pool * 0.84 + ring * 0.80) * 255.0).min(255.0);
                let screen = |v: f32, light: f32| 255.0 - (255.0 - v) * (255.0 - light) / 255.0;
                let r = screen(r, over_r);
                let g = screen(g, over_g);
                let b = screen(b, over_b);
                out.pixels_mut()[i] = Color32::from_rgb(
                    r.round().clamp(0.0, 255.0) as u8,
                    g.round().clamp(0.0, 255.0) as u8,
                    b.round().clamp(0.0, 255.0) as u8,
                );
            } else if sx != x as f32 || sy != y as f32 {
                out.pixels_mut()[i] = Color32::from_rgb(
                    r.round().clamp(0.0, 255.0) as u8,
                    g.round().clamp(0.0, 255.0) as u8,
                    b.round().clamp(0.0, 255.0) as u8,
                );
            }
        }
    }
    (out, report)
}

/// Pointer-driven state which lives in the UI, not in playback snapshots.
pub struct Gravity {
    lamp: [f32; 2],
    target: [f32; 2],
    strength: f32,
    target_strength: f32,
    last_frame: Option<Instant>,
    #[cfg(debug_assertions)]
    fixture: Option<[f32; 2]>,
}

impl Default for Gravity {
    fn default() -> Self {
        Self {
            lamp: [0.5, 0.5],
            target: [0.5, 0.5],
            strength: 0.0,
            target_strength: 0.0,
            last_frame: None,
            #[cfg(debug_assertions)]
            fixture: None,
        }
    }
}

impl Gravity {
    #[cfg(debug_assertions)]
    pub fn set_fixture(&mut self, pointer: Option<[f32; 2]>) {
        self.fixture = pointer.map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)]);
    }

    #[cfg(debug_assertions)]
    pub fn fixture(&self) -> Option<[f32; 2]> {
        self.fixture
    }

    pub fn update(&mut self, pointer: Option<[f32; 2]>, now: Instant) -> Option<LensFocus> {
        let pointer = pointer.map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)]);
        match pointer {
            Some(p) => {
                self.target = p;
                self.target_strength = 1.0;
                if self.strength <= MIN_VISIBLE_PULL {
                    // Enter directly at the new pointer; there is no visible
                    // field to glide from, so skip a stale exit position.
                    self.lamp = p;
                }
            }
            None => {
                self.target_strength = 0.0;
                // Fade in place: the old pointer is no longer a target once it
                // has left. This also lets the lamp reach exact rest when the
                // strength has dissipated, and a fresh entry after idle must
                // not reuse a stale frame time.
                self.target = self.lamp;
            }
        }
        let dt = self
            .last_frame
            .map(|last| {
                now.saturating_duration_since(last)
                    .as_secs_f32()
                    .clamp(1.0 / 240.0, 0.05)
            })
            .unwrap_or(1.0 / 60.0);
        self.last_frame = Some(now);
        // Rates match the study at 60 fps: strength eases ~20%/frame,
        // chasing pointer ~32%/frame. Real dt keeps the feel at other rates.
        let chase = 1.0 - (-dt * 22.0).exp();
        for axis in 0..2 {
            self.lamp[axis] += (self.target[axis] - self.lamp[axis]) * chase;
        }
        let ease = 1.0 - (-dt * 12.0).exp();
        self.strength += (self.target_strength - self.strength) * ease;
        if (self.target_strength - self.strength).abs() < 0.002 {
            self.strength = self.target_strength;
        }
        if self.target_strength > 0.0
            && (self.target[0] - self.lamp[0]).abs() < 0.00025
            && (self.target[1] - self.lamp[1]).abs() < 0.00025
        {
            self.lamp = self.target;
        }
        if self.target_strength == 0.0 && self.strength < MIN_VISIBLE_PULL {
            self.strength = 0.0;
            self.last_frame = None;
        }
        (self.strength > 0.0).then_some(LensFocus {
            center: self.lamp,
            strength: self.strength,
            radius_scale: 1.0,
        })
    }

    /// Immediate pointer lens for the reduced-motion setting. It still
    /// responds to a deliberate pointer position, but never eases, fades or
    /// schedules follow-up frames. This is why the effect remains discoverable
    /// when Windows client-area animations are disabled.
    pub fn snap(&mut self, pointer: Option<[f32; 2]>) -> Option<LensFocus> {
        self.last_frame = None;
        match pointer {
            Some(point) => {
                let point = [point[0].clamp(0.0, 1.0), point[1].clamp(0.0, 1.0)];
                self.lamp = point;
                self.target = point;
                self.strength = 1.0;
                self.target_strength = 1.0;
                Some(LensFocus {
                    center: point,
                    strength: 1.0,
                    radius_scale: 1.0,
                })
            }
            None => {
                self.target = self.lamp;
                self.strength = 0.0;
                self.target_strength = 0.0;
                None
            }
        }
    }

    /// While true the room asks egui for one short follow-up frame. Once the
    /// lamp has settled, no frame or texture rebuild is scheduled.
    pub fn is_animating(&self) -> bool {
        self.strength != self.target_strength || self.lamp != self.target
    }

    /// Leaving the listening room drops its transient lamp immediately.
    pub fn reset(&mut self) {
        self.lamp = [0.5, 0.5];
        self.target = [0.5, 0.5];
        self.strength = 0.0;
        self.target_strength = 0.0;
        self.last_frame = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(side: usize) -> ColorImage {
        let pixels = (0..side * side)
            .map(|i| {
                let x = (i % side) as u8;
                let y = (i / side) as u8;
                Color32::from_rgb(x.wrapping_mul(3), y.wrapping_mul(3), 100)
            })
            .collect();
        ColorImage::new([side, side], pixels)
    }

    #[test]
    fn zero_strength_is_exactly_the_lit_baseline() {
        let lit = gradient(64);
        let (out, report) = lens_warp(
            &lit,
            LensFocus {
                center: [0.2, 0.8],
                strength: 0.0,
                radius_scale: 1.0,
            },
            65.0,
            1.0,
        );
        assert_eq!(out.pixels(), lit.pixels());
        assert_eq!(report, LensReport::default());
    }

    #[test]
    fn zero_depth_keeps_the_warm_halo_but_does_not_move_pixels() {
        let lit = gradient(64);
        let focus = LensFocus {
            center: [0.5, 0.5],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let (out, _) = lens_warp(&lit, focus, 0.0, 1.0);
        assert!(out.pixels()[32 * 64 + 32].r() > lit.pixels()[32 * 64 + 32].r());
        let (out, _) = lens_warp(&lit, focus, 0.0, 0.0);
        assert_eq!(out.pixels(), lit.pixels());
    }

    #[test]
    fn sampling_is_identity_at_the_centre_and_outside_the_ramp() {
        let lit = gradient(128);
        let focus = LensFocus {
            center: [64.0 / 127.0, 64.0 / 127.0],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let (out, report) = lens_warp(&lit, focus, 65.0, 0.0);
        assert_eq!(out.pixels()[64 * 128 + 64], lit.pixels()[64 * 128 + 64]);
        assert_eq!(out.pixels()[0], lit.pixels()[0]);
        assert_eq!(out.pixels()[127 * 128 + 127], lit.pixels()[127 * 128 + 127]);
        let radius = 128.0 * PULL_RADIUS_FRACTION;
        assert!(report.inside > 0);
        assert!(report.inside < (2.0 * radius.ceil() + 2.0).powi(2) as u32);
    }

    #[test]
    fn the_lens_changes_pixels_near_but_not_at_its_centre() {
        let lit = gradient(128);
        let focus = LensFocus {
            center: [64.0 / 127.0, 64.0 / 127.0],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let (out, _) = lens_warp(&lit, focus, 65.0, 0.0);
        let at = |x: usize, y: usize| out.pixels()[y * 128 + x];
        assert_eq!(at(64, 64), lit.pixels()[64 * 128 + 64]);
        assert_ne!(at(78, 64), lit.pixels()[64 * 128 + 78]);
        // The field samples outward from the lamp on the right-hand side, so
        // this pixel takes its value from farther up the positive gradient.
        assert!(at(78, 64).r() > lit.pixels()[64 * 128 + 78].r());
    }

    #[test]
    fn lens_accepts_rectangular_artwork_and_sizes_its_ramp_by_the_short_side() {
        let (width, height) = (80usize, 50usize);
        let pixels = (0..width * height)
            .map(|i| {
                let x = i % width;
                let y = i / width;
                Color32::from_rgb((x * 3) as u8, (y * 5) as u8, 80)
            })
            .collect();
        let lit = ColorImage::new([width, height], pixels);
        let focus = LensFocus {
            center: [40.0 / 79.0, 25.0 / 49.0],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let (out, report) = lens_warp(&lit, focus, 65.0, 0.0);
        assert_eq!(out.resolution(), [width, height]);
        assert_eq!(out.pixels()[0], lit.pixels()[0]);
        assert_ne!(out.pixels(), lit.pixels());
        let radius = height as f32 * PULL_RADIUS_FRACTION;
        assert!(report.inside > 0);
        assert!(report.inside < (2.0 * radius.ceil() + 2.0).powi(2) as u32);
    }

    #[test]
    fn radius_scale_shrinks_the_ramp_to_the_visible_short_side() {
        let lit = gradient(128);
        let full = LensFocus {
            center: [0.5, 0.5],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let cropped = LensFocus {
            center: [0.5, 0.5],
            strength: 1.0,
            radius_scale: 0.625,
        };
        let (_, full_report) = lens_warp(&lit, full, 65.0, 0.0);
        let (_, cropped_report) = lens_warp(&lit, cropped, 65.0, 0.0);
        let expected = |scale: f32| {
            let radius = 128.0 * PULL_RADIUS_FRACTION * scale;
            let cx = 0.5 * 127.0;
            (0..128)
                .flat_map(|y| (0..128).map(move |x| (x as f32 - cx, y as f32 - cx)))
                .filter(|(dx, dy)| dx * dx + dy * dy < radius * radius)
                .count() as u32
        };
        assert_eq!(full_report.inside, expected(1.0));
        assert_eq!(cropped_report.inside, expected(0.625));
        assert!(cropped_report.inside < full_report.inside);
        assert_ne!(full.cache_token(65.0, 0.5), cropped.cache_token(65.0, 0.5));
    }

    #[test]
    fn outward_samples_are_clamped_on_all_cover_edges() {
        let lit = gradient(64);
        for center in [[0.1, 0.1], [0.9, 0.1], [0.1, 0.9], [0.9, 0.9]] {
            let (out, report) = lens_warp(
                &lit,
                LensFocus {
                    center,
                    strength: 1.0,
                    radius_scale: 1.0,
                },
                100.0,
                0.0,
            );
            assert!(
                report.edge_clamps > 0,
                "edge {center:?} must exercise its clamp"
            );
            assert_eq!(out.resolution(), [64, 64]);
            assert!(out.pixels().iter().all(|p| p.a() == 255));
        }
    }

    #[test]
    fn depth_reference_gives_a_near_and_full_pull_at_both_ends() {
        let lit = gradient(128);
        let focus = LensFocus {
            center: [0.5, 0.5],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let (shallow, _) = lens_warp(&lit, focus, 32.5, 0.0);
        let (full, _) = lens_warp(&lit, focus, 130.0, 0.0);
        let base = lit.pixels()[64 * 128 + 78].r() as i32;
        let d1 = (shallow.pixels()[64 * 128 + 78].r() as i32 - base).abs();
        let d2 = (full.pixels()[64 * 128 + 78].r() as i32 - base).abs();
        assert!(d1 > 0);
        assert!(d2 > d1, "the full pull moves farther than the half pull");
        assert!(
            (d2 as f32 / d1 as f32 - 2.0).abs() < 0.12,
            "32.5/65 is a half-strength pull and depth is capped at the reference"
        );
    }

    #[test]
    fn motion_enters_directly_eases_and_snaps_to_rest() {
        let start = Instant::now();
        let mut g = Gravity::default();
        assert!(g.update(None, start).is_none());
        assert!(!g.is_animating());
        let first = g
            .update(
                Some([0.2, 0.3]),
                start + std::time::Duration::from_millis(16),
            )
            .unwrap();
        assert_eq!(first.center, [0.2, 0.3]);
        assert!(first.strength > 0.0 && first.strength < 0.3);
        let mut t = start + std::time::Duration::from_millis(16);
        let mut last = first;
        for _ in 0..120 {
            t += std::time::Duration::from_millis(16);
            let now = g.update(Some([0.2, 0.3]), t).unwrap();
            assert!(now.strength >= last.strength);
            last = now;
        }
        assert_eq!(last.strength, 1.0);
        assert_eq!(last.center, [0.2, 0.3]);
        assert!(!g.is_animating());
    }

    #[test]
    fn release_fades_at_the_same_place_and_finishes_without_a_residual() {
        let start = Instant::now();
        let mut g = Gravity::default();
        let mut t = start;
        for _ in 0..120 {
            g.update(Some([0.62, 0.41]), t);
            t += std::time::Duration::from_millis(16);
        }
        let held = g.update(Some([0.62, 0.41]), t).unwrap();
        assert_eq!(held.strength, 1.0);
        let mut previous = held;
        let mut frames = 0;
        loop {
            t += std::time::Duration::from_millis(16);
            let next = g.update(None, t);
            frames += 1;
            match next {
                Some(next) => {
                    assert!(next.strength <= previous.strength);
                    assert_eq!(next.center, [0.62, 0.41]);
                    previous = next;
                }
                None => break,
            }
            assert!(frames < 100);
        }
        assert!(
            frames > 10 && frames < 60,
            "a short visible fade, then no frames"
        );
        assert!(!g.is_animating());
        // A fresh entry does not reappear at the old lamp position.
        let reentered = g
            .update(Some([0.1, 0.9]), t + std::time::Duration::from_millis(16))
            .unwrap();
        assert_eq!(reentered.center, [0.1, 0.9]);
    }

    #[test]
    fn reentry_during_fade_chases_rather_than_jumping() {
        let start = Instant::now();
        let mut g = Gravity::default();
        let mut t = start;
        for _ in 0..60 {
            g.update(Some([0.2, 0.2]), t);
            t += std::time::Duration::from_millis(16);
        }
        for _ in 0..8 {
            t += std::time::Duration::from_millis(16);
            g.update(None, t);
        }
        let before = g.update(None, t).unwrap();
        t += std::time::Duration::from_millis(16);
        let after = g.update(Some([0.8, 0.8]), t).unwrap();
        assert!(after.strength > before.strength);
        assert_eq!(before.center, [0.2, 0.2]);
        assert!(
            after.center[0] > before.center[0] && after.center[0] < 0.5,
            "one eased step toward the fresh pointer, not a jump"
        );
        assert!(
            after.center[0] > 0.2,
            "it follows, without teleporting to 0.8"
        );
    }

    #[test]
    fn quarter_pixel_quantization_coalesces_stationary_texture_work() {
        let focus = LensFocus {
            center: [0.6, 0.4],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let a = focus.cache_token(65.0, 0.5);
        let b = LensFocus {
            center: [0.6001, 0.4],
            strength: 1.0,
            radius_scale: 1.0,
        }
        .cache_token(65.0, 0.5);
        assert_eq!(a, b);
        let c = LensFocus {
            center: [0.6, 0.4],
            strength: 0.99,
            radius_scale: 1.0,
        }
        .cache_token(65.0, 0.5);
        assert_ne!(a, c);
        assert_ne!(a, focus.cache_token(66.0, 0.5));
        assert_ne!(a, focus.cache_token(65.0, 0.6));
    }

    #[test]
    #[ignore = "timing probe; run in release with --ignored --nocapture"]
    fn lens_timing_probe() {
        let lit = gradient(512);
        let focus = LensFocus {
            center: [0.5, 0.5],
            strength: 1.0,
            radius_scale: 1.0,
        };
        let mut samples = Vec::with_capacity(120);
        for _ in 0..120 {
            let t = Instant::now();
            let (out, report) = lens_warp(&lit, focus, 65.0, 0.55);
            std::hint::black_box((out, report));
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "lens512_ms p50={:.3} p95={:.3} max={:.3} samples=120 inside={} clamps={}",
            samples[60],
            samples[114],
            samples[119],
            lens_warp(&lit, focus, 65.0, 0.55).1.inside,
            lens_warp(&lit, focus, 65.0, 0.55).1.edge_clamps
        );
    }

    #[test]
    fn reduced_motion_snap_keeps_the_lens_visible_without_a_follow_up_frame() {
        let mut gravity = Gravity::default();
        let focus = gravity
            .snap(Some([0.25, 0.70]))
            .expect("reduced motion still shows the local lens under the pointer");
        assert_eq!(focus.center, [0.25, 0.70]);
        assert_eq!(focus.strength, 1.0);
        assert!(!gravity.is_animating(), "no easing frames are requested");
        let moved = gravity
            .snap(Some([0.80, 0.20]))
            .expect("pointer movement updates the lens directly");
        assert_eq!(moved.center, [0.80, 0.20]);
        assert!(!gravity.is_animating());
        assert!(gravity.snap(None).is_none());
        assert!(!gravity.is_animating());
    }
}
