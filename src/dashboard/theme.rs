use std::{
    collections::BTreeMap,
    io::Cursor,
    sync::{Arc, Mutex},
};

use gpui::{Image, ImageFormat};
use image::ImageFormat as ImgFormat;

pub const BG_CANVAS: u32 = 0x09090B;
pub const BG_SURFACE: u32 = 0x111113;
pub const BG_RECESSED: u32 = 0x0B0B0D;
pub const BG_ELEVATED: u32 = 0x1C1C20;
pub const BG_TOOLTIP: u32 = 0x141417;
pub const BG_HOVER: u32 = 0xFFFFFF0A;
pub const BG_ROW_HOVER: u32 = 0xFFFFFF06;

pub const BORDER_OUTER: u32 = 0x2A2A2FFF;
pub const BORDER_SUBTLE: u32 = 0x222226FF;
pub const BORDER_STRONG: u32 = 0x3F3F46FF;
pub const GRID_LINE: u32 = 0x27272AFF;
pub const TRACK_BG: u32 = 0x1F1F24FF;

pub const TEXT_PRIMARY: u32 = 0xFAFAFA;
pub const TEXT_SECONDARY: u32 = 0xA1A1AA;
pub const TEXT_MUTED: u32 = 0x71717A;

pub const ACCENT_LIME: u32 = 0xE4E4E7;
pub const ACCENT_LIME_SOFT: u32 = 0xE4E4E716;
pub const ACCENT_LIME_BORDER: u32 = 0xE4E4E733;

pub const ACCENT_COST: u32 = 0x60A5FA;

pub const ACCENT_CALLS: u32 = 0x94A3B8;

pub const ACCENT_POS: u32 = 0x4ADE80;
pub const ACCENT_POS_SOFT: u32 = 0x4ADE8016;
pub const ACCENT_POS_BORDER: u32 = 0x4ADE8038;

pub const ACCENT_REASONING: u32 = 0x818CF8;
pub const ACCENT_AMBER: u32 = 0xD4A359;
pub const ACCENT_AMBER_SOFT: u32 = 0xD4A35916;
pub const ACCENT_AMBER_BORDER: u32 = 0xD4A35933;
pub const ACCENT_ERR: u32 = 0xF87171;
pub const ACCENT_ERR_SOFT: u32 = 0xF8717116;
pub const ACCENT_ERR_BORDER: u32 = 0xF8717138;

pub const FONT_UI: &str = "Segoe UI Variable";
pub const FONT_MONO: &str = "Cascadia Mono";
pub const FONT_ICON: &str = "Segoe Fluent Icons";

pub const COMPACT_WIDTH: f32 = 548.0;
pub const COMPACT_HEIGHT: f32 = 756.0;
pub const WIDE_WIDTH: f32 = 940.0;
pub const WIDE_HEIGHT: f32 = 868.0;

pub struct Assets {
    pub brand: Arc<Image>,
    hud_brand: Mutex<Option<Arc<Image>>>,
    pub providers: BTreeMap<&'static str, Arc<Image>>,
    raw_providers: BTreeMap<&'static str, &'static [u8]>,
    hud_providers: Mutex<BTreeMap<&'static str, Arc<Image>>>,
}

