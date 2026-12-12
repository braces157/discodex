//! The tray and the HUD share the same names and embedded sprite sheets.
use std::sync::{Arc, OnceLock};

use gpui::RenderImage;
use image::{Frame, GenericImageView, ImageFormat};

pub const FRAME_MS: u64 = 125;
const FRAMES: usize = 16;
const WIDTH: u32 = 60;
const HEIGHT: u32 = 68;

pub struct Pet {
    pub id: &'static str,
    pub label: &'static str,
    sheet: Option<&'static [u8]>,
    preview: OnceLock<Arc<RenderImage>>,
}

macro_rules! pet {
    ($id:literal, $label:literal) => {
        Pet {
            id: $id,
            label: $label,
            preview: OnceLock::new(),
            sheet: Some(include_bytes!(concat!(
                "../assets/pixel-pets/sheets/",
                $id,
                ".png"
            ))),
        }
    };
}

pub static PETS: [Pet; 16] = [
    pet!("sunny", "Sunny — Tabby"),
    pet!("mochi", "Mochi — Bunny"),
    pet!("basil", "Basil — Dragon"),
    pet!("maple", "Maple — Red panda"),
    pet!("beat", "Beat — Penguin"),
    pet!("luna", "Luna — Tuxedo cat"),
    pet!("pip", "Pip — Frog"),
    pet!("toast", "Toast — Corgi"),
    pet!("nori", "Nori — Axolotl"),
    pet!("boo", "Boo — Ghost"),
    pet!("yuki", "Yuki — Arctic fox"),
    pet!("button", "Button — Mushroom bear"),
    pet!("echo", "Echo — Bat"),
    pet!("pico", "Pico — Hatchling"),
    pet!("bandit", "Bandit — Raccoon"),
    Pet {
        id: "off",
        label: "Off",
        sheet: None,
        preview: OnceLock::new(),
    },
];

pub fn find(id: &str) -> &'static Pet {
    PETS.iter()
        .find(|pet| pet.id.eq_ignore_ascii_case(id))
        .unwrap_or(&PETS[0])
}

// Row order in assets/pixel-pets/atlas.json.
#[derive(Clone, Copy)]
pub enum Animation {
    Idle,
    Thinking,
    Running,
    Waiting,
    Input,
    Done,
}

impl Animation {
    pub fn frame(self, elapsed_ms: u64) -> usize {
        self as usize * FRAMES + (elapsed_ms / FRAME_MS) as usize % FRAMES
    }
}

impl Pet {
    pub fn name(&self) -> &'static str {
        self.label
            .split_once(" — ")
            .map_or(self.label, |(name, _)| name)
    }

    fn decode_sheet(&self) -> Option<image::RgbaImage> {
        let sheet = image::load_from_memory_with_format(self.sheet?, ImageFormat::Png)
            .ok()?
            .into_rgba8();
        let rows = Animation::Done as u32 + 1;
        if sheet.dimensions() != (WIDTH * FRAMES as u32, HEIGHT * rows) {
            return None;
        }
        Some(sheet)
    }

    /// Keep only the first idle frame in the theme picker.
    pub fn preview(&self) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.preview.get() {
            return Some(image.clone());
        }
        let mut idle = self.decode_sheet()?.view(0, 0, WIDTH, HEIGHT).to_image();
        for pixel in idle.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(
            self.preview
                .get_or_init(|| Arc::new(RenderImage::new(vec![Frame::new(idle)])))
                .clone(),
        )
    }

    /// Decode just the selected pet. GPUI uploads frames on first use.
    pub fn load(&self) -> Option<Arc<RenderImage>> {
        let mut sheet = self.decode_sheet()?;
        let rows = sheet.height() / HEIGHT;
        for pixel in sheet.pixels_mut() {
            pixel.0.swap(0, 2); // GPUI expects BGRA.
        }
        let mut frames = Vec::with_capacity(FRAMES * rows as usize);
        for row in 0..rows {
            for col in 0..FRAMES as u32 {
                let frame = sheet.view(col * WIDTH, row * HEIGHT, WIDTH, HEIGHT);
                frames.push(Frame::new(frame.to_image()));
            }
        }
        Some(Arc::new(RenderImage::new(frames)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_pets_have_six_playable_loops() {
        assert!(find("off").load().is_none());
        assert_eq!(find("unknown").id, "sunny");
        for pet in PETS.iter().filter(|p| p.id != "off") {
            let image = pet.load().expect(pet.id);
            assert_eq!(image.frame_count(), 96);
            for row in 0..6 {
                let initial = image.as_bytes(row * FRAMES).unwrap();
                let (pixels, remainder) = initial.as_chunks::<4>();
                assert!(remainder.is_empty());
                assert!(pixels.iter().any(|pixel| pixel[3] != 0));
                assert!((1..FRAMES).any(|i| image.as_bytes(row * FRAMES + i).unwrap() != initial));
            }
        }
    }
}
