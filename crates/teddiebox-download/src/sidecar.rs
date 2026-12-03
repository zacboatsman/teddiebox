//! The `.MET` file that says how long a download is meant to be.
//!
//! `embedded-sdmmc` cannot rename files, so a finished download cannot be
//! moved into place. Instead, the expected length is written before the first
//! body byte, and a content file shorter than that is incomplete. **A
//! downloaded file with no sidecar is always incomplete**, so a failed
//! sidecar write is safe.
//!
//! Plain text, like `CONFIG.TXT`, so it can be read on a laptop when
//! debugging.

use crate::DownloadError;
use core::fmt::Write as _;
use heapless::String;
use teddiebox_cloud::ETag;

/// Room for `length = 4294967295\n`, `etag = ` and the longest ETag kept,
/// and `order = 4294967295\n`.
pub const MAX_SIDECAR: usize = 128;

/// The rendered sidecar must never be truncated. The longest possible one is
/// `length = ` (9) + u32::MAX (10 digits) + newline (1) + `etag = ` (7) +
/// MAX_ETAG (64) + newline (1) + `order = ` (8) + u32::MAX (10) + newline (1)
/// = 111 bytes.
#[allow(clippy::int_plus_one)]
const _: () = assert!(
    MAX_SIDECAR >= 9 + 10 + 1 + 7 + teddiebox_cloud::MAX_ETAG + 1 + 8 + 10 + 1 + 12,
    "MAX_SIDECAR must hold the longest possible sidecar render"
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidecar {
    /// How long the whole file is meant to be, from the server.
    pub length: u32,
    /// What to validate a resume against. Absent if the server sent none.
    pub etag: Option<ETag>,
    /// Where the download came in the order the box downloads stories, newer
    /// higher; see [`crate::Survey`]. Absent from a sidecar written before
    /// the box kept the order.
    pub order: Option<u32>,
    /// teddyCloud's freshness check said the server has a newer story, so
    /// the next placement fetches it again.
    pub stale: bool,
}

impl Sidecar {
    pub fn render(&self) -> String<MAX_SIDECAR> {
        let mut out = String::new();
        // MAX_SIDECAR fits the longest possible content (checked above), so
        // neither write can fail.
        let _ = writeln!(out, "length = {}", self.length);
        if let Some(etag) = &self.etag {
            let _ = writeln!(out, "etag = {etag}");
        }
        if let Some(order) = self.order {
            let _ = writeln!(out, "order = {order}");
        }
        if self.stale {
            let _ = writeln!(out, "stale = yes");
        }
        out
    }

    pub fn parse(text: &str) -> Result<Self, DownloadError> {
        let mut length = None;
        let mut etag = None;
        let mut order = None;
        let mut stale = false;

        for raw in text.lines() {
            // Split on the first '=' only: an ETag may contain more. A line
            // without one, such as a blank line, carries nothing; a comment's
            // key never names a field.
            let Some((key, value)) = raw.split_once('=') else {
                continue;
            };
            match key.trim() {
                "length" => {
                    length = Some(
                        value
                            .trim()
                            .parse()
                            .map_err(|_| DownloadError::MalformedSidecar)?,
                    )
                }
                "etag" => etag = ETag::try_from(value.trim()).ok(),
                // Unreadable is no order: the download then counts as the
                // oldest, which only makes it go a little sooner.
                "order" => order = value.trim().parse().ok(),
                "stale" => stale = value.trim() == "yes",
                // Ignore unknown keys, so newer firmware's files still work.
                _ => {}
            }
        }

        Ok(Self {
            length: length.ok_or(DownloadError::MalformedSidecar)?,
            etag,
            order,
            stale,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teddiebox_cloud::{ETag, MAX_ETAG};

    #[test]
    fn a_stale_mark_survives_the_trip_through_the_card() {
        // Given
        let original = Sidecar {
            length: 1_000,
            etag: None,
            order: Some(3),
            stale: true,
        };

        // When
        let back = Sidecar::parse(&original.render());

        // Then
        assert_eq!(back, Ok(original));
    }

    #[test]
    fn a_rendered_sidecar_parses_back_to_what_it_held() {
        // Given
        let etag = ETag::try_from("\"v1\"").unwrap();
        let original = Sidecar {
            length: 27841285,
            etag: Some(etag),
            order: None,
            stale: false,
        };
        let text = original.render();

        // When
        let parsed = Sidecar::parse(&text).unwrap();

        // Then
        assert_eq!(parsed, original);
    }

    /// People read this file when debugging, so the exact bytes are tested,
    /// not just the round trip.
    #[test]
    fn the_rendered_form_is_the_dullest_thing_that_works() {
        // Given
        let etag = ETag::try_from("\"v1\"").unwrap();
        let sidecar = Sidecar {
            length: 27841285,
            etag: Some(etag),
            order: None,
            stale: false,
        };

        // When
        let text = sidecar.render();

        // Then
        assert_eq!(text.as_str(), "length = 27841285\netag = \"v1\"\n");
    }

    /// Read when the card needs room: the oldest download goes first.
    #[test]
    fn a_sidecar_keeps_where_its_download_came_in_the_order() {
        // Given
        let sidecar = Sidecar {
            length: 12,
            etag: None,
            order: Some(7),
            stale: false,
        };

        // When
        let text = sidecar.render();

        // Then
        assert_eq!(text.as_str(), "length = 12\norder = 7\n");
        assert_eq!(Sidecar::parse(&text).unwrap(), sidecar);
    }

    /// Written before the box kept the order.
    #[test]
    fn a_sidecar_without_an_order_has_none() {
        // Given
        let text = "length = 12\n";

        // When
        let sidecar = Sidecar::parse(text).unwrap();

        // Then
        assert_eq!(sidecar.order, None);
    }

    #[test]
    fn a_server_that_sent_no_etag_leaves_the_line_out() {
        // Given
        let sidecar = Sidecar {
            length: 12,
            etag: None,
            order: None,
            stale: false,
        };

        // When
        let text = sidecar.render();

        // Then
        assert_eq!(text.as_str(), "length = 12\n");
        assert_eq!(Sidecar::parse(&text).unwrap().etag, None);
    }

    /// Without a length, completeness cannot be checked.
    #[test]
    fn a_sidecar_without_a_length_is_malformed() {
        // Given
        let text = "etag = \"v1\"\n";

        // When
        let parsed = Sidecar::parse(text);

        // Then
        assert_eq!(parsed, Err(DownloadError::MalformedSidecar));
    }

    #[test]
    fn a_length_that_is_not_a_number_is_malformed() {
        // Given
        let text = "length = banana\n";

        // When
        let parsed = Sidecar::parse(text);

        // Then
        assert_eq!(parsed, Err(DownloadError::MalformedSidecar));
    }

    #[test]
    fn unknown_keys_are_ignored_so_a_newer_box_does_not_break_an_older_one() {
        // Given
        let text = "length = 12\nfuture = 7\n";

        // When
        let parsed = Sidecar::parse(text).unwrap();

        // Then
        assert_eq!(parsed.length, 12);
    }

    #[test]
    fn blank_lines_and_comments_are_skipped() {
        // Given
        let text = "# written by the box\n\n#length = 99\nlength = 12\n   \n";

        // When
        let parsed = Sidecar::parse(text).unwrap();

        // Then
        assert_eq!(parsed.length, 12);
    }

    /// An etag may contain spaces and equals signs, so only the first `=`
    /// splits the line.
    #[test]
    fn an_etag_keeps_everything_after_the_first_equals() {
        // Given
        let text = "length = 1\netag = \"a=b c\"\n";

        // When
        let parsed = Sidecar::parse(text).unwrap();

        // Then
        assert_eq!(parsed.etag.as_deref(), Some("\"a=b c\""));
    }

    /// A sidecar with a 64-character etag still fits the buffer.
    #[test]
    fn the_longest_possible_sidecar_still_fits() {
        // Given
        let etag = ETag::try_from("x".repeat(MAX_ETAG).as_str()).unwrap();
        let sidecar = Sidecar {
            length: u32::MAX,
            etag: Some(etag),
            order: None,
            stale: false,
        };

        // When
        let text = sidecar.render();

        // Then
        assert!(text.len() <= MAX_SIDECAR, "rendered {} bytes", text.len());
    }
}
