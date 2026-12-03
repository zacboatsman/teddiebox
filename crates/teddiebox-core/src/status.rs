//! What the box says about itself on the setup page, where a release image,
//! with no console, has nowhere else to say it.
//!
//! Most of it comes from the last normal run: setup mode starts none of the
//! parts it would check, and its own stack use is not the one that matters.
//! That run keeps a [`LastRun`] in memory that survives the restart or the
//! deep sleep into setup mode, but not a power-on, so the record starts with
//! a marker, as [`crate::crash`]'s does.

use core::fmt::{self, Write};

/// Starts a kept [`LastRun`].
pub const MARKER: u32 = 0x57A7_0B0C;

/// Words a [`LastRun`] takes: the marker, the two peaks, and the parts.
pub const WORDS: usize = 4;

/// Whether a part answered when the run started it. The numbers are how
/// the record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Part {
    /// The run ended, or has not yet got that far.
    #[default]
    Unchecked = 0,
    Answered = 1,
    Silent = 2,
}

/// Which accelerometer answered, of the two stock firmware supports. The
/// numbers are how the record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accelerometer {
    #[default]
    Unchecked = 0,
    Lis3dh = 1,
    Mma8451 = 2,
    Neither = 3,
}

/// What the last normal run found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LastRun {
    /// The deepest the stack went, in bytes.
    pub stack_peak: u32,
    /// The most the C heap, the Wi-Fi driver's and mbedtls's, held at once,
    /// in bytes.
    pub heap_peak: u32,
    pub accelerometer: Accelerometer,
    pub reader: Part,
    pub codec: Part,
}

impl LastRun {
    /// The record as the words that keep it.
    pub fn to_words(&self) -> [u32; WORDS] {
        let parts =
            self.accelerometer as u32 | (self.reader as u32) << 2 | (self.codec as u32) << 4;
        [MARKER, self.stack_peak, self.heap_peak, parts]
    }

    /// The record the words keep, or `None` if they keep none.
    pub fn from_words(words: &[u32; WORDS]) -> Option<Self> {
        if words[0] != MARKER {
            return None;
        }
        let accelerometer = match words[3] & 0b11 {
            0 => Accelerometer::Unchecked,
            1 => Accelerometer::Lis3dh,
            2 => Accelerometer::Mma8451,
            _ => Accelerometer::Neither,
        };
        Some(Self {
            stack_peak: words[1],
            heap_peak: words[2],
            accelerometer,
            reader: part_from(words[3] >> 2),
            codec: part_from(words[3] >> 4),
        })
    }
}

fn part_from(bits: u32) -> Part {
    match bits & 0b11 {
        1 => Part::Answered,
        2 => Part::Silent,
        _ => Part::Unchecked,
    }
}

/// How much room the card has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    /// No card, or none that mounts.
    Missing,
    /// A card that keeps no count of its free space: FAT16.
    Uncounted,
    /// Free and total bytes.
    Space { free: u64, total: u64 },
}

/// Everything the status section shows.
#[derive(Debug, Clone, Copy)]
pub struct Status<'a> {
    pub version: &'a str,
    /// The pack's voltage, once setup mode has read it.
    pub battery_mv: Option<u32>,
    pub card: Card,
    /// The stack region's size, which the peak is measured against.
    pub stack_size: u32,
    pub last_run: Option<LastRun>,
    /// The card's crash report, if it holds one.
    pub crash: Option<&'a str>,
}

/// Room for the longest [`Status::write_text`], with the card's crash
/// report, which is under 256 bytes.
pub const TEXT: usize = 640;

impl Status<'_> {
    /// The section as lines of text.
    pub fn write_text(&self, out: &mut impl Write) -> fmt::Result {
        writeln!(out, "firmware {}", self.version)?;
        match self.battery_mv {
            Some(mv) => writeln!(out, "battery {mv} mV")?,
            None => writeln!(out, "battery not read yet")?,
        }
        match self.card {
            Card::Missing => writeln!(out, "card missing")?,
            Card::Uncounted => writeln!(out, "card keeps no count of its free space")?,
            Card::Space { free, total } => writeln!(
                out,
                "card {} MB free of {} MB",
                free / 1_000_000,
                total / 1_000_000
            )?,
        }
        match self.last_run {
            Some(run) => {
                writeln!(out, "last run")?;
                writeln!(
                    out,
                    "  stack peak {} of {} bytes",
                    run.stack_peak, self.stack_size
                )?;
                writeln!(out, "  C heap peak {} bytes", run.heap_peak)?;
                match run.accelerometer {
                    Accelerometer::Unchecked => writeln!(out, "  accelerometer not checked")?,
                    Accelerometer::Lis3dh => writeln!(out, "  accelerometer LIS3DH")?,
                    Accelerometer::Mma8451 => writeln!(out, "  accelerometer MMA8451")?,
                    Accelerometer::Neither => writeln!(out, "  no accelerometer replied")?,
                }
                write_part(out, "reader", run.reader)?;
                write_part(out, "codec", run.codec)?;
            }
            None => writeln!(out, "last run not kept: the box was off since")?,
        }
        match self.crash {
            Some(text) => {
                writeln!(out, "last crash")?;
                for line in text.lines() {
                    writeln!(out, "  {line}")?;
                }
            }
            None => writeln!(out, "no crash on the card")?,
        }
        Ok(())
    }
}

