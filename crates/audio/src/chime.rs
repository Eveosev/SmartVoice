//! Lightweight synthesized recording feedback chimes (Soft / Kalimba / Wood).
//!
//! Pure math waveforms played asynchronously through `cpal`'s default output
//! device so no binary audio assets are bundled and hotkey latency is unaffected.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundPreset {
    Off,
    Soft,
    Kalimba,
    Wood,
}

impl SoundPreset {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "soft" => Self::Soft,
            "kalimba" => Self::Kalimba,
            "wood" => Self::Wood,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Soft => "soft",
            Self::Kalimba => "kalimba",
            Self::Wood => "wood",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChimeCue {
    Start,
    Stop,
    Cancel,
}

/// Synthesize a short mono `f32` chime at `sample_rate` Hz.
/// Amplitude stays gentle (`<= 0.30`) with smooth attack/release envelopes.
pub fn synthesize_chime(preset: SoundPreset, cue: ChimeCue, sample_rate: u32) -> Vec<f32> {
    if preset == SoundPreset::Off || sample_rate == 0 {
        return Vec::new();
    }
    let notes: &[(f32, f32)] = match (preset, cue) {
        (SoundPreset::Soft, ChimeCue::Start) => &[(523.25, 0.045), (659.25, 0.055)],
        (SoundPreset::Soft, ChimeCue::Stop) => &[(659.25, 0.045), (523.25, 0.055)],
        (SoundPreset::Soft, ChimeCue::Cancel) => &[(392.0, 0.065)],
        (SoundPreset::Kalimba, ChimeCue::Start) => &[(587.33, 0.045), (880.0, 0.065)],
        (SoundPreset::Kalimba, ChimeCue::Stop) => &[(783.99, 0.045), (587.33, 0.060)],
        (SoundPreset::Kalimba, ChimeCue::Cancel) => &[(440.0, 0.065)],
        (SoundPreset::Wood, ChimeCue::Start) => &[(480.0, 0.032), (640.0, 0.038)],
        (SoundPreset::Wood, ChimeCue::Stop) => &[(600.0, 0.032), (430.0, 0.038)],
        (SoundPreset::Wood, ChimeCue::Cancel) => &[(310.0, 0.045)],
        (SoundPreset::Off, _) => &[],
    };

    let mut out = Vec::new();
    for &(freq, dur_s) in notes {
        let len = ((sample_rate as f32) * dur_s).round().max(1.0) as usize;
        for i in 0..len {
            let t = i as f32 / sample_rate as f32;
            let progress = i as f32 / len as f32;
            let env = envelope(preset, progress);
            let wave = match preset {
                SoundPreset::Soft => (TAU * freq * t).sin(),
                SoundPreset::Kalimba => {
                    0.72 * (TAU * freq * t).sin()
                        + 0.22 * (TAU * freq * 2.0 * t).sin() * (-6.0 * progress).exp()
                        + 0.06 * (TAU * freq * 3.0 * t).sin() * (-10.0 * progress).exp()
                }
                SoundPreset::Wood => {
                    (0.75 * (TAU * freq * t).sin() + 0.25 * (TAU * freq * 2.76 * t).sin())
                        * (-8.0 * progress).exp()
                }
                SoundPreset::Off => 0.0,
            };
            out.push((wave * env * 0.24).clamp(-0.30, 0.30));
        }
    }
    out
}

fn envelope(preset: SoundPreset, p: f32) -> f32 {
    let attack = match preset {
        SoundPreset::Wood => (p / 0.05).min(1.0),
        _ => (p / 0.12).min(1.0),
    };
    let release = match preset {
        SoundPreset::Wood => (1.0 - p).max(0.0),
        _ => ((1.0 - p) / 0.35).clamp(0.0, 1.0),
    };
    attack * release
}

/// Play a chime without blocking the caller. Missing output devices are ignored.
pub fn play_chime_async(preset: SoundPreset, cue: ChimeCue) {
    if preset == SoundPreset::Off {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("smartvoice-chime".into())
        .spawn(move || {
            let _ = play_chime_blocking(preset, cue);
        });
}

fn play_chime_blocking(preset: SoundPreset, cue: ChimeCue) -> Result<(), String> {
    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return Ok(());
    };
    let config = device
        .default_output_config()
        .map_err(|e| e.to_string())?;
    let rate = config.sample_rate().0;
    let channels = config.channels() as usize;
    let mono = synthesize_chime(preset, cue, rate);
    if mono.is_empty() || channels == 0 {
        return Ok(());
    }
    let duration_ms = ((mono.len() as u64) * 1000 / rate.max(1) as u64).saturating_add(45);
    let done = Arc::new(AtomicBool::new(false));
    let done_cb = Arc::clone(&done);
    let mut cursor = 0usize;

    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => {
            let cfg: cpal::StreamConfig = config.into();
            device
                .build_output_stream(
                    &cfg,
                    move |out: &mut [f32], _| {
                        for frame in out.chunks_mut(channels) {
                            let sample = mono.get(cursor).copied().unwrap_or(0.0);
                            if cursor < mono.len() {
                                cursor += 1;
                            } else {
                                done_cb.store(true, Ordering::Relaxed);
                            }
                            for ch in frame.iter_mut() {
                                *ch = sample;
                            }
                        }
                    },
                    |_| {},
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        cpal::SampleFormat::I16 => {
            let cfg: cpal::StreamConfig = config.into();
            device
                .build_output_stream(
                    &cfg,
                    move |out: &mut [i16], _| {
                        for frame in out.chunks_mut(channels) {
                            let sample = mono.get(cursor).copied().unwrap_or(0.0);
                            if cursor < mono.len() {
                                cursor += 1;
                            } else {
                                done_cb.store(true, Ordering::Relaxed);
                            }
                            let scaled = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
                            for ch in frame.iter_mut() {
                                *ch = scaled;
                            }
                        }
                    },
                    |_| {},
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        cpal::SampleFormat::U16 => {
            let cfg: cpal::StreamConfig = config.into();
            device
                .build_output_stream(
                    &cfg,
                    move |out: &mut [u16], _| {
                        for frame in out.chunks_mut(channels) {
                            let sample = mono.get(cursor).copied().unwrap_or(0.0);
                            if cursor < mono.len() {
                                cursor += 1;
                            } else {
                                done_cb.store(true, Ordering::Relaxed);
                            }
                            let scaled = ((sample.clamp(-1.0, 1.0) + 1.0) * 32767.5) as u16;
                            for ch in frame.iter_mut() {
                                *ch = scaled;
                            }
                        }
                    },
                    |_| {},
                    None,
                )
                .map_err(|e| e.to_string())?
        }
        _ => return Ok(()),
    };

    stream.play().map_err(|e| e.to_string())?;
    let waited = std::time::Instant::now();
    let max_wait = Duration::from_millis(duration_ms.max(80));
    while !done.load(Ordering::Relaxed) && waited.elapsed() < max_wait {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(15));
    drop(stream);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_synthesize_gentle_bounded_waveforms() {
        assert!(synthesize_chime(SoundPreset::Off, ChimeCue::Start, 48_000).is_empty());
        for preset in [SoundPreset::Soft, SoundPreset::Kalimba, SoundPreset::Wood] {
            for cue in [ChimeCue::Start, ChimeCue::Stop, ChimeCue::Cancel] {
                let pcm = synthesize_chime(preset, cue, 16_000);
                assert!(!pcm.is_empty(), "{preset:?} {cue:?}");
                assert!(pcm.iter().all(|s| s.is_finite() && s.abs() <= 0.30));
                assert!(pcm.first().copied().unwrap().abs() < 0.05);
                assert!(pcm.last().copied().unwrap().abs() < 0.05);
            }
        }
    }

    #[test]
    fn parse_defaults_unknown_to_off() {
        assert_eq!(SoundPreset::parse("soft"), SoundPreset::Soft);
        assert_eq!(SoundPreset::parse("KALIMBA"), SoundPreset::Kalimba);
        assert_eq!(SoundPreset::parse("wood"), SoundPreset::Wood);
        assert_eq!(SoundPreset::parse("unknown"), SoundPreset::Off);
    }
}
