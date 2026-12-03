//! Whether every task is still running, as stock firmware checks.
//!
//! Each watched task reports in from its loop. One that stays silent for too
//! long has stopped, and the box is better reset than left half working.

/// The tasks that report in. Only tasks that loop on a timer are watched: a
/// task that waits for a press may wait for ever.
///
/// The network task is not watched. Each of its waits ends by its own
/// timeout (connecting, an address, a socket left idle), and a socket idle
/// for minutes is a slow server, not a stall. Stock gives its download task
/// 40 s while a story plays; resetting a box mid-story for a slow server
/// would be worse than waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Console,
    Media,
    Nfc,
    Bus,
    Battery,
}

impl Task {
    pub const ALL: [Task; 5] = [
        Task::Console,
        Task::Media,
        Task::Nfc,
        Task::Bus,
        Task::Battery,
    ];

    /// The task numbered `index`, as [`Task::ALL`] orders them.
    pub fn from_index(index: usize) -> Option<Task> {
        Self::ALL.get(index).copied()
    }

    pub const fn name(self) -> &'static str {
        match self {
            Task::Console => "console",
            Task::Media => "media",
            Task::Nfc => "nfc",
            Task::Bus => "bus",
            Task::Battery => "battery",
        }
    }
}

/// How long a task may go without reporting in: stock's 20
/// s.
pub const LIMIT_MS: u64 = 20_000;

/// When each task last reported in.
///
/// In 32 bits, which wrap after 49 days: the elapsed time is taken with
/// wrapping arithmetic, which is right for any silence shorter than that.
#[derive(Debug, Default)]
pub struct Supervisor {
    last: [Option<u32>; Task::ALL.len()],
}

impl Supervisor {
    pub const fn new() -> Self {
        Self {
            last: [None; Task::ALL.len()],
        }
    }

    /// `task` is still running at `now_ms`.
    pub fn beat(&mut self, task: Task, now_ms: u64) {
        self.last[task as usize] = Some(now_ms as u32);
    }

    /// The first task, in [`Task::ALL`]'s order, that has been silent for
    /// longer than it may be at `now_ms`. A task that has never reported in
    /// is not watched: it may not have started.
    pub fn stalled(&self, now_ms: u64) -> Option<Task> {
        let now = now_ms as u32;
        Task::ALL.into_iter().find(|&task| {
            self.last[task as usize]
                .is_some_and(|last| u64::from(now.wrapping_sub(last)) > LIMIT_MS)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_that_keeps_reporting_in_is_running() {
        // Given
        let mut s = Supervisor::new();
        s.beat(Task::Media, 0);
        s.beat(Task::Media, 15_000);

        // When
        let stalled = s.stalled(30_000);

        // Then
        assert_eq!(stalled, None);
    }

    /// Stock's 20 s.
    #[test]
    fn a_task_silent_for_more_than_20_s_has_stopped() {
        // Given
        let mut s = Supervisor::new();
        s.beat(Task::Nfc, 1_000);

        // When
        let at_limit = s.stalled(21_000);
        let past_it = s.stalled(21_001);

        // Then
        assert_eq!((at_limit, past_it), (None, Some(Task::Nfc)));
    }

    /// The clock is kept in 32 bits.
    #[test]
    fn a_task_is_watched_across_the_clocks_wrap() {
        // Given: a beat just before 2^32 ms
        let mut s = Supervisor::new();
        s.beat(Task::Bus, u64::from(u32::MAX) - 5_000);

        // When: 15 s and 25 s later, past the wrap
        let stalled = [
            s.stalled(u64::from(u32::MAX) + 10_000),
            s.stalled(u64::from(u32::MAX) + 20_000),
        ];

        // Then
        assert_eq!(stalled, [None, Some(Task::Bus)]);
    }

    #[test]
    fn a_task_that_never_reported_in_is_not_watched() {
        // Given
        let s = Supervisor::new();

        // When
        let stalled = s.stalled(3_600_000);

        // Then
        assert_eq!(stalled, None);
    }

    #[test]
    fn each_task_has_its_own_number_and_name() {
        // Given
        let tasks = Task::ALL;

        // When
        let numbered = tasks.map(|t| (Task::from_index(t as usize), t.name()));

        // Then
        assert_eq!(
            numbered,
            [
                (Some(Task::Console), "console"),
                (Some(Task::Media), "media"),
                (Some(Task::Nfc), "nfc"),
                (Some(Task::Bus), "bus"),
                (Some(Task::Battery), "battery"),
            ]
        );
    }
}
