//! What the box knew when it last crashed, kept through the reset that
//! follows and reported at the next boot, as stock firmware reports its own.
//!
//! The record lives in memory that survives a reset but not a power-on, so it
//! is a fixed run of words that starts with a marker. Whatever that memory
//! held after a power-on is not a record unless it starts with the marker.

use core::fmt::{self, Write};

use crate::supervisor::Task;

/// Stock firmware's marker for a saved record.
pub const MARKER: u32 = 0xA5A5_A5A5;

/// Return addresses kept from the backtrace.
pub const BACKTRACE: usize = 8;

/// Bytes kept from the end of the panicking source file's path.
pub const FILE_BYTES: usize = 80;

/// Words a record takes: the marker, the cause, its detail, the number of
/// return addresses, the addresses, and the file.
pub const WORDS: usize = 4 + BACKTRACE + FILE_BYTES / 4;

/// The word that, in memory kept through a reset and deep sleep, says a
/// release image panicked, so the next boot rests instead of starting. An
/// exact word, for the reason [`crate::power::PACK_EMPTY_LATCHED`] is one.
pub const FAULT_LATCHED: u32 = 0x4641_554C;

/// How a box shows that it stopped on a fault, before it sleeps, as stock
/// firmware does: red `0x900000` for 500 ms and off for 500 ms, twenty times,
/// then sleep until woken.
pub struct FaultBlink;

impl FaultBlink {
    /// Times the light goes on.
    pub const TIMES: u32 = 20;
    /// How long it stays on, and then off, in milliseconds.
    pub const HALF_PERIOD_MS: u32 = 500;
    /// The red channel's level, out of 255.
    pub const LEVEL: u8 = 0x90;
}

/// Why the box crashed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A panic, at this line of [`CrashRecord::file`].
    Panic { line: u32 },
    /// A task stopped reporting in; see [`crate::supervisor`].
    Stall { task: Task },
    /// The hardware watchdog reset the box: nothing ran to feed it, so
    /// nothing could keep a record either. Made at the boot that follows.
    Watchdog,
}

/// A crash, as it is kept until the next boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashRecord {
    pub cause: Cause,
    file: [u8; FILE_BYTES],
    file_len: u8,
    backtrace: [u32; BACKTRACE],
    frames: u8,
}

impl CrashRecord {
    /// A panic at `file`:`line`. Only the end of a long path is kept: the
    /// file's name is what tells it apart.
    pub fn panic(file: &str, line: u32, backtrace: &[u32]) -> Self {
        let mut start = file.len().saturating_sub(FILE_BYTES);
        while !file.is_char_boundary(start) {
            start += 1;
        }
        let tail = &file.as_bytes()[start..];
        let mut kept = [0; FILE_BYTES];
        kept[..tail.len()].copy_from_slice(tail);
        Self::new(Cause::Panic { line }, kept, tail.len(), backtrace)
    }

    /// A task that stopped reporting in.
    pub fn stall(task: Task) -> Self {
        Self::new(Cause::Stall { task }, [0; FILE_BYTES], 0, &[])
    }

    /// A reset by the hardware watchdog.
    pub fn watchdog() -> Self {
        Self::new(Cause::Watchdog, [0; FILE_BYTES], 0, &[])
    }

    fn new(cause: Cause, file: [u8; FILE_BYTES], file_len: usize, backtrace: &[u32]) -> Self {
        let frames = backtrace.len().min(BACKTRACE);
        let mut kept = [0; BACKTRACE];
        kept[..frames].copy_from_slice(&backtrace[..frames]);
        Self {
            cause,
            file,
            file_len: file_len as u8,
            backtrace: kept,
            frames: frames as u8,
        }
    }

    /// The end of the panicking file's path, empty for a stall, and for
    /// words that do not hold text.
    pub fn file(&self) -> &str {
        core::str::from_utf8(&self.file[..usize::from(self.file_len)]).unwrap_or("")
    }

    /// The return addresses at the panic, innermost first.
    pub fn backtrace(&self) -> &[u32] {
        &self.backtrace[..usize::from(self.frames)]
    }

