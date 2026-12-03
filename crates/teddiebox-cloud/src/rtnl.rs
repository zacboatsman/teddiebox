//! The box's telemetry, as stock sends it to `rtnl` and teddyCloud reads it
//! (`proto/toniebox.pb.rtnl.proto`; `handleRtnl` and `rtnlEvent` in
//! `handler_rtnl.c`): no HTTP, just frames on a TLS connection, each a 4-byte
//! big-endian length and a `TonieRtnlRPC`.

use crate::CloudError;

/// Bytes stock batches before it sends (`rtnl.frames`).
pub const BATCH: usize = 1382;

/// Bytes the longest frame takes.
pub const MAX_FRAME: usize = 64;

/// Stock's events, `Log3` types (`rtnl_event`).
pub mod event {
    pub const EAR_BIG: u32 = 1;
    pub const EAR_SMALL: u32 = 2;
    pub const SLAP_FORWARD: u32 = 3;
    pub const SLAP_BACK: u32 = 4;
    pub const TILT_FORWARD: u32 = 5;
    pub const TILT_BACK: u32 = 6;
    pub const CHARGER_ON: u32 = 7;
    pub const CHARGER_OFF: u32 = 8;
    pub const HEADPHONES_IN: u32 = 9;
    pub const HEADPHONES_OUT: u32 = 10;
    pub const FIGURE_PLACED: u32 = 0xB;
    pub const AUDIO_STARTED: u32 = 0xC;
    pub const FIGURE_LIFTED: u32 = 0xD;
}

/// What one frame says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// The first frame of a connection, `TonieRtnlRPC` field 1 (`rtnl.session`).
    /// Stock fills it with its build and a value from NVS, none of which
    /// teddyCloud reads, so it goes empty. It also ends teddyCloud's wait for
    /// a first line: its server reads up to a newline, `0x0A`, the field's
    /// key, before it takes the stream for telemetry rather than HTTP.
    SessionStart,
    /// One of the [`event`]s.
    Event(u32),
    /// A figure was placed and read, by teddyCloud's UID (see
    /// [`crate::freshness::checked_uid`]).
    TagPlaced(u64),
    /// That figure was lifted.
    TagLifted(u64),
    /// The audio id of what now plays.
    AudioId(u32),
    /// The volume changed: the output (0 speaker, 1 headphones), the gain in
    /// dB and the step.
    Volume { output: u32, db: i32, step: i32 },
    /// The last run's crash: why it ended, and the line or task it names
    /// (`teddiebox_core::crash`). Stock reports its own crash at the next boot
    /// as a run of entries in its panic report's module, and so does this, with
    /// the record's own contents: teddyCloud names none of them and passes each
    /// on as a raw `log2`.
    CrashCause { cause: u32, detail: u32 },
    /// Four of the crash's return addresses, the first four (`part` 0) or the
    /// next (`part` 1).
    CrashTrace { part: u8, addresses: [u32; 4] },
    /// The end of the source file's path the crash names, up to 16 bytes.
    CrashFile { tail: [u8; 16], len: u8 },
}

/// Stock's log entries teddyCloud reads, as (module, message id)
/// (`rtnl.events`; teddyCloud's `RTNL2_*` names).
const TAG_VALID: (u32, u32) = (15, 0x3EC1);
const TAG_REMOVED: (u32, u32) = (15, 0x3EC3);
const AUDIO_ID: (u32, u32) = (20, 0x3EE0);
const VOLUME_CHANGE: (u32, u32) = (27, 0x3CA4);

/// Stock's panic report, module 28: its first entry, and those carrying its
/// saved words and task names.
const CRASH_CAUSE: (u32, u32) = (28, 0x4932);
const CRASH_TRACE: [(u32, u32); 2] = [(28, 0x4928), (28, 0x4929)];
const CRASH_FILE: (u32, u32) = (28, 0x4927);

/// Stock's info level, in a log entry's flags.
const INFO: u32 = 0x20;

