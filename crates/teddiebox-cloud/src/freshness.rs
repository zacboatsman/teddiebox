//! teddyCloud's freshness check, `POST /v1/freshness-check`: the box lists
//! its stories with their audio ids, and the server marks the ones it has a
//! newer copy of, and answers with the box's settings
//! (`proto/toniebox.pb.freshness-check.fc-*.proto`;
//! `process_freshness_check` in `handler_cloud.c`).

use core::fmt::Write;

use crate::request::SliceWriter;
use crate::CloudError;

/// Stories one request lists: stock's batch.
pub const BATCH: usize = 60;

/// Bytes one story takes in the request: the entry's tag and length, then
/// the UID and the audio id with their tags.
const ENTRY: usize = 2 + 1 + 8 + 1 + 4;

/// Room for a request of [`BATCH`] stories: its head, at most 192 bytes with
/// the longest server name, and its body.
pub const MAX_REQUEST: usize = 192 + BATCH * ENTRY;

/// The UID teddyCloud names a story by, from its content path's reversed
/// UID: the reader's byte order, read as a big-endian number
/// (`getContentPathFromUID`, `handler.c`).
pub fn checked_uid(ruid: u64) -> u64 {
    ruid.swap_bytes()
}

/// The request for `stories`, each a reversed UID and the audio id of the
/// copy on the card. More than [`BATCH`] do not fit.
pub fn build_request(
    server: &str,
    stories: &[(u64, u32)],
    out: &mut [u8],
) -> Result<usize, CloudError> {
    if stories.len() > BATCH {
        return Err(CloudError::RequestTooLong);
    }
    let body = stories.len() * ENTRY;
    let mut head = SliceWriter { out, used: 0 };
    write!(
        head,
        "POST /v1/freshness-check HTTP/1.1\r\nHost: {server}\r\n\
         Content-Type: application/octet-stream\r\nContent-Length: {body}\r\n\
         Connection: close\r\n\r\n"
    )
    .map_err(|_| CloudError::RequestTooLong)?;
    let at = head.used;
    let out = head.out;
    let body_out = out
        .get_mut(at..at + body)
        .ok_or(CloudError::RequestTooLong)?;
    for (entry, &(ruid, audio_id)) in body_out.chunks_exact_mut(ENTRY).zip(stories) {
        // `tonie_infos` (1, length-delimited) holding `uid` (1, fixed64)
        // and `audio_id` (2, fixed32).
        entry[0] = 0x0A;
        entry[1] = (ENTRY - 2) as u8;
        entry[2] = 0x09;
        entry[3..11].copy_from_slice(&checked_uid(ruid).to_le_bytes());
        entry[11] = 0x15;
        entry[12..16].copy_from_slice(&audio_id.to_le_bytes());
    }
    Ok(at + body)
}

/// The box's settings in the answer, as teddyCloud's web interface sets
/// them (`setTonieboxSettings`, `handler.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Settings {
    /// Field 3, `max_vol_spk`: 0 to 3.
    pub speaker_limit: Option<u8>,
    /// Field 7, `max_vol_hdp`: 0 to 3.
    pub headphone_limit: Option<u8>,
    /// Field 4, `slap_en`.
    pub slap_enabled: Option<bool>,
    /// Field 5, `slap_dir`: true for back on the left, forward on the right.
    pub slap_back_left: Option<bool>,
    /// Field 8, `led`: 0 on, 1 off, 2 dimmed.
    pub led: Option<u8>,
}

/// Reads the answer's body: each marked story's reversed UID goes to
/// `marked`, and the settings are returned.
pub fn read_answer(body: &[u8], mut marked: impl FnMut(u64)) -> Result<Settings, CloudError> {
    let mut settings = Settings::default();
    let mut pos = 0;
    while pos < body.len() {
        let key = varint(body, &mut pos)?;
        match (key >> 3, key & 0x07) {
            // `tonie_marked`, unpacked as proto2 writes it.
            (1, 1) => marked(checked_uid(fixed64(body, &mut pos)?)),
            // The same, packed.
            (1, 2) => {
                let len = usize::try_from(varint(body, &mut pos)?)
                    .map_err(|_| CloudError::MalformedResponse)?;
                let end = pos.checked_add(len).filter(|&end| end <= body.len());
                let end = end.ok_or(CloudError::MalformedResponse)?;
                while pos < end {
                    marked(checked_uid(fixed64(body, &mut pos)?));
                }
            }
            (field, 0) => {
                let value = varint(body, &mut pos)?;
                let small = u8::try_from(value).ok();
                match field {
                    3 => settings.speaker_limit = small,
                    4 => settings.slap_enabled = Some(value != 0),
                    5 => settings.slap_back_left = Some(value != 0),
                    7 => settings.headphone_limit = small,
                    8 => settings.led = small,
                    _ => {}
                }
            }
            (_, 1) => pos = skip(body, pos, 8)?,
            (_, 5) => pos = skip(body, pos, 4)?,
            (_, 2) => {
                let len = usize::try_from(varint(body, &mut pos)?)
                    .map_err(|_| CloudError::MalformedResponse)?;
                pos = skip(body, pos, len)?;
            }
            _ => return Err(CloudError::MalformedResponse),
        }
    }
    Ok(settings)
}