    /// The record as the words that keep it.
    pub fn to_words(&self) -> [u32; WORDS] {
        let (kind, detail) = match self.cause {
            Cause::Panic { line } => (1, line),
            Cause::Stall { task } => (2, task as u32),
            Cause::Watchdog => (3, 0),
        };
        let mut words = [0; WORDS];
        words[0] = MARKER;
        words[1] = kind;
        words[2] = detail;
        words[3] = u32::from(self.frames) | u32::from(self.file_len) << 8;
        words[4..4 + BACKTRACE].copy_from_slice(&self.backtrace);
        for (word, bytes) in words[4 + BACKTRACE..]
            .iter_mut()
            .zip(self.file.chunks_exact(4))
        {
            *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        words
    }

    /// The record the words keep, or `None` if they keep none.
    pub fn from_words(words: &[u32; WORDS]) -> Option<Self> {
        if words[0] != MARKER {
            return None;
        }
        let cause = match words[1] {
            1 => Cause::Panic { line: words[2] },
            2 => Cause::Stall {
                task: Task::from_index(words[2] as usize)?,
            },
            3 => Cause::Watchdog,
            _ => return None,
        };
        let frames = (words[3] & 0xFF) as usize;
        let file_len = (words[3] >> 8 & 0xFF) as usize;
        if frames > BACKTRACE || file_len > FILE_BYTES {
            return None;
        }
        let mut file = [0; FILE_BYTES];
        for (bytes, word) in file.chunks_exact_mut(4).zip(&words[4 + BACKTRACE..]) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        Some(Self::new(cause, file, file_len, &words[4..4 + frames]))
    }

    /// The record as lines of text, for the card and the console.
    pub fn write_text(&self, out: &mut impl Write) -> fmt::Result {
        match self.cause {
            Cause::Panic { line } => writeln!(out, "panic at {}:{line}", self.file())?,
            Cause::Stall { task } => writeln!(out, "stall: the {} task stopped", task.name())?,
            Cause::Watchdog => writeln!(out, "watchdog: nothing ran for too long")?,
        }
        if !self.backtrace().is_empty() {
            write!(out, "backtrace")?;
            for pc in self.backtrace() {
                write!(out, " {pc:#010x}")?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::String;

    use super::*;

    fn text(record: &CrashRecord) -> String {
        let mut out = String::new();
        record.write_text(&mut out).unwrap();
        out
    }

    /// Given a release image that stopped on a fault, when it rests, then it
    /// blinks as stock does: red `0x900000`, 500 ms on and 500 ms off, twenty
    /// times, twenty seconds in all.
    #[test]
    fn a_fault_blinks_red_as_stock_does_for_twenty_seconds() {
        assert_eq!(FaultBlink::TIMES, 20);
        assert_eq!(FaultBlink::HALF_PERIOD_MS, 500);
        assert_eq!(FaultBlink::LEVEL, 0x90);
        assert_eq!(FaultBlink::TIMES * 2 * FaultBlink::HALF_PERIOD_MS, 20_000);
    }

    /// Given the fault latch's word, then it is neither the crash record's
    /// marker nor the battery latch, so no other kept word is read as it.
    #[test]
    fn the_fault_latch_is_a_word_of_its_own() {
        assert_eq!(FAULT_LATCHED, 0x4641_554C);
        assert_ne!(FAULT_LATCHED, MARKER);
        assert_ne!(FAULT_LATCHED, crate::power::PACK_EMPTY_LATCHED);
    }

    #[test]
    fn a_panic_survives_the_trip_through_its_words() {
        // Given
        let record = CrashRecord::panic("firmware/src/audio.rs", 123, &[0x4200_1234, 0x4200_5678]);

        // When
        let back = CrashRecord::from_words(&record.to_words());

        // Then
        assert_eq!(back, Some(record));
    }

    #[test]
    fn a_stall_survives_the_trip_through_its_words() {
        // Given
        let record = CrashRecord::stall(Task::Media);

        // When
        let back = CrashRecord::from_words(&record.to_words());

        // Then
        assert_eq!(back, Some(record));
    }

    /// Stock's marker, first.
    #[test]
    fn a_record_starts_with_stocks_marker() {
        // Given
        let record = CrashRecord::stall(Task::Bus);

        // When
        let words = record.to_words();

        // Then
        assert_eq!(words[0], 0xA5A5_A5A5);
    }

    /// What the memory held after a power-on.
    #[test]
    fn words_without_the_marker_are_no_record() {
        // Given
        let mut words = CrashRecord::stall(Task::Bus).to_words();
        words[0] = 0x1234_5678;

        // When
        let record = CrashRecord::from_words(&words);

        // Then
        assert_eq!(record, None);
    }

    #[test]
    fn words_with_impossible_counts_are_no_record() {
        // Given
        let mut words = CrashRecord::stall(Task::Bus).to_words();
        words[3] = 0xFFFF;

        // When
        let record = CrashRecord::from_words(&words);

        // Then
        assert_eq!(record, None);
    }

    #[test]
    fn only_the_end_of_a_long_path_is_kept() {
        // Given
        let path = std::format!("{}/firmware/src/audio.rs", "x".repeat(200));

        // When
        let record = CrashRecord::panic(&path, 1, &[]);

        // Then
        assert_eq!(record.file().len(), FILE_BYTES);
        assert!(record.file().ends_with("firmware/src/audio.rs"));
    }

    /// A cut through a character keeps what follows it.
    #[test]
    fn a_path_cut_through_a_character_keeps_the_rest() {
        // Given: "é" is two bytes, and the cut falls between them
        let path = std::format!("é{}", "a".repeat(FILE_BYTES - 1));

        // When
        let record = CrashRecord::panic(&path, 1, &[]);

        // Then
        assert_eq!(record.file(), "a".repeat(FILE_BYTES - 1));
    }

    #[test]
    fn only_the_innermost_return_addresses_are_kept() {
        // Given
        let backtrace: [u32; 12] = core::array::from_fn(|i| 0x4200_0000 + i as u32);

        // When
        let record = CrashRecord::panic("a.rs", 1, &backtrace);

        // Then
        assert_eq!(record.backtrace(), &backtrace[..BACKTRACE]);
    }

    #[test]
    fn a_panic_is_written_with_its_place_and_backtrace() {
        // Given
        let record = CrashRecord::panic("src/audio.rs", 42, &[0x4200_1234, 0x4037_0000]);

        // When
        let written = text(&record);

        // Then
        assert_eq!(
            written,
            "panic at src/audio.rs:42\nbacktrace 0x42001234 0x40370000\n"
        );
    }

    #[test]
    fn a_watchdog_reset_survives_the_trip_through_its_words() {
        // Given
        let record = CrashRecord::watchdog();

        // When
        let back = CrashRecord::from_words(&record.to_words());

        // Then
        assert_eq!(back, Some(record));
    }

    #[test]
    fn a_watchdog_reset_is_written_as_one() {
        // Given
        let record = CrashRecord::watchdog();

        // When
        let written = text(&record);

        // Then
        assert_eq!(written, "watchdog: nothing ran for too long\n");
    }

    #[test]
    fn a_stall_is_written_with_its_task() {
        // Given
        let record = CrashRecord::stall(Task::Nfc);

        // When
        let written = text(&record);

        // Then
        assert_eq!(written, "stall: the nfc task stopped\n");
    }
}
