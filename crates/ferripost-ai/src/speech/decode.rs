//! Reads the words out of what the model heard, one token after the other.

use std::ops::Range;

/// The parts of the network that know which token comes next.
pub(super) trait Predictor {
    type Error;

    /// The token that follows `written` at this moment of the recording, and
    /// how many moments later the next one is to be looked for.
    fn next(&mut self, moment: usize, written: Option<usize>) -> Result<Guess, Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Guess {
    /// `None`: nothing new is said here.
    pub token: Option<usize>,
    pub skip: usize,
}

/// More tokens than this in one moment are a loop, not speech.
const MOST_AT_ONCE: usize = 10;

/// A token and the moment in which it was heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Heard {
    pub moment: usize,
    pub token: usize,
}

/// The tokens of the recording, always the likeliest one.
pub(super) fn tokens<P: Predictor>(
    predictor: &mut P,
    moments: usize,
) -> Result<Vec<Heard>, P::Error> {
    let mut tokens: Vec<Heard> = Vec::new();
    let mut moment = 0;
    let mut at_once = 0;
    while moment < moments {
        let guess = predictor.next(moment, tokens.last().map(|last| last.token))?;
        tokens.extend(guess.token.map(|token| Heard { moment, token }));
        at_once += 1;
        let stuck = guess.token.is_none() || at_once >= MOST_AT_ONCE;
        let skip = if stuck { guess.skip.max(1) } else { guess.skip };
        if skip > 0 {
            moment += skip;
            at_once = 0;
        }
    }
    Ok(tokens)
}

/// The longest stretches without a token, `longest` moments or more each. A
/// speaker pauses there, or the model has left something out.
pub(super) fn gaps(tokens: &[Heard], moments: usize, longest: usize) -> Vec<Range<usize>> {
    let starts = std::iter::once(0).chain(tokens.iter().map(|heard| heard.moment + 1));
    let ends = tokens.iter().map(|heard| heard.moment).chain([moments]);
    starts
        .zip(ends)
        .filter(|(start, end)| start + longest <= *end)
        .map(|(start, end)| start..end)
        .collect()
}

/// Token texts by number, from lines such as `▁the 279`.
pub(super) fn vocabulary(lines: &str) -> Vec<String> {
    lines
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .map(|(text, _)| text.to_owned())
        .collect()
}

/// Joins tokens to text. Marks such as `<unk>` are no words.
pub(super) fn text(vocabulary: &[String], tokens: &[Heard]) -> String {
    let text: String = tokens
        .iter()
        .filter_map(|heard| vocabulary.get(heard.token))
        .filter(|token| !(token.starts_with('<') && token.ends_with('>')))
        .map(|token| token.replace('▁', " "))
        .collect();
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers from a list and notes what it was asked.
    struct Script {
        guesses: Vec<(Option<usize>, usize)>,
        asked: Vec<(usize, Option<usize>)>,
    }

    impl Predictor for Script {
        type Error = ();

        fn next(&mut self, moment: usize, written: Option<usize>) -> Result<Guess, ()> {
            let (token, skip) = *self.guesses.get(self.asked.len()).ok_or(())?;
            self.asked.push((moment, written));
            Ok(Guess { token, skip })
        }
    }

    fn run(guesses: &[(Option<usize>, usize)], moments: usize) -> (Vec<usize>, Script) {
        let mut script = Script {
            guesses: guesses.to_vec(),
            asked: Vec::new(),
        };
        let heard = tokens(&mut script, moments).expect("enough guesses");
        (heard.iter().map(|heard| heard.token).collect(), script)
    }

    #[test]
    fn tokens_follow_each_other_at_their_moments() {
        let (tokens, script) = run(&[(Some(7), 0), (Some(8), 2), (None, 0), (Some(9), 4)], 5);
        assert_eq!(tokens, [7, 8, 9]);
        let expected = [(0, None), (0, Some(7)), (2, Some(8)), (3, Some(8))];
        assert_eq!(script.asked, expected);
    }

    #[test]
    fn a_loop_ends() {
        let (tokens, _) = run(&[(Some(1), 0); 20], 2);
        assert_eq!(tokens.len(), 2 * MOST_AT_ONCE);
        assert_eq!(run(&[], 0).0, Vec::<usize>::new());
    }

    #[test]
    fn stretches_without_a_token_are_found() {
        let heard = [30, 31, 31, 70].map(|moment| Heard { moment, token: 1 });
        assert_eq!(gaps(&heard, 80, 25), [0..30, 32..70]);
        assert_eq!(gaps(&heard, 96, 25), [0..30, 32..70, 71..96]);
        assert_eq!(gaps(&[], 25, 25).first(), Some(&(0..25)));
        assert!(gaps(&[], 24, 25).is_empty());
    }

    #[test]
    fn tokens_become_text() {
        let vocabulary = vocabulary("<unk> 0\n▁Liebe 1\n▁L 2\nena 3\n, 4\n<blk> 5\n");
        let heard = [1, 2, 3, 0, 4, 99].map(|token| Heard { moment: 0, token });
        assert_eq!(text(&vocabulary, &heard), "Liebe Lena,");
        assert_eq!(text(&vocabulary, &[]), "");
    }
}
