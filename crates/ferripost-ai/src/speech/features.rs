//! Turns sound into what the speech model reads: how loud 128 pitches are,
//! a hundred times a second. The numbers follow NVIDIA NeMo, with which the
//! model was trained.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use super::SAMPLE_RATE;

pub(super) const PITCHES: usize = 128;
const FFT: usize = 512;
const WINDOW: usize = 400;
/// Samples between two frames.
pub(super) const HOP: usize = 160;
const BINS: usize = FFT / 2 + 1;
const PREEMPHASIS: f32 = 0.97;
/// Keeps the logarithm of silence finite.
const FLOOR: f32 = 1.0 / (1 << 24) as f32;

/// The weights of the frequencies that belong to one pitch.
struct Filter {
    first_bin: usize,
    weights: Vec<f32>,
}

pub(super) struct Features {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    filters: Vec<Filter>,
}

/// One row of frames for each pitch, one row after the other.
pub(super) struct Spectrogram {
    pub values: Vec<f32>,
    pub frames: usize,
}

impl Features {
    pub fn new() -> Self {
        let window = (0..WINDOW)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (WINDOW - 1) as f32).cos())
            .collect();
        Self {
            fft: FftPlanner::new().plan_fft_forward(FFT),
            window,
            filters: filters(),
        }
    }

    pub fn of(&self, samples: &[f32]) -> Spectrogram {
        let frames = samples.len() / HOP;
        let mut values = vec![0.0; PITCHES * frames];
        let sharpened = |i: usize| {
            let before = i.checked_sub(1).and_then(|i| samples.get(i));
            samples.get(i).map_or(0.0, |sample| {
                sample - PREEMPHASIS * before.copied().unwrap_or(0.0)
            })
        };
        let mut buffer = vec![Complex::default(); FFT];
        for frame in 0..frames {
            buffer.fill(Complex::default());
            // The window lies around the moment of the frame.
            let middle = frame * HOP;
            for (i, weight) in self.window.iter().enumerate() {
                if let Some(at) = (middle + i).checked_sub(WINDOW / 2) {
                    buffer[(FFT - WINDOW) / 2 + i].re = sharpened(at) * weight;
                }
            }
            self.fft.process(&mut buffer);
            for (pitch, filter) in self.filters.iter().enumerate() {
                let bins = &buffer[filter.first_bin..];
                let energy: f32 = filter
                    .weights
                    .iter()
                    .zip(bins)
                    .map(|(weight, bin)| weight * bin.norm_sqr())
                    .sum();
                values[pitch * frames + frame] = (energy + FLOOR).ln();
            }
        }
        if frames > 0 {
            values.chunks_exact_mut(frames).for_each(normalize);
        }
        Spectrogram { values, frames }
    }
}

/// Mean 0 and deviation 1, so that the volume does not matter.
fn normalize(row: &mut [f32]) {
    let count = row.len() as f32;
    let mean = row.iter().sum::<f32>() / count;
    let spread: f32 = row.iter().map(|value| (value - mean).powi(2)).sum();
    let deviation = (spread / (count - 1.0).max(1.0)).sqrt() + 1e-5;
    for value in row {
        *value = (*value - mean) / deviation;
    }
}

/// Triangles with the same area on the mel scale of Slaney's Auditory Toolbox.
fn filters() -> Vec<Filter> {
    const LINEAR: f32 = 200.0 / 3.0;
    const BEND: f32 = 1000.0 / LINEAR;
    let step = 6.4_f32.ln() / 27.0;
    let nyquist = SAMPLE_RATE as f32 / 2.0;
    let highest = BEND + (nyquist / 1000.0).ln() / step;
    let hertz = |mel: f32| {
        if mel < BEND {
            mel * LINEAR
        } else {
            1000.0 * ((mel - BEND) * step).exp()
        }
    };
    let edge = |i: usize| hertz(highest * i as f32 / (PITCHES + 1) as f32);
    (0..PITCHES)
        .map(|pitch| {
            let (low, peak, high) = (edge(pitch), edge(pitch + 1), edge(pitch + 2));
            let weight = |bin: usize| {
                let frequency = bin as f32 * nyquist / (BINS - 1) as f32;
                let up = (frequency - low) / (peak - low);
                let down = (high - frequency) / (high - peak);
                up.min(down).max(0.0) * 2.0 / (high - low)
            };
            let first_bin = (0..BINS).find(|bin| weight(*bin) > 0.0).unwrap_or(0);
            let weights = (first_bin..BINS)
                .map(weight)
                .take_while(|weight| *weight > 0.0)
                .collect();
            Filter { first_bin, weights }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hertz: f32, volume: f32) -> Vec<f32> {
        (0..SAMPLE_RATE)
            .map(|i| (2.0 * PI * hertz * i as f32 / SAMPLE_RATE as f32).sin() * volume)
            .collect()
    }

    /// The first numbers come from librosa.filters.mel (norm="slaney").
    #[test]
    fn the_filters_are_the_ones_of_the_training() {
        let filters = filters();
        for (pitch, bin, expected) in [
            (0, 1, 0.028_377_5),
            (20, 16, 0.026_375_2),
            (43, 33, 0.038_553_9),
            (90, 102, 0.010_858_3),
            (127, 250, 0.005_223_19),
        ] {
            let filter = &filters[pitch];
            let weight = filter.weights[bin - filter.first_bin];
            assert!((weight - expected).abs() < 1e-6, "{pitch}/{bin}: {weight}");
        }
    }

    #[test]
    fn a_tone_shows_at_its_pitch_at_any_volume() {
        let features = Features::new();
        // Silence first: every row is measured against itself.
        let sound = |volume| [vec![0.0; SAMPLE_RATE], tone(1000.0, volume)].concat();
        let loud = features.of(&sound(0.5));
        assert_eq!(loud.frames, 200);
        assert_eq!(loud.values.len(), PITCHES * 200);
        let rises = |pitch: usize| {
            let row = &loud.values[pitch * 200..][..200];
            row[150] - row[50]
        };
        assert!(rises(43) > 1.9, "{}", rises(43));
        let quiet = features.of(&sound(0.05));
        let at = 43 * 200 + 150;
        assert!((loud.values[at] - quiet.values[at]).abs() < 0.05);
    }

    #[test]
    fn hardly_any_sound_is_no_problem() {
        let features = Features::new();
        assert_eq!(features.of(&[]).frames, 0);
        let one = features.of(&[0.1; HOP]);
        assert!(one.values.iter().all(|value| value.is_finite()));
    }
}
