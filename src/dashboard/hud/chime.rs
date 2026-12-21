use super::HudKind;
use std::{
    f32::consts::{PI, TAU},
    sync::OnceLock,
};

#[link(name = "winmm")]
unsafe extern "system" {
    fn PlaySoundW(psz_sound: *const u16, hmod: *mut core::ffi::c_void, fdw_sound: u32) -> i32;
}

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;

pub(super) fn play_hud_chime(kind: HudKind) {
    static DONE_WAV: OnceLock<Vec<u8>> = OnceLock::new();
    static INPUT_WAV: OnceLock<Vec<u8>> = OnceLock::new();

    let wav = match kind {
        HudKind::Input => INPUT_WAV
            .get_or_init(|| synthesize_chime_wav(&[(659.25, 0.0, 0.14), (880.00, 0.09, 0.22)])),
        _ => DONE_WAV
            .get_or_init(|| synthesize_chime_wav(&[(783.99, 0.0, 0.14), (1046.50, 0.085, 0.24)])),
    };

    // SAFETY: `wav` lives in a `'static` `OnceLock<Vec<u8>>`, so the PCM WAV buffer remains
    // valid for the entire duration of asynchronous `SND_MEMORY | SND_ASYNC` playback.
    unsafe {
        let _ = PlaySoundW(
            wav.as_ptr() as *const u16,
            core::ptr::null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

fn synthesize_chime_wav(notes: &[(f32, f32, f32)]) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    const AMPLITUDE: f32 = 0.24;
    let total_secs = notes
        .iter()
        .map(|(_, start, dur)| start + dur)
        .fold(0.0_f32, f32::max);
    let total_samples = ((total_secs * SAMPLE_RATE as f32).ceil() as usize).max(1);
    let data_bytes = (total_samples * 2) as u32;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16_u32.to_le_bytes());
    buf.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1_u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    buf.extend_from_slice(&2_u16.to_le_bytes());
    buf.extend_from_slice(&16_u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..total_samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let mut mixed = 0.0_f32;
        for &(freq, start, dur) in notes {
            if t >= start && t < start + dur {
                let local = t - start;
                let attack = (local / 0.006).min(1.0);
                let attack_smooth = 0.5 - 0.5 * (attack * PI).cos();
                let tail_fade = ((dur - local) / 0.012).min(1.0);
                let decay = (-local / (dur * 0.38)).exp();
                let env = attack_smooth * tail_fade * decay;
                let tone = (TAU * freq * local).sin() + 0.16 * (TAU * freq * 2.0 * local).sin();
                mixed += tone * env * AMPLITUDE;
            }
        }
        let sample = (mixed.clamp(-0.95, 0.95) * i16::MAX as f32).round() as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_hud_chime_produces_valid_pcm_wav() {
        let wav = synthesize_chime_wav(&[(783.99, 0.0, 0.14), (1046.50, 0.085, 0.24)]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        assert!(data_len > 10_000);
        // Ensure audible non-zero samples without clipping.
        let peak = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_le_bytes(c).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 1_000 && peak < 25_000);
    }
}
