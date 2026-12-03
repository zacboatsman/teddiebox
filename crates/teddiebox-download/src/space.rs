//! Making room on the card before a download, as stock firmware does: below 10
//! % free, the oldest downloads go, until 30 % is free.
//!
//! Only stories the box downloaded itself are ever removed: they are the ones
//! with a sidecar. System sounds and stories copied onto the card by hand
//! have none. "Oldest" is the order the box downloaded them in, kept in each
//! sidecar, because the box has no clock to date its files by.

use crate::ContentPath;

/// Below this share of the card free, room is made: stock's 10 %.
pub const ROOM_BELOW_PERCENT: u64 = 10;

/// Room is made until this share is free: stock's 30 %.
pub const ROOM_UNTIL_PERCENT: u64 = 30;

/// Whether a card with `free` of `size` bytes free needs room made.
pub const fn needs_room(free: u64, size: u64) -> bool {
    free * 100 < size * ROOM_BELOW_PERCENT
}

/// Whether enough room has been made on a card with `free` of `size` bytes
/// free.
pub const fn has_room(free: u64, size: u64) -> bool {
    free * 100 >= size * ROOM_UNTIL_PERCENT
}

/// What one pass over the card's downloads found: the oldest one, and the
/// newest order seen.
///
/// Fed one download at a time, so no list of them needs memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Survey {
    keep: ContentPath,
    oldest: Option<(u32, ContentPath)>,
}

impl Survey {
    /// A survey that never picks `keep`: the story being downloaded.
    pub const fn new(keep: ContentPath) -> Self {
        Self { keep, oldest: None }
    }

    /// One download on the card, and its place in the download order, or
    /// `None` for a sidecar written before the box kept the order, which
    /// counts as the oldest.
    pub fn note(&mut self, path: ContentPath, order: Option<u32>) {
        if path == self.keep {
            return;
        }
        let order = order.unwrap_or(0);
        if self.oldest.is_none_or(|(oldest, _)| order < oldest) {
            self.oldest = Some((order, path));
        }
    }

    /// The download to remove first, if there is one to remove.
    pub fn oldest(&self) -> Option<ContentPath> {
        self.oldest.map(|(_, path)| path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(n: u32) -> ContentPath {
        ContentPath {
            directory: n,
            file: 0x5003_04E0,
        }
    }

    /// Stock's 10 %.
    #[test]
    fn a_card_below_10_percent_free_needs_room() {
        // Given
        let size = 1_000;

        // When
        let needs = [needs_room(99, size), needs_room(100, size)];

        // Then
        assert_eq!(needs, [true, false]);
    }

    /// Stock's 30 %.
    #[test]
    fn room_is_made_until_30_percent_is_free() {
        // Given
        let size = 1_000;

        // When
        let enough = [has_room(299, size), has_room(300, size)];

        // Then
        assert_eq!(enough, [false, true]);
    }

    #[test]
    fn the_download_that_came_in_first_goes_first() {
        // Given
        let mut survey = Survey::new(path(9));

        // When
        survey.note(path(1), Some(5));
        survey.note(path(2), Some(3));
        survey.note(path(3), Some(8));

        // Then
        assert_eq!(survey.oldest(), Some(path(2)));
    }

    /// Written before the box kept the order.
    #[test]
    fn a_download_without_an_order_counts_as_the_oldest() {
        // Given
        let mut survey = Survey::new(path(9));

        // When
        survey.note(path(1), Some(1));
        survey.note(path(2), None);

        // Then
        assert_eq!(survey.oldest(), Some(path(2)));
    }

    #[test]
    fn the_story_being_downloaded_is_never_picked() {
        // Given
        let mut survey = Survey::new(path(1));

        // When
        survey.note(path(1), Some(0));

        // Then
        assert_eq!(survey.oldest(), None);
    }

    #[test]
    fn a_card_with_no_downloads_has_none_to_remove() {
        // Given
        let survey = Survey::new(path(1));

        // When
        let oldest = survey.oldest();

        // Then
        assert_eq!(oldest, None);
    }
}