fn write_part(out: &mut impl Write, name: &str, part: Part) -> fmt::Result {
    match part {
        Part::Unchecked => writeln!(out, "  {name} not checked"),
        Part::Answered => writeln!(out, "  {name} replied"),
        Part::Silent => writeln!(out, "  {name} did not reply"),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::String;

    use super::*;

    fn text(status: &Status<'_>) -> String {
        let mut out = String::new();
        status.write_text(&mut out).unwrap();
        out
    }

    fn run() -> LastRun {
        LastRun {
            stack_peak: 33_820,
            heap_peak: 61_234,
            accelerometer: Accelerometer::Mma8451,
            reader: Part::Answered,
            codec: Part::Silent,
        }
    }

    #[test]
    fn a_last_run_survives_the_trip_through_its_words() {
        // Given
        let kept = run();

        // When
        let back = LastRun::from_words(&kept.to_words());

        // Then
        assert_eq!(back, Some(kept));
    }

    /// What memory holds after a power-on is not a record.
    #[test]
    fn words_without_the_marker_keep_no_run() {
        // Given
        let blank = [[0; WORDS], [u32::MAX; WORDS]];

        // When
        let kept = blank.map(|words| LastRun::from_words(&words));

        // Then
        assert_eq!(kept, [None, None]);
    }

    #[test]
    fn the_status_says_what_the_last_run_found() {
        // Given
        let crash = "stall: the nfc task stopped\n";
        let status = Status {
            version: "1.4.0",
            battery_mv: Some(3_912),
            card: Card::Space {
                free: 12_345_678_901,
                total: 31_914_983_424,
            },
            stack_size: 37_968,
            last_run: Some(run()),
            crash: Some(crash),
        };

        // When
        let shown = text(&status);

        // Then
        assert_eq!(
            shown,
            "firmware 1.4.0\n\
             battery 3912 mV\n\
             card 12345 MB free of 31914 MB\n\
             last run\n\
             \x20 stack peak 33820 of 37968 bytes\n\
             \x20 C heap peak 61234 bytes\n\
             \x20 accelerometer MMA8451\n\
             \x20 reader replied\n\
             \x20 codec did not reply\n\
             last crash\n\
             \x20 stall: the nfc task stopped\n"
        );
    }

    #[test]
    fn the_status_says_what_it_does_not_know() {
        // Given
        let status = Status {
            version: "1.4.0",
            battery_mv: None,
            card: Card::Uncounted,
            stack_size: 37_968,
            last_run: None,
            crash: None,
        };

        // When
        let shown = text(&status);

        // Then
        assert_eq!(
            shown,
            "firmware 1.4.0\n\
             battery not read yet\n\
             card keeps no count of its free space\n\
             last run not kept: the box was off since\n\
             no crash on the card\n"
        );
    }

    /// The longest text there is fits [`TEXT`].
    #[test]
    fn the_longest_status_fits_its_room() {
        // Given
        let crash = "x".repeat(255);
        let status = Status {
            version: "v1.4.0-123-gabcdef0-dirty",
            battery_mv: Some(u32::MAX),
            card: Card::Space {
                free: u64::MAX,
                total: u64::MAX,
            },
            stack_size: u32::MAX,
            last_run: Some(LastRun {
                stack_peak: u32::MAX,
                heap_peak: u32::MAX,
                accelerometer: Accelerometer::Neither,
                reader: Part::Silent,
                codec: Part::Silent,
            }),
            crash: Some(&crash),
        };

        // When
        let length = text(&status).len();

        // Then
        assert!(length <= TEXT, "{length} bytes");
    }
}