/// Writes `entry` as a frame into `out`, stamped with the box's uptime and
/// its sequence number, and returns the frame's length.
pub fn frame(
    entry: Entry,
    uptime_ms: u64,
    sequence: u32,
    out: &mut [u8],
) -> Result<usize, CloudError> {
    let mut body = Writer::new(out.get_mut(4..).ok_or(CloudError::RequestTooLong)?);
    match entry {
        Entry::SessionStart => {
            body.key(1, 2)?;
            body.varint(0)?;
        }
        Entry::Event(code) => {
            // `log3` (3): `datetime` (1, fixed32), which the box without a
            // clock fills with its uptime in seconds, and the type (2).
            let mut log3 = [0u8; 16];
            let mut inner = Writer::new(&mut log3);
            inner.key(1, 5)?;
            inner.bytes(&((uptime_ms / 1000) as u32).to_le_bytes())?;
            inner.key(2, 0)?;
            inner.varint(u64::from(code))?;
            let n = inner.used;
            body.key(3, 2)?;
            body.varint(n as u64)?;
            body.bytes(&log3[..n])?;
        }
        Entry::TagPlaced(uid) => log2(
            &mut body,
            TAG_VALID,
            &uid.to_be_bytes(),
            uptime_ms,
            sequence,
        )?,
        Entry::TagLifted(uid) => log2(
            &mut body,
            TAG_REMOVED,
            &uid.to_be_bytes(),
            uptime_ms,
            sequence,
        )?,
        Entry::AudioId(id) => log2(&mut body, AUDIO_ID, &id.to_le_bytes(), uptime_ms, sequence)?,
        Entry::Volume { output, db, step } => {
            let mut payload = [0u8; 12];
            payload[..4].copy_from_slice(&output.to_le_bytes());
            payload[4..8].copy_from_slice(&db.to_le_bytes());
            payload[8..].copy_from_slice(&step.to_le_bytes());
            log2(&mut body, VOLUME_CHANGE, &payload, uptime_ms, sequence)?
        }
        Entry::CrashCause { cause, detail } => {
            let mut payload = [0u8; 8];
            payload[..4].copy_from_slice(&cause.to_le_bytes());
            payload[4..].copy_from_slice(&detail.to_le_bytes());
            log2(&mut body, CRASH_CAUSE, &payload, uptime_ms, sequence)?
        }
        Entry::CrashTrace { part, addresses } => {
            let id = *CRASH_TRACE
                .get(usize::from(part))
                .ok_or(CloudError::RequestTooLong)?;
            let mut payload = [0u8; 16];
            for (slot, address) in payload.chunks_exact_mut(4).zip(addresses) {
                slot.copy_from_slice(&address.to_le_bytes());
            }
            log2(&mut body, id, &payload, uptime_ms, sequence)?
        }
        Entry::CrashFile { tail, len } => {
            let len = usize::from(len).min(tail.len());
            log2(&mut body, CRASH_FILE, &tail[..len], uptime_ms, sequence)?
        }
    }
    let n = body.used;
    out[..4].copy_from_slice(&(n as u32).to_be_bytes());
    Ok(4 + n)
}

/// A `log2` (2): uptime (1, fixed64), sequence (2), flags (3), module (4),
/// message id (5) and payload (6).
fn log2(
    body: &mut Writer<'_>,
    (module, id): (u32, u32),
    payload: &[u8],
    uptime_ms: u64,
    sequence: u32,
) -> Result<(), CloudError> {
    let mut log2 = [0u8; 48];
    let mut inner = Writer::new(&mut log2);
    inner.key(1, 1)?;
    inner.bytes(&uptime_ms.to_le_bytes())?;
    inner.key(2, 0)?;
    inner.varint(u64::from(sequence))?;
    inner.key(3, 0)?;
    inner.varint(u64::from(module << 24 | INFO << 16))?;
    inner.key(4, 0)?;
    inner.varint(u64::from(module))?;
    inner.key(5, 0)?;
    inner.varint(u64::from(id))?;
    inner.key(6, 2)?;
    inner.varint(payload.len() as u64)?;
    inner.bytes(payload)?;
    let n = inner.used;
    body.key(2, 2)?;
    body.varint(n as u64)?;
    body.bytes(&log2[..n])
}

struct Writer<'a> {
    out: &'a mut [u8],
    used: usize,
}

impl<'a> Writer<'a> {
    fn new(out: &'a mut [u8]) -> Self {
        Self { out, used: 0 }
    }

    fn bytes(&mut self, bytes: &[u8]) -> Result<(), CloudError> {
        let room = self
            .out
            .get_mut(self.used..self.used + bytes.len())
            .ok_or(CloudError::RequestTooLong)?;
        room.copy_from_slice(bytes);
        self.used += bytes.len();
        Ok(())
    }

    fn varint(&mut self, mut value: u64) -> Result<(), CloudError> {
        loop {
            let byte = (value & 0x7F) as u8;
            value >>= 7;
            if value == 0 {
                return self.bytes(&[byte]);
            }
            self.bytes(&[byte | 0x80])?;
        }
    }

