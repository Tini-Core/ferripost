//! Cuts a long recording where the speaker pauses.

use super::SAMPLE_RATE;

/// In longer pieces the model leaves out more, and it needs more memory.
const LONGEST: usize = 15 * SAMPLE_RATE;
/// A piece needs some context to be understood.
const SHORTEST: usize = 5 * SAMPLE_RATE;
/// A pause between two sentences lasts about this long.
const PAUSE: usize = SAMPLE_RATE * 3 / 10;
const STEP: usize = SAMPLE_RATE / 50;

/// Pieces of 15 seconds at most, each cut in the quietest moment.
pub(super) fn split(samples: &[f32]) -> Vec<&[f32]> {
    let mut pieces = Vec::new();
    let mut rest = samples;
    while rest.len() > LONGEST {
        let (piece, after) = rest.split_at(quietest(rest));
        pieces.push(piece);
        rest = after;
    }
    pieces.push(rest);
    pieces
}

/// The average energy.
pub(super) fn loudness(samples: &[f32]) -> f32 {
    let energy: f32 = samples.iter().map(|sample| sample * sample).sum();
    energy / samples.len().max(1) as f32
}

/// The middle of the quietest pause where a piece may end.
fn quietest(samples: &[f32]) -> usize {
    let loudness = |start: usize| loudness(&samples[start..start + PAUSE]);
    // Something must be left for the last piece.
    let end = LONGEST.min(samples.len() - SAMPLE_RATE);
    (SHORTEST..end - PAUSE)
        .step_by(STEP)
        .min_by(|a, b| loudness(*a).total_cmp(&loudness(*b)))
        .map_or(LONGEST, |start| start + PAUSE / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_recording_stays_whole() {
        assert_eq!(split(&[]).len(), 1);
        assert_eq!(split(&vec![0.5; LONGEST]).len(), 1);
    }

    #[test]
    fn a_long_recording_is_cut_in_its_pauses() {
        let mut samples = vec![0.5; 50 * SAMPLE_RATE];
        for second in [12, 24] {
            samples[second * SAMPLE_RATE..][..PAUSE * 2].fill(0.001);
        }
        let pieces = split(&samples);
        let first = pieces[0].len();
        let second = first + pieces[1].len();
        assert!((12 * SAMPLE_RATE..12 * SAMPLE_RATE + PAUSE * 2).contains(&first));
        assert!((24 * SAMPLE_RATE..24 * SAMPLE_RATE + PAUSE * 2).contains(&second));
        assert!(pieces.iter().all(|piece| piece.len() <= LONGEST));
        assert_eq!(pieces.concat(), samples, "nothing is lost");
    }

    #[test]
    fn someone_who_never_pauses_is_cut_too() {
        for length in [LONGEST + 1, LONGEST * 2, 60 * SAMPLE_RATE] {
            let samples = vec![0.5; length];
            let pieces = split(&samples);
            assert!(pieces.iter().all(|p| !p.is_empty() && p.len() <= LONGEST));
            assert_eq!(pieces.concat().len(), length);
        }
    }
}
