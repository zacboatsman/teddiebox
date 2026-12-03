//! The box's system sounds.
//!
//! A Toniebox card holds four sets of system sounds under `CONTENT/`, one per
//! language, in directories `00000000` to `00000003`. Everything else under
//! `CONTENT/` is a figure, one file per directory. The language is chosen at
//! build time from `TEDDIEBOX_LANGUAGE` in `.envrc`.
//!
//! The file IDs were identified by listening to them; the Toniebox wiki's
//! list is wrong in places.

/// Which set of system sounds the box speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    EnglishGb,
    German,
    EnglishUs,
    French,
}

impl Language {
    /// Reads the name used in `.envrc`.
    ///
    /// `const` so a wrong value fails the build instead of silently falling
    /// back to a default language.
    pub const fn from_name(name: &str) -> Option<Self> {
        // `match` on strings is not const, so compare bytes.
        const fn eq(a: &[u8], b: &[u8]) -> bool {
            if a.len() != b.len() {
                return false;
            }
            let mut i = 0;
            while i < a.len() {
                if a[i] != b[i] {
                    return false;
                }
                i += 1;
            }
            true
        }
        let name = name.as_bytes();
        if eq(name, b"de") {
            Some(Self::German)
        } else if eq(name, b"en-gb") {
            Some(Self::EnglishGb)
        } else if eq(name, b"en-us") {
            Some(Self::EnglishUs)
        } else if eq(name, b"fr") {
            Some(Self::French)
        } else {
            None
        }
    }

    /// The `CONTENT/` directory holding this language's sounds.
    pub const fn content_directory(self) -> u32 {
        match self {
            Self::EnglishGb => 0x0000_0000,
            Self::German => 0x0000_0001,
            Self::EnglishUs => 0x0000_0002,
            Self::French => 0x0000_0003,
        }
    }
}

/// A sound the box plays about itself, as the file ID within a language.
///
/// Only the sounds the firmware uses are named. The rest are error messages,
/// each identified by an animal codeword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// The three-second jingle at power-on. It hides the click of the speaker
    /// powering up, as on a stock box.
    Startup,
    /// A short rising chime — "tada".
    Confirmation,
    /// "Caution, battery is low." A warning: the box keeps playing.
    ///
    /// Identified by listening; the wiki lists it only as a generic alert.
    BatteryLow,
    /// "Battery is critical, turning off now."
    ///
    /// An announcement, not a warning, so it must finish playing before the
    /// box powers down.
    BatteryCritical,
    /// "Now I'm ready for the Tonies."
    Ready,
    /// "The download has stopped too soon."
    DownloadStopped,
    /// "Help me with the config."
    ///
    /// For a `/CONFIG.TXT` that is missing, truncated or malformed. The box
    /// still plays everything already on the card; this tells a parent
    /// without a serial cable that the config needs fixing.
    ConfigError,
    /// "I'm not connected to the internet", codeword Turtle: no known network
    /// is there.
    NoKnownNetwork,
    /// "Wrong password."
    ///
    /// The Wi-Fi passphrase. A wrong one shows up as
    /// `FourWayHandshakeTimeout`, which is different from a network being out
    /// of range, so the box can tell the two apart.
    WrongPassword,
    /// The box reached the server and there is no story for this figure,
    /// codeword Groundhog.
    ///
    /// Identified by listening. It sits between `NoKnownNetwork` and
    /// `WrongPassword`, so the three are easy to mix up.
    NoStory,
    /// Codeword Hedgehog: the box joined the network but got no address.
    NoAddress,
    /// Codeword Ant: the network is there, the server is not.
    NoServer,
    /// Codeword Meerkat: the server answered with a fault.
    ServerError,
    /// Codeword Owl: the secure connection to the server failed.
    SecureConnectionFailed,
    /// Codeword Elephant: joining the network failed.
    JoinFailed,
    /// "You've put me in offline mode."
    OfflineOn,
    /// "You've put me back online."
    BackOnline,
    /// "I'm offline at the moment", codeword Koala: a figure with no story on
    /// the card, or "connect now", while offline mode is on.
    Offline,
}

impl Sound {
    /// The sound for a prompt.
    pub const fn for_prompt(prompt: crate::Prompt) -> Self {
        match prompt {
            crate::Prompt::Startup => Self::Startup,
            crate::Prompt::BatteryLow => Self::BatteryLow,
            crate::Prompt::BatteryCritical => Self::BatteryCritical,
            crate::Prompt::BackOnline => Self::BackOnline,
            crate::Prompt::Unavailable(why) => Self::for_unavailable(why),
        }
    }

