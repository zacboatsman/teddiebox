//! The `wifi` partition's records, one per network the card names: stock
//! keeps seven networks (`wifi.slots`), and each has a key of its own.
//!
//! The records sit one after another from the start of the partition, so a
//! partition written with one record reads as a table with that record
//! first.

use crate::psk::Psk;
use crate::record::{parse, render, RecordError, Stored, RECORD};

/// Networks a table keeps a key for: stock's seven.
pub const SLOTS: usize = 7;

/// Bytes the table takes in flash.
pub const BYTES: usize = SLOTS * RECORD;

/// The keys read from flash, slot by slot.
pub struct Keys {
    slots: [Option<Stored>; SLOTS],
}

impl Keys {
    /// Reads a table. A slot that does not hold a whole record is empty.
    pub fn read(raw: &[u8; BYTES]) -> Self {
        Self {
            slots: core::array::from_fn(|slot| {
                let record = raw[slot * RECORD..][..RECORD]
                    .try_into()
                    .expect("a slot is one record long");
                parse(record).ok()
            }),
        }
    }

    /// The key, if one was derived from exactly these credentials.
    pub fn key_for(&self, ssid: &[u8], passphrase: &[u8]) -> Option<&Psk> {
        self.slots
            .iter()
            .flatten()
            .find_map(|stored| stored.key_for(ssid, passphrase))
    }

    /// The networks there are keys for.
    pub fn ssids(&self) -> impl Iterator<Item = &[u8]> {
        self.slots.iter().flatten().map(Stored::ssid)
    }

    /// The table with this key added: in the slot of the same network, else
    /// an empty one, else one for a network not in `keep`, which lists the
    /// networks the card names. `None` if every slot holds one of those.
    pub fn with(
        &self,
        ssid: &[u8],
        passphrase: &[u8],
        psk: &Psk,
        keep: &[&[u8]],
    ) -> Result<Option<[u8; BYTES]>, RecordError> {
        let record = render(ssid, passphrase, psk)?;
        let slot = self
            .slots
            .iter()
            .position(|stored| stored.as_ref().is_some_and(|stored| stored.ssid() == ssid))
            .or_else(|| self.slots.iter().position(Option::is_none))
            .or_else(|| {
                self.slots.iter().position(|stored| {
                    stored
                        .as_ref()
                        .is_some_and(|stored| !keep.contains(&stored.ssid()))
                })
            });
        let Some(slot) = slot else {
            return Ok(None);
        };
        let mut raw = [0xff; BYTES];
        for (at, stored) in self.slots.iter().enumerate() {
            if let Some(stored) = stored {
                raw[at * RECORD..][..RECORD].copy_from_slice(&stored.record());
            }
        }
        raw[slot * RECORD..][..RECORD].copy_from_slice(&record);
        Ok(Some(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Psk = Psk::from_bytes([0x11; 32]);
    const OTHER_KEY: Psk = Psk::from_bytes([0x22; 32]);

    fn blank() -> [u8; BYTES] {
        [0xff; BYTES]
    }

    /// A table holding a key for each of these networks, passphrase `pw`.
    fn holding(ssids: &[&[u8]]) -> Keys {
        let mut raw = blank();
        for ssid in ssids {
            raw = Keys::read(&raw)
                .with(ssid, b"pw", &KEY, ssids)
                .unwrap()
                .unwrap();
        }
        Keys::read(&raw)
    }

    /// A partition from before tables: one record, then erased flash.
    #[test]
    fn a_single_record_reads_as_the_first_slot() {
        // Given
        let mut raw = blank();
        raw[..RECORD].copy_from_slice(&render(b"Home", b"pw", &KEY).unwrap());

        // When
        let keys = Keys::read(&raw);

        // Then
        assert_eq!(keys.key_for(b"Home", b"pw"), Some(&KEY));
    }

    #[test]
    fn each_network_keeps_its_own_key() {
        // Given
        let keys = holding(&[b"Home", b"Grandma"]);

        // When
        let found = [
            keys.key_for(b"Home", b"pw"),
            keys.key_for(b"Grandma", b"pw"),
        ];

        // Then
        assert_eq!(found, [Some(&KEY), Some(&KEY)]);
    }

    /// A new passphrase for a network replaces its key, in its own slot.
    #[test]
    fn a_network_s_new_key_replaces_its_old_one() {
        // Given
        let keys = holding(&[b"Home", b"Grandma"]);

        // When
        let raw = keys
            .with(b"Home", b"new", &OTHER_KEY, &[b"Home", b"Grandma"])
            .unwrap()
            .unwrap();
        let keys = Keys::read(&raw);

        // Then
        assert_eq!(keys.key_for(b"Home", b"new"), Some(&OTHER_KEY));
        assert_eq!(keys.ssids().count(), 2);
    }

    /// Once all seven are taken, a network the card no longer names gives
    /// way.
    #[test]
    fn a_full_table_drops_a_network_the_card_no_longer_names() {
        // Given
        let names: [&[u8]; SLOTS] = [b"A", b"B", b"C", b"D", b"E", b"F", b"G"];
        let keys = holding(&names);
        let card: [&[u8]; SLOTS] = [b"A", b"B", b"C", b"New", b"E", b"F", b"G"];

        // When
        let raw = keys.with(b"New", b"pw", &KEY, &card).unwrap().unwrap();
        let keys = Keys::read(&raw);

        // Then
        assert_eq!(keys.key_for(b"New", b"pw"), Some(&KEY));
        assert_eq!(keys.key_for(b"D", b"pw"), None);
    }

    #[test]
    fn a_full_table_of_networks_the_card_names_takes_no_more() {
        // Given
        let names: [&[u8]; SLOTS] = [b"A", b"B", b"C", b"D", b"E", b"F", b"G"];
        let keys = holding(&names);

        // When
        let raw = keys.with(b"H", b"pw", &KEY, &names).unwrap();

        // Then
        assert_eq!(raw, None);
    }
}