fn varint(body: &[u8], pos: &mut usize) -> Result<u64, CloudError> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *body.get(*pos).ok_or(CloudError::MalformedResponse)?;
        *pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(CloudError::MalformedResponse)
}

fn fixed64(body: &[u8], pos: &mut usize) -> Result<u64, CloudError> {
    let bytes = body
        .get(*pos..*pos + 8)
        .ok_or(CloudError::MalformedResponse)?;
    *pos += 8;
    Ok(u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
}

fn skip(body: &[u8], pos: usize, len: usize) -> Result<usize, CloudError> {
    pos.checked_add(len)
        .filter(|&end| end <= body.len())
        .ok_or(CloudError::MalformedResponse)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;

    /// A real Tonie, stored at `CONTENT/1C2D3E4F/500304E0`.
    const RUID: u64 = 0x1C2D_3E4F_5003_04E0;

    /// teddyCloud formats the UID as hex and reverses its bytes to find the
    /// path, so the reader's order must come out.
    #[test]
    fn teddycloud_s_uid_is_the_reader_s_byte_order() {
        // Given
        let ruid = RUID;

        // When
        let uid = checked_uid(ruid);

        // Then
        assert_eq!(uid, 0xE004_0350_4F3E_2D1C);
    }

    #[test]
    fn a_request_lists_each_story_as_teddycloud_s_proto_has_it() {
        // Given
        let mut out = [0u8; MAX_REQUEST];

        // When
        let n = build_request("tc.lan:443", &[(RUID, 0x5F1C_7D42)], &mut out).unwrap();

        // Then
        let text = core::str::from_utf8(&out[..n - ENTRY]).unwrap();
        assert!(
            text.starts_with("POST /v1/freshness-check HTTP/1.1\r\n"),
            "{text}"
        );
        assert!(text.contains("Content-Length: 16\r\n"), "{text}");
        assert_eq!(
            &out[n - ENTRY..n],
            &[
                0x0A, 14, // tonie_infos, 14 bytes
                0x09, 0x1C, 0x2D, 0x3E, 0x4F, 0x50, 0x03, 0x04, 0xE0, // uid
                0x15, 0x42, 0x7D, 0x1C, 0x5F, // audio_id
            ]
        );
    }

    #[test]
    fn a_full_batch_fits_its_room() {
        // Given
        let stories = [(RUID, 1); BATCH];
        let server = "x".repeat(64);
        let mut out = [0u8; MAX_REQUEST];

        // When
        let built = build_request(&server, &stories, &mut out);

        // Then
        assert!(built.is_ok());
    }

    /// As teddyCloud packs a response: one marked story, then fields 2 to 8.
    #[test]
    fn the_answer_gives_the_marked_stories_and_the_settings() {
        // Given
        let mut body = std::vec![0x09];
        body.extend(checked_uid(RUID).to_le_bytes());
        body.extend([
            0x10, 0, 0x18, 2, 0x20, 1, 0x28, 0, 0x30, 0, 0x38, 3, 0x40, 2,
        ]);

        // When
        let mut marked = Vec::new();
        let settings = read_answer(&body, |ruid| marked.push(ruid)).unwrap();

        // Then
        assert_eq!(marked, [RUID]);
        assert_eq!(
            settings,
            Settings {
                speaker_limit: Some(2),
                headphone_limit: Some(3),
                slap_enabled: Some(true),
                slap_back_left: Some(false),
                led: Some(2),
            }
        );
    }

    #[test]
    fn an_answer_cut_short_is_refused() {
        // Given
        let body = [0x09, 1, 2, 3];

        // When
        let read = read_answer(&body, |_| {});

        // Then
        assert_eq!(read, Err(CloudError::MalformedResponse));
    }
}