    fn key(&mut self, field: u32, wire: u32) -> Result<(), CloudError> {
        self.varint(u64::from(field << 3 | wire))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(entry: Entry) -> heapless::Vec<u8, MAX_FRAME> {
        let mut out = [0u8; MAX_FRAME];
        let n = frame(entry, 61_000, 7, &mut out).unwrap();
        heapless::Vec::from_slice(&out[..n]).unwrap()
    }

    /// teddyCloud's `handleRtnl` refuses a length whose top two bytes are
    /// not zero, and `rtnlEvent` reads `log3.field2` as the type.
    #[test]
    fn an_event_is_a_log3_with_its_type() {
        // Given
        let entry = Entry::Event(event::SLAP_FORWARD);

        // When
        let bytes = framed(entry);

        // Then
        assert_eq!(
            bytes.as_slice(),
            &[0, 0, 0, 9, 0x1A, 7, 0x0D, 61, 0, 0, 0, 0x10, 3]
        );
    }

    #[test]
    fn a_session_starts_with_an_empty_field_one() {
        // Given
        let entry = Entry::SessionStart;

        // When
        let bytes = framed(entry);

        // Then
        assert_eq!(bytes.as_slice(), &[0, 0, 0, 2, 0x0A, 0]);
    }

    /// `rtnlEvent` reads the UID big-endian from the payload's start.
    #[test]
    fn a_placed_figure_is_stock_s_tag_valid_log_with_its_uid() {
        // Given
        let entry = Entry::TagPlaced(0xE004_0350_4F3E_2D1C);

        // When
        let bytes = framed(entry);

        // Then
        let log2 = &bytes[6..];
        assert_eq!(&log2[..9], &[0x09, 0x48, 0xEE, 0, 0, 0, 0, 0, 0]); // uptime
        assert!(
            log2.windows(3).any(|w| w == [0x20, 15, 0x28]),
            "{log2:02X?}"
        ); // module
        assert!(log2.ends_with(&[0x32, 8, 0xE0, 0x04, 0x03, 0x50, 0x4F, 0x3E, 0x2D, 0x1C]));
    }

    /// `rtnlEvent` reads dB and level as little-endian words 2 and 3.
    #[test]
    fn a_volume_change_carries_output_gain_and_step() {
        // Given
        let entry = Entry::Volume {
            output: 0,
            db: -37,
            step: 8,
        };

        // When
        let bytes = framed(entry);

        // Then
        assert!(bytes.ends_with(&[0x32, 12, 0, 0, 0, 0, 0xDB, 0xFF, 0xFF, 0xFF, 8, 0, 0, 0]));
    }

    /// A crash's cause and detail, little-endian, in stock's panic report's
    /// first entry: module 28, message 0x4932.
    #[test]
    fn a_crash_cause_is_stock_s_panic_report_entry_with_cause_and_detail() {
        // Given
        let entry = Entry::CrashCause {
            cause: 1,
            detail: 412,
        };

        // When
        let bytes = framed(entry);

        // Then
        let log2 = &bytes[6..];
        assert!(log2.windows(2).any(|w| w == [0x20, 28]), "{log2:02X?}"); // module
        assert!(
            log2.windows(4).any(|w| w == [0x28, 0xB2, 0x92, 0x01]),
            "{log2:02X?}"
        ); // 0x4932
        assert!(log2.ends_with(&[0x32, 8, 1, 0, 0, 0, 0x9C, 0x01, 0, 0]));
    }

    /// Return addresses, four to an entry, the second four in the next
    /// message id.
    #[test]
    fn a_crash_trace_carries_four_addresses_and_its_part_picks_the_message() {
        // Given
        let addresses = [0x4200_1234, 0x4037_8000, 0, 0xFFFF_FFFF];

        // When
        let first = framed(Entry::CrashTrace { part: 0, addresses });
        let second = framed(Entry::CrashTrace { part: 1, addresses });

        // Then
        assert!(first.windows(4).any(|w| w == [0x28, 0xA8, 0x92, 0x01])); // 0x4928
        assert!(second.windows(4).any(|w| w == [0x28, 0xA9, 0x92, 0x01])); // 0x4929
        assert!(first.ends_with(&[
            0x32, 16, 0x34, 0x12, 0x00, 0x42, 0x00, 0x80, 0x37, 0x40, 0, 0, 0, 0, 0xFF, 0xFF, 0xFF,
            0xFF
        ]));
        assert!(frame(
            Entry::CrashTrace { part: 2, addresses },
            0,
            0,
            &mut [0u8; MAX_FRAME]
        )
        .is_err());
    }

    /// The file's tail, as many bytes as it has, in message 0x4927.
    #[test]
    fn a_crash_file_carries_its_tail_as_text() {
        // Given
        let mut tail = [0u8; 16];
        tail[..10].copy_from_slice(b"src/net.rs");

        // When
        let bytes = framed(Entry::CrashFile { tail, len: 10 });

        // Then
        assert!(bytes.windows(4).any(|w| w == [0x28, 0xA7, 0x92, 0x01])); // 0x4927
        assert!(bytes.ends_with(b"\x32\x0Asrc/net.rs"));
    }

    #[test]
    fn the_longest_frame_fits_its_room() {
        // Given
        let mut out = [0u8; MAX_FRAME];

        // When
        let n = frame(
            Entry::Volume {
                output: u32::MAX,
                db: i32::MIN,
                step: i32::MIN,
            },
            u64::MAX,
            u32::MAX,
            &mut out,
        );

        // Then
        assert!(n.is_ok());
        for entry in [
            Entry::CrashTrace {
                part: 1,
                addresses: [u32::MAX; 4],
            },
            Entry::CrashFile {
                tail: [0xFF; 16],
                len: 16,
            },
            Entry::CrashCause {
                cause: u32::MAX,
                detail: u32::MAX,
            },
        ] {
            assert!(frame(entry, u64::MAX, u32::MAX, &mut out).is_ok());
        }
    }
}
