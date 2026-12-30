use crate::config::BlueLightConfig;
use crate::engine::RenderedFrame;

/// Computed RGBA overlay parameters for the Slint Blue Light Filter layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayTint {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// Alpha in `0.0..=1.0` for the warm amber layer.
    pub warm_alpha: f32,
    /// Alpha in `0.0..=1.0` for the black dimming layer.
    pub dim_alpha: f32,
}

impl OverlayTint {
    pub const NONE: Self = Self {
        r: 255,
        g: 170,
        b: 60,
        warm_alpha: 0.0,
        dim_alpha: 0.0,
    };

    pub fn from_config(cfg: &BlueLightConfig) -> Self {
        if !cfg.enabled {
            return Self::NONE;
        }
        let warmth = cfg.warmth.clamp(0.0, 1.0);
        let brightness = cfg.brightness.clamp(0.20, 1.0);

        let g = (205.0 - warmth * 68.0).round().clamp(100.0, 220.0) as u8;
        let b = (110.0 - warmth * 92.0).round().clamp(10.0, 120.0) as u8;

        Self {
            r: 255,
            g,
            b,
            warm_alpha: (warmth * 0.28).clamp(0.0, 0.30),
            dim_alpha: ((1.0 - brightness) * 0.85).clamp(0.0, 0.68),
        }
    }
}

/// Applies Night / Inverted PDF colors in place using luminance inversion with subtle sepia balance
/// so dark text becomes soft off-white on deep slate rather than harsh pure black/white.
pub fn apply_night_invert_in_place(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let inv_r = 255u8.saturating_sub(px[0]);
        let inv_g = 255u8.saturating_sub(px[1]);
        let inv_b = 255u8.saturating_sub(px[2]);

        // Map [0..255] into comfortable night range [22..238]
        px[0] = (22.0 + (inv_r as f32 / 255.0) * 214.0).round() as u8;
        px[1] = (23.0 + (inv_g as f32 / 255.0) * 212.0).round() as u8;
        px[2] = (28.0 + (inv_b as f32 / 255.0) * 210.0).round() as u8;
    }
}

/// Applies Blue Light warmth and brightness multipliers directly to an RGBA buffer.
/// Used when baking filters for canvas-only mode or thumbnail previews.
pub fn apply_blue_light_in_place(rgba: &mut [u8], cfg: &BlueLightConfig) {
    if !cfg.enabled {
        return;
    }
    let warmth = cfg.warmth.clamp(0.0, 1.0);
    let brightness = cfg.brightness.clamp(0.20, 1.0);

    let r_gain = brightness * (1.0 + warmth * 0.04).min(1.0);
    let g_gain = brightness * (1.0 - warmth * 0.14);
    let b_gain = brightness * (1.0 - warmth * 0.42);

    for px in rgba.chunks_exact_mut(4) {
        px[0] = ((px[0] as f32) * r_gain).round().clamp(0.0, 255.0) as u8;
        px[1] = ((px[1] as f32) * g_gain).round().clamp(0.0, 255.0) as u8;
        px[2] = ((px[2] as f32) * b_gain).round().clamp(0.0, 255.0) as u8;
    }
}

/// Returns a new frame with optional night inversion applied without mutating cached raw frames.
pub fn process_frame_for_display(frame: &RenderedFrame, night_invert: bool) -> RenderedFrame {
    if !night_invert {
        return frame.clone();
    }
    let mut cloned = frame.clone();
    apply_night_invert_in_place(&mut cloned.rgba);
    cloned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BlueLightPreset;

    #[test]
    fn disabled_filter_produces_zero_overlay() {
        let mut cfg = BlueLightConfig::default();
        cfg.apply_preset(BlueLightPreset::Off);
        let tint = OverlayTint::from_config(&cfg);
        assert_eq!(tint.warm_alpha, 0.0);
        assert_eq!(tint.dim_alpha, 0.0);
    }

    #[test]
    fn night_invert_flips_white_page_to_dark_slate() {
        let mut rgba = vec![255, 255, 255, 255, 0, 0, 0, 255];
        apply_night_invert_in_place(&mut rgba);
        assert!(rgba[0] < 40 && rgba[1] < 40 && rgba[2] < 45);
        assert!(rgba[4] > 210 && rgba[5] > 210 && rgba[6] > 210);
        assert_eq!(rgba[3], 255);
        assert_eq!(rgba[7], 255);
    }

    #[test]
    fn warmth_reduces_blue_channel_more_than_red() {
        let mut cfg = BlueLightConfig::default();
        cfg.apply_preset(BlueLightPreset::Amber);
        let mut rgba = vec![200, 200, 200, 255];
        apply_blue_light_in_place(&mut rgba, &cfg);
        assert!(rgba[0] > rgba[1]);
        assert!(rgba[1] > rgba[2]);
    }
}