impl Assets {
    /// Loads embedded brand and provider PNG marks for the dashboard.
    pub fn load() -> Self {
        let icons: [(&'static str, &[u8]); 32] = [
            ("codex", include_bytes!("../../assets/logos/codex.png")),
            (
                "claude-code",
                include_bytes!("../../assets/logos/claude-code.png"),
            ),
            (
                "deepseek-harness",
                include_bytes!("../../assets/logos/deepseek-harness.png"),
            ),
            ("chatgpt", include_bytes!("../../assets/logos/chatgpt.png")),
            ("claude", include_bytes!("../../assets/logos/claude.png")),
            ("gemini", include_bytes!("../../assets/logos/gemini.png")),
            ("cursor", include_bytes!("../../assets/logos/cursor.png")),
            (
                "windsurf",
                include_bytes!("../../assets/logos/windsurf.png"),
            ),
            (
                "antigravity",
                include_bytes!("../../assets/logos/antigravity.png"),
            ),
            ("trae", include_bytes!("../../assets/logos/trae.png")),
            ("kiro", include_bytes!("../../assets/logos/kiro.png")),
            ("zed", include_bytes!("../../assets/logos/zed.png")),
            (
                "opencode",
                include_bytes!("../../assets/logos/opencode.png"),
            ),
            ("aider", include_bytes!("../../assets/logos/aider.png")),
            (
                "github-copilot",
                include_bytes!("../../assets/logos/github-copilot.png"),
            ),
            ("cline", include_bytes!("../../assets/logos/cline.png")),
            (
                "roo-code",
                include_bytes!("../../assets/logos/roo-code.png"),
            ),
            (
                "continue",
                include_bytes!("../../assets/logos/continue.png"),
            ),
            (
                "perplexity",
                include_bytes!("../../assets/logos/perplexity.png"),
            ),
            (
                "microsoft-copilot",
                include_bytes!("../../assets/logos/microsoft-copilot.png"),
            ),
            ("poe", include_bytes!("../../assets/logos/poe.png")),
            (
                "gemini-cli",
                include_bytes!("../../assets/logos/gemini-cli.png"),
            ),
            (
                "qwen-code",
                include_bytes!("../../assets/logos/qwen-code.png"),
            ),
            (
                "copilot-cli",
                include_bytes!("../../assets/logos/copilot-cli.png"),
            ),
            (
                "factory-droid",
                include_bytes!("../../assets/logos/factory-droid.png"),
            ),
            ("goose", include_bytes!("../../assets/logos/goose.png")),
            ("crush", include_bytes!("../../assets/logos/crush.png")),
            (
                "kilo-code",
                include_bytes!("../../assets/logos/kilo-code.png"),
            ),
            ("junie", include_bytes!("../../assets/logos/junie.png")),
            ("amp", include_bytes!("../../assets/logos/amp.png")),
            ("t3-code", include_bytes!("../../assets/logos/t3-code.png")),
            ("zcode", include_bytes!("../../assets/logos/zcode.png")),
        ];
        let mut providers = BTreeMap::new();
        let mut raw_providers = BTreeMap::new();
        for (slug, bytes) in icons {
            providers.insert(
                slug,
                Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())),
            );
            raw_providers.insert(slug, bytes);
        }
        Self {
            brand: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../assets/brand/discodex-64.png").to_vec(),
            )),
            hud_brand: Mutex::new(None),
            providers,
            raw_providers,
            hud_providers: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn hud_brand_icon(&self) -> Arc<Image> {
        let mut guard = self
            .hud_brand
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(img) = guard.as_ref() {
            return img.clone();
        }
        let raw = include_bytes!("../../assets/brand/discodex-64.png");
        let processed = blend_dark_plate_to_black(raw)
            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
            .unwrap_or_else(|| self.brand.clone());
        *guard = Some(processed.clone());
        processed
    }

    pub fn provider_icon(&self, provider: &str) -> Option<Arc<Image>> {
        self.providers
            .get(provider.trim().to_ascii_lowercase().as_str())
            .cloned()
    }

    /// Returns a provider mark whose dark charcoal background plate (if any) has been
    /// smoothly keyed to pure `#000000` so it melts seamlessly into the pitch-black HUD.
    pub fn hud_provider_icon(&self, provider: &str) -> Option<Arc<Image>> {
        let key = provider.trim().to_ascii_lowercase();
        let (&slug, &raw) = self.raw_providers.get_key_value(key.as_str())?;
        {
            let cache = self
                .hud_providers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(img) = cache.get(slug) {
                return Some(img.clone());
            }
        }
        let processed = blend_dark_plate_to_black(raw)
            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
            .or_else(|| self.providers.get(slug).cloned())?;
        let mut cache = self
            .hud_providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(slug, processed.clone());
        Some(processed)
    }
}

/// Keys dark charcoal icon background plates smoothly to `#000000` while preserving
/// light icons, pure-black icons, and colorful foreground marks.
pub(crate) fn blend_dark_plate_to_black(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let mut rgba = image::load_from_memory_with_format(png_bytes, ImgFormat::Png)
        .ok()?
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    if w < 8 || h < 8 {
        return None;
    }

    // Sample interior edge points (avoiding rounded transparent outer corners).
    let samples = [
        rgba.get_pixel(w / 2, (h / 10).max(1)).0,
        rgba.get_pixel((w / 10).max(1), h / 2).0,
        rgba.get_pixel(w - 1 - (w / 10).max(1), h / 2).0,
        rgba.get_pixel(w / 2, h - 1 - (h / 10).max(1)).0,
    ];
    let plate = samples.into_iter().find(|&[r, g, b, a]| {
        if a < 200 {
            return false;
        }
        let lum = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
        lum < 58.0 && (r > 3 || g > 3 || b > 3)
    })?;

    let (pr, pg, pb) = (
        f32::from(plate[0]),
        f32::from(plate[1]),
        f32::from(plate[2]),
    );
    for pixel in rgba.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        if a == 0 {
            continue;
        }
        let dr = f32::from(r) - pr;
        let dg = f32::from(g) - pg;
        let db = f32::from(b) - pb;
        let dist = (dr * dr + dg * dg + db * db).sqrt();
        if dist < 24.0 {
            let k = ((dist - 8.0) / 16.0).clamp(0.0, 1.0);
            pixel.0 = [
                (f32::from(r) * k).round() as u8,
                (f32::from(g) * k).round() as u8,
                (f32::from(b) * k).round() as u8,
                a,
            ];
        }
    }

    let mut out = Cursor::new(Vec::new());
    rgba.write_to(&mut out, ImgFormat::Png).ok()?;
    Some(out.into_inner())
}