    /// The message for why a story is missing, as stock firmware picks it.
    pub const fn for_unavailable(why: crate::Unavailable) -> Self {
        use crate::Unavailable;
        match why {
            Unavailable::NoNetwork => Self::NoKnownNetwork,
            Unavailable::Refused => Self::WrongPassword,
            Unavailable::JoinFailed => Self::JoinFailed,
            Unavailable::NoAddress => Self::NoAddress,
            Unavailable::ServerUnreachable => Self::NoServer,
            Unavailable::SecureConnection => Self::SecureConnectionFailed,
            Unavailable::ServerError => Self::ServerError,
            Unavailable::NoContent => Self::NoStory,
            Unavailable::Interrupted => Self::DownloadStopped,
            Unavailable::Offline => Self::Offline,
        }
    }

    pub const fn file(self) -> u32 {
        match self {
            Self::Startup => 0x0000_0000,
            Self::Confirmation => 0x0000_0001,
            Self::BatteryLow => 0x0000_0003,
            Self::BatteryCritical => 0x0000_0009,
            Self::Ready => 0x0000_0010,
            Self::DownloadStopped => 0x0000_000F,
            Self::ConfigError => 0x0000_000B,
            Self::NoKnownNetwork => 0x0000_0011,
            Self::WrongPassword => 0x0000_0013,
            Self::NoStory => 0x0000_0012,
            Self::NoAddress => 0x0000_0014,
            Self::NoServer => 0x0000_0015,
            Self::ServerError => 0x0000_0016,
            Self::SecureConnectionFailed => 0x0000_0017,
            Self::JoinFailed => 0x0000_0018,
            Self::OfflineOn => 0x0000_0007,
            Self::BackOnline => 0x0000_0008,
            Self::Offline => 0x0000_000A,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Prompt, Unavailable};

    /// Written as literals, so the test can disagree with the table. Every
    /// file was identified by listening; the Toniebox wiki is wrong in places.
    #[test]
    fn each_sound_names_the_file_the_bench_identified() {
        // Given
        let sounds = [
            Sound::Startup,
            Sound::Confirmation,
            Sound::BatteryLow,
            Sound::BatteryCritical,
            Sound::ConfigError,
            Sound::DownloadStopped,
            Sound::Ready,
            Sound::NoKnownNetwork,
            Sound::NoStory,
            Sound::WrongPassword,
            Sound::NoAddress,
            Sound::NoServer,
            Sound::ServerError,
            Sound::SecureConnectionFailed,
            Sound::JoinFailed,
            Sound::OfflineOn,
            Sound::BackOnline,
            Sound::Offline,
        ];

        // When
        let files = sounds.map(|sound| (sound, sound.file()));

        // Then
        assert_eq!(
            files,
            [
                (Sound::Startup, 0x0000_0000), // the first file of a language
                (Sound::Confirmation, 0x0000_0001),
                (Sound::BatteryLow, 0x0000_0003), // "caution, battery is low"
                (Sound::BatteryCritical, 0x0000_0009), // the wiki says 0x03
                (Sound::ConfigError, 0x0000_000B),
                (Sound::DownloadStopped, 0x0000_000F),
                (Sound::Ready, 0x0000_0010),
                (Sound::NoKnownNetwork, 0x0000_0011), // 0x11 to 0x13 are easy to mix up
                (Sound::NoStory, 0x0000_0012),
                (Sound::WrongPassword, 0x0000_0013),
                // From stock's request map
                (Sound::NoAddress, 0x0000_0014),
                (Sound::NoServer, 0x0000_0015),
                (Sound::ServerError, 0x0000_0016),
                (Sound::SecureConnectionFailed, 0x0000_0017),
                (Sound::JoinFailed, 0x0000_0018),
                (Sound::OfflineOn, 0x0000_0007),
                (Sound::BackOnline, 0x0000_0008),
                (Sound::Offline, 0x0000_000A),
            ]
        );
    }

    /// Two sounds sharing a file would make the box say the wrong thing,
    /// which is worse than silence and hard to notice.
    #[test]
    fn no_two_sounds_share_a_file() {
        // Given
        let all = [
            Sound::Startup,
            Sound::Confirmation,
            Sound::BatteryLow,
            Sound::BatteryCritical,
            Sound::Ready,
            Sound::DownloadStopped,
            Sound::ConfigError,
            Sound::NoKnownNetwork,
            Sound::WrongPassword,
            Sound::NoStory,
            Sound::NoAddress,
            Sound::NoServer,
            Sound::ServerError,
            Sound::SecureConnectionFailed,
            Sound::JoinFailed,
            Sound::OfflineOn,
            Sound::BackOnline,
            Sound::Offline,
        ];

        // When
        let files = all.map(Sound::file);

        // Then
        for (i, file) in files.iter().enumerate() {
            assert!(
                !files[..i].contains(file),
                "{:?} reuses file {file:#010X}",
                all[i]
            );
        }
    }

    /// The four directories, written as literals so the test can disagree
    /// with the code.
    #[test]
    fn each_language_names_its_own_content_directory() {
        // Given
        let languages = [
            Language::German,
            Language::EnglishGb,
            Language::EnglishUs,
            Language::French,
        ];

        // When
        let directories = languages.map(|language| (language, language.content_directory()));

        // Then
        assert_eq!(
            directories,
            [
                (Language::German, 0x0000_0001),
                (Language::EnglishGb, 0x0000_0000),
                (Language::EnglishUs, 0x0000_0002),
                (Language::French, 0x0000_0003),
            ]
        );
    }

    #[test]
    fn the_envrc_names_map_to_languages() {
        // Given
        let names = ["de", "en-gb", "en-us", "fr"];

        // When
        let languages = names.map(|name| (name, Language::from_name(name)));

        // Then
        assert_eq!(
            languages,
            [
                ("de", Some(Language::German)),
                ("en-gb", Some(Language::EnglishGb)),
                ("en-us", Some(Language::EnglishUs)),
                ("fr", Some(Language::French)),
            ]
        );
    }

    /// A mistyped language must be refused, not replaced with a default.
    #[test]
    fn an_unknown_language_is_refused_rather_than_defaulted() {
        // Given
        let names = ["german", "DE", ""];

        // When
        let languages = names.map(Language::from_name);

        // Then
        assert_eq!(languages, [None; 3]);
    }

    #[test]
    fn each_prompt_maps_to_its_file() {
        // Given
        let prompts = [
            Prompt::Startup,
            Prompt::BatteryLow,
            Prompt::BatteryCritical,
            Prompt::BackOnline,
        ];

        // When
        let sounds = prompts.map(|prompt| (prompt, Sound::for_prompt(prompt)));

        // Then
        assert_eq!(
            sounds,
            [
                (Prompt::Startup, Sound::Startup),
                (Prompt::BatteryLow, Sound::BatteryLow),
                (Prompt::BatteryCritical, Sound::BatteryCritical),
                (Prompt::BackOnline, Sound::BackOnline),
            ]
        );
    }

    /// Stock firmware's choices, and Tonies' codeword meanings.
    #[test]
    fn each_reason_a_story_is_missing_has_stocks_message() {
        // Given
        let reasons = [
            Unavailable::NoNetwork,
            Unavailable::Refused,
            Unavailable::JoinFailed,
            Unavailable::NoAddress,
            Unavailable::ServerUnreachable,
            Unavailable::SecureConnection,
            Unavailable::ServerError,
            Unavailable::NoContent,
            Unavailable::Interrupted,
            Unavailable::Offline,
        ];

        // When
        let files = reasons.map(|why| (why, Sound::for_prompt(Prompt::Unavailable(why)).file()));

        // Then
        assert_eq!(
            files,
            [
                (Unavailable::NoNetwork, 0x0000_0011),         // Turtle
                (Unavailable::Refused, 0x0000_0013),           // wrong password
                (Unavailable::JoinFailed, 0x0000_0018),        // Elephant
                (Unavailable::NoAddress, 0x0000_0014),         // Hedgehog
                (Unavailable::ServerUnreachable, 0x0000_0015), // Ant
                (Unavailable::SecureConnection, 0x0000_0017),  // Owl
                (Unavailable::ServerError, 0x0000_0016),       // Meerkat
                (Unavailable::NoContent, 0x0000_0012),         // Groundhog
                (Unavailable::Interrupted, 0x0000_000F),       // stopped too soon
                (Unavailable::Offline, 0x0000_000A),           // Koala
            ]
        );
    }
}
