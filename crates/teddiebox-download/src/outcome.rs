//! How a download ended, kept until the task that asked for it reads it.
//!
//! The download runs in the network task and finishes in the media task,
//! where the reducer decides what to do about it. Neither can call the other,
//! so the result waits here, labelled with the figure it belongs to.

/// Why a figure's story could not be produced, as finely as stock firmware
/// tells it, so the box can say which of its spoken messages fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// No network to join: none is set, or the one set is not there.
    NoNetwork,
    /// The access point turned the box away: the passphrase on the card is
    /// not the one it wants.
    ///
    /// Use this only when sure. Anything uncertain belongs in
    /// [`Unavailable::JoinFailed`]: telling somebody their passphrase is
    /// wrong when the router was just off makes them retype a correct one.
    Refused,
    /// Joining the network failed for another reason.
    JoinFailed,
    /// The box joined, but the network gave it no address.
    NoAddress,
    /// The box had an address, but could not reach the server: its name did
    /// not resolve, or the connection was not made.
    ServerUnreachable,
    /// The server was reached, but the secure connection to it failed.
    SecureConnection,
    /// The server answered with a fault of its own.
    ServerError,
    /// The server was reached and has nothing for this figure.
    NoContent,
    /// The download stopped before the story was whole, or the card would
    /// not take it.
    Interrupted,
    /// Offline mode is on, so the box does not use the network.
    Offline,
}

/// How a download ended, only as detailed as the reducer needs.
///
/// The console prints the exact error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The bytes are on the card.
    Completed,
    /// There is no story, and why.
    Failed(Unavailable),
}

/// The last download's outcome, and the figure it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Outcomes {
    pending: Option<(Outcome, u64)>,
}

impl Outcomes {
    pub const fn new() -> Self {
        Self { pending: None }
    }

    /// Records how the download for `ruid` ended, replacing anything not yet
    /// read.
    pub fn report(&mut self, outcome: Outcome, ruid: u64) {
        self.pending = Some((outcome, ruid));
    }

    /// Records how the download for `ruid` ended, unless an unread report
    /// about the same figure is already waiting.
    ///
    /// The network task knows *why* a fetch failed; the media task only knows
    /// the file stopped short. Deferring keeps the precise reason, which the
    /// box announces differently. A report about another figure is from an
    /// earlier fetch, so it gives way like any other. Returns whether it
    /// recorded anything.
    pub fn report_if_silent(&mut self, outcome: Outcome, ruid: u64) -> bool {
        if matches!(self.pending, Some((_, waiting)) if waiting == ruid) {
            return false;
        }
        self.report(outcome, ruid);
        true
    }

    /// Takes the waiting outcome and its figure, if there is one.
    pub fn take(&mut self) -> Option<(Outcome, u64)> {
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIGURE: u64 = 0xE0_04_03_50_1A_2B_3C_4D;

    #[test]
    fn a_report_carries_the_figure_it_is_about() {
        // Given
        let mut outcomes = Outcomes::new();

        // When
        outcomes.report(Outcome::Completed, FIGURE);

        // Then
        assert_eq!(outcomes.take(), Some((Outcome::Completed, FIGURE)));
    }

    #[test]
    fn a_report_replaces_an_unread_one() {
        // Given
        let mut outcomes = Outcomes::new();
        outcomes.report(Outcome::Failed(Unavailable::Interrupted), FIGURE);

        // When
        outcomes.report(Outcome::Failed(Unavailable::Refused), FIGURE);

        // Then
        assert_eq!(
            outcomes.take(),
            Some((Outcome::Failed(Unavailable::Refused), FIGURE))
        );
    }

    #[test]
    fn a_report_if_silent_leaves_an_unread_report_alone() {
        // Given
        let mut outcomes = Outcomes::new();
        outcomes.report(Outcome::Failed(Unavailable::NoContent), FIGURE);

        // When
        let recorded = outcomes.report_if_silent(Outcome::Failed(Unavailable::Interrupted), FIGURE);

        // Then
        assert!(!recorded);
        assert_eq!(
            outcomes.take(),
            Some((Outcome::Failed(Unavailable::NoContent), FIGURE))
        );
    }

    #[test]
    fn a_report_if_silent_records_when_nothing_is_waiting() {
        // Given
        let mut outcomes = Outcomes::new();

        // When
        let recorded = outcomes.report_if_silent(Outcome::Failed(Unavailable::Interrupted), FIGURE);

        // Then
        assert!(recorded);
        assert_eq!(
            outcomes.take(),
            Some((Outcome::Failed(Unavailable::Interrupted), FIGURE))
        );
    }

    #[test]
    fn taking_the_outcome_empties_the_slot() {
        // Given
        let mut outcomes = Outcomes::new();
        outcomes.report(Outcome::Completed, FIGURE);
        outcomes.take();

        // When
        let second = outcomes.take();

        // Then
        assert_eq!(second, None);
    }

    #[test]
    fn a_report_if_silent_replaces_an_unread_report_about_another_figure() {
        // Given
        const OTHER: u64 = 0xE0_04_03_50_99_88_77_66;
        let mut outcomes = Outcomes::new();
        outcomes.report(Outcome::Failed(Unavailable::NoContent), OTHER);

        // When
        let recorded = outcomes.report_if_silent(Outcome::Failed(Unavailable::Interrupted), FIGURE);

        // Then
        assert!(recorded);
        assert_eq!(
            outcomes.take(),
            Some((Outcome::Failed(Unavailable::Interrupted), FIGURE))
        );
    }
}