pub fn with_alpha(rgb_hex: u32, alpha: u8) -> u32 {
    ((rgb_hex & 0x00FF_FFFF) << 8) | u32::from(alpha)
}

pub fn provider_display(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => "Codex".into(),
        "claude-code" => "Claude Code".into(),
        "antigravity" => "Antigravity".into(),
        "deepseek-harness" => "DeepSeek".into(),
        "gemini-cli" => "Gemini CLI".into(),
        "qwen-code" => "Qwen Code".into(),
        "opencode" => "OpenCode".into(),
        "kilo-code" => "Kilo Code".into(),
        "factory-droid" => "Factory Droid".into(),
        "copilot-cli" => "Copilot CLI".into(),
        "junie" => "Junie".into(),
        "cline" => "Cline".into(),
        "roo-code" => "Roo Code".into(),
        "zed" => "Zed".into(),
        "crush" => "Crush".into(),
        "aider" => "Aider".into(),
        "t3-code" => "T3 Code".into(),
        "zcode" => "ZCode".into(),
        "" => "Unknown".into(),
        _ => provider.into(),
    }
}

pub fn provider_color(provider: &str) -> u32 {
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => 0xE4E4E7,
        "claude-code" => 0x60A5FA,
        "antigravity" => 0x94A3B8,
        "deepseek-harness" => 0x818CF8,
        "gemini-cli" => 0x7DD3FC,
        "qwen-code" => 0xA1A1AA,
        "opencode" => 0x64748B,
        "kilo-code" => 0xCBD5E1,
        "factory-droid" => 0x71717A,
        "copilot-cli" => 0x93C5FD,
        "junie" => 0x86EFAC,
        "cline" => 0xA8A29E,
        "roo-code" => 0xA5B4FC,
        "zed" => 0xBAE6FD,
        "crush" => 0xFCA5A5,
        "aider" => 0xD4D4D8,
        "t3-code" => 0xE5E5EA,
        "zcode" => 0xE2E8F0,
        _ => ACCENT_CALLS,
    }
}

pub fn provider_short(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "codex" => "CX".into(),
        "claude-code" => "CC".into(),
        "antigravity" => "AG".into(),
        "deepseek-harness" => "DS".into(),
        "gemini-cli" => "GM".into(),
        "qwen-code" => "QW".into(),
        "opencode" => "OC".into(),
        "kilo-code" => "KC".into(),
        "factory-droid" => "FD".into(),
        "copilot-cli" => "CP".into(),
        "junie" => "JN".into(),
        "cline" => "CL".into(),
        "roo-code" => "RC".into(),
        "zed" => "ZD".into(),
        "crush" => "CR".into(),
        "aider" => "AD".into(),
        "t3-code" => "T3".into(),
        "zcode" => "ZC".into(),
        other => other
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(2)
            .collect::<String>()
            .to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_dark_plate_keys_claude_code_charcoal_plate_to_pure_black() {
        let raw = include_bytes!("../../assets/logos/claude-code.png");
        let original = image::load_from_memory(raw).unwrap().to_rgba8();
        let (w, h) = original.dimensions();
        let sample_before = original.get_pixel(w / 2, (h / 10).max(1)).0;

        let blended_bytes = blend_dark_plate_to_black(raw)
            .expect("claude-code.png dark charcoal plate should be blended");
        let blended = image::load_from_memory(&blended_bytes).unwrap().to_rgba8();
        let sample_after = blended.get_pixel(w / 2, (h / 10).max(1)).0;

        assert!(
            sample_before[0] > 3 || sample_before[1] > 3 || sample_before[2] > 3,
            "expected non-black dark plate before blend, got {sample_before:?}"
        );
        assert_eq!(
            [sample_after[0], sample_after[1], sample_after[2]],
            [0, 0, 0]
        );

        // Ensure bright foreground pixels (the Claude terracotta mark) remain vivid.
        let has_bright_foreground = blended
            .pixels()
            .any(|p| p.0[3] > 200 && (p.0[0] > 160 || p.0[1] > 100));
        assert!(has_bright_foreground);
    }
}
