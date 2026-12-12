//! Accent colors for the desktop UI. Agent status and chart colors keep their own meanings.
use crate::hud_pet;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub accent: u32,
    pub pet: &'static str,
}

impl Theme {
    const fn new(name: &'static str, accent: u32, pet: &'static str) -> Self {
        Self { name, accent, pet }
    }

    pub fn find(name: &str) -> &'static Self {
        THEMES
            .iter()
            .find(|theme| theme.name.eq_ignore_ascii_case(name))
            .unwrap_or(&THEMES[0])
    }

    pub fn companion(self) -> &'static hud_pet::Pet {
        hud_pet::find(self.pet)
    }

    /// Mix the accent into a dark surface without changing its opacity.
    pub fn tint(self, base: u32, percent: u32) -> u32 {
        let channel = |shift: u32| {
            let from = (base >> shift) & 255;
            let to = (self.accent >> shift) & 255;
            ((from * (100 - percent) + to * percent) / 100) << shift
        };
        channel(16) | channel(8) | channel(0)
    }
}

pub const THEMES: &[Theme] = &[
    Theme::new("Amber", 0xFFBD4A, "sunny"),
    Theme::new("Tangerine", 0xFF8953, "maple"),
    Theme::new("Honey", 0xEFA973, "toast"),
    Theme::new("Cocoa", 0xDAA28D, "button"),
    Theme::new("Lemon", 0xFFE45A, "pico"),
    Theme::new("Lime", 0xB4E762, "pip"),
    Theme::new("Mint", 0x66DEB0, "basil"),
    Theme::new("Glacier", 0x95DBFF, "yuki"),
    Theme::new("Ocean", 0x7AA7FF, "beat"),
    Theme::new("Slate", 0xB7C2D6, "bandit"),
    Theme::new("Indigo", 0x999CFF, "luna"),
    Theme::new("Violet", 0xBC91FF, "echo"),
    Theme::new("Lilac", 0xD9C2FF, "boo"),
    Theme::new("Blossom", 0xFFB4CB, "mochi"),
    Theme::new("Rose", 0xFF80A5, "nori"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn themes_pair_every_pet_once() {
        let mut pets = HashSet::new();
        for theme in THEMES {
            assert_eq!(theme.companion().id, theme.pet);
            assert_eq!(Theme::find(theme.name).pet, theme.pet);
            assert!(pets.insert(theme.pet));
        }
        assert_eq!(pets.len(), hud_pet::PETS.len() - 1);
        assert_eq!(Theme::find("unknown").pet, "sunny");
    }
}
