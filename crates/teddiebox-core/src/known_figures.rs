//! The figures the box has read lately, with their tokens, so a figure put
//! back is recognised by its UID instead of being unlocked and read again,
//! as stock firmware's cache does.

use heapless::Vec;

/// How many figures are remembered: stock's eight.
pub const CAPACITY: usize = 8;

/// A figure, and the token read from it.
///
/// **The token is a credential.** It is never printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Known {
    pub uid: [u8; 8],
    pub token: [u8; 32],
}

impl core::fmt::Debug for Known {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Known")
            .field("uid", &self.uid)
            .finish_non_exhaustive()
    }
}

/// The last [`CAPACITY`] figures read, the most recent first.
#[derive(Debug, Default)]
pub struct KnownFigures {
    figures: Vec<Known, CAPACITY>,
}

impl KnownFigures {
    pub const fn new() -> Self {
        Self {
            figures: Vec::new(),
        }
    }

    /// The first figure, most recent first, for which `answers` is true, as
    /// stock firmware asks them. It becomes the most recent.
    pub fn find(&mut self, mut answers: impl FnMut(&[u8; 8]) -> bool) -> Option<Known> {
        let at = self.figures.iter().position(|known| answers(&known.uid))?;
        let known = self.figures.remove(at);
        self.put_first(known);
        Some(known)
    }

    /// Remembers a figure as the most recent, in place of what was known of
    /// it. When full, the least recently read one is forgotten.
    pub fn remember(&mut self, known: Known) {
        self.figures.retain(|old| old.uid != known.uid);
        if self.figures.is_full() {
            self.figures.pop();
        }
        self.put_first(known);
    }

    /// The token of the figure with `uid`, if it is remembered.
    pub fn token(&self, uid: &[u8; 8]) -> Option<[u8; 32]> {
        self.figures
            .iter()
            .find(|known| known.uid == *uid)
            .map(|known| known.token)
    }

    fn put_first(&mut self, known: Known) {
        // Room was made by the caller.
        let _ = self.figures.insert(0, known);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

    fn figure(n: u8) -> Known {
        Known {
            uid: [0xE0, 0x04, 0x03, 0, 0, 0, 0, n],
            token: [n; 32],
        }
    }

    fn remembering(ns: &[u8]) -> KnownFigures {
        let mut known = KnownFigures::new();
        for &n in ns {
            known.remember(figure(n));
        }
        known
    }

    /// Which figures are asked, in order, before `answering` answers.
    fn asked(known: &mut KnownFigures, answering: u8) -> (Option<Known>, Vec<u8>) {
        let mut asked = Vec::new();
        let found = known.find(|uid| {
            asked.push(uid[7]);
            uid[7] == answering
        });
        (found, asked)
    }

    #[test]
    fn a_remembered_figure_that_answers_is_found_with_its_token() {
        // Given
        let mut known = remembering(&[1, 2]);

        // When
        let (found, _) = asked(&mut known, 1);

        // Then
        assert_eq!(found, Some(figure(1)));
    }

    #[test]
    fn the_most_recent_figure_is_asked_first() {
        // Given
        let mut known = remembering(&[1, 2, 3]);

        // When
        let (_, asked) = asked(&mut known, 1);

        // Then
        assert_eq!(asked, [3, 2, 1]);
    }

    #[test]
    fn a_figure_found_becomes_the_most_recent() {
        // Given
        let mut known = remembering(&[1, 2, 3]);
        asked(&mut known, 1);

        // When
        let (_, asked) = asked(&mut known, 9);

        // Then
        assert_eq!(asked, [1, 3, 2]);
    }

    #[test]
    fn nothing_is_found_when_no_figure_answers() {
        // Given
        let mut known = remembering(&[1, 2]);

        // When
        let (found, _) = asked(&mut known, 9);

        // Then
        assert_eq!(found, None);
    }

    /// Stock's eight.
    #[test]
    fn a_ninth_figure_forgets_the_least_recently_read() {
        // Given
        let mut known = remembering(&[1, 2, 3, 4, 5, 6, 7, 8]);

        // When
        known.remember(figure(9));

        // Then
        let (_, asked) = asked(&mut known, 0);
        assert_eq!(asked, [9, 8, 7, 6, 5, 4, 3, 2]);
    }

    #[test]
    fn a_figure_read_again_is_remembered_once_with_its_new_token() {
        // Given
        let mut known = remembering(&[1, 2]);
        let reread = Known {
            token: [0xAA; 32],
            ..figure(1)
        };

        // When
        known.remember(reread);

        // Then
        let (_, asked) = asked(&mut known, 0);
        assert_eq!(asked, [1, 2]);
        assert_eq!(known.token(&figure(1).uid), Some([0xAA; 32]));
    }

    #[test]
    fn a_figure_never_read_has_no_token() {
        // Given
        let known = remembering(&[1]);

        // When
        let token = known.token(&figure(2).uid);

        // Then
        assert_eq!(token, None);
    }

    /// The token is a credential.
    #[test]
    fn a_figure_prints_without_its_token() {
        // Given: a token byte that appears nowhere in the UID
        let figure = Known {
            token: [0xAB; 32],
            ..figure(1)
        };

        // When
        let printed = std::format!("{figure:?}");

        // Then
        assert!(!printed.contains("171"), "{printed}");
    }
}
