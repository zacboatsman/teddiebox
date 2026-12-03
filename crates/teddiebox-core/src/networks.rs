//! Which of the card's networks to try, in what order, as stock firmware
//! picks them (`wifi.autoconnect`): the strongest it hears first.

use heapless::Vec;
use teddiebox_config::{Network, MAX_NETWORKS};

/// The card's networks to try, by index: `last`, the one the box joined
/// last, if the card names it, since its hint makes the join fast; then the
/// others `heard` names, strongest first. `heard` is a scan's SSIDs and
/// signal strengths, in dBm. A card with one network gets it tried whether
/// or not it was heard, so a lone network needs no scan.
pub fn join_order<'a>(
    networks: &[Network],
    last: Option<&str>,
    heard: impl IntoIterator<Item = (&'a str, i8)> + Clone,
) -> Vec<usize, MAX_NETWORKS> {
    let mut order = Vec::new();
    if networks.len() == 1 {
        let _ = order.push(0);
        return order;
    }
    if let Some(at) = last.and_then(|last| networks.iter().position(|n| n.ssid == last)) {
        let _ = order.push(at);
    }
    let strongest = |network: &Network| {
        heard
            .clone()
            .into_iter()
            .filter(|(ssid, _)| *ssid == network.ssid.as_str())
            .map(|(_, rssi)| rssi)
            .max()
    };
    let mut seen: Vec<(usize, i8), MAX_NETWORKS> = networks
        .iter()
        .enumerate()
        .filter(|(at, _)| !order.contains(at))
        .filter_map(|(at, network)| Some((at, strongest(network)?)))
        .collect();
    seen.sort_unstable_by_key(|&(_, rssi)| core::cmp::Reverse(rssi));
    for (at, _) in seen {
        let _ = order.push(at);
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn networks(ssids: &[&str]) -> Vec<Network, MAX_NETWORKS> {
        ssids
            .iter()
            .map(|ssid| Network {
                ssid: heapless::String::try_from(*ssid).unwrap(),
                password: heapless::String::new(),
            })
            .collect()
    }

    #[test]
    fn the_strongest_network_heard_comes_first() {
        // Given
        let card = networks(&["Home", "Grandma", "Cafe"]);
        let heard = [("Cafe", -70), ("Neighbour", -40), ("Home", -55)];

        // When
        let order = join_order(&card, None, heard);

        // Then
        assert_eq!(order.as_slice(), &[0, 2]);
    }

    /// Several access points of one network count at the strongest.
    #[test]
    fn a_network_counts_at_its_strongest_access_point() {
        // Given
        let card = networks(&["Home", "Cafe"]);
        let heard = [("Home", -80), ("Cafe", -60), ("Home", -50)];

        // When
        let order = join_order(&card, None, heard);

        // Then
        assert_eq!(order.as_slice(), &[0, 1]);
    }

    #[test]
    fn the_network_joined_last_is_tried_first_without_hearing_it() {
        // Given
        let card = networks(&["Home", "Grandma"]);
        let heard = [("Home", -40)];

        // When
        let order = join_order(&card, Some("Grandma"), heard);

        // Then
        assert_eq!(order.as_slice(), &[1, 0]);
    }

    #[test]
    fn a_network_joined_last_that_the_card_no_longer_names_is_not_tried() {
        // Given
        let card = networks(&["Home", "Cafe"]);

        // When
        let order = join_order(&card, Some("Old"), []);

        // Then
        assert!(order.is_empty());
    }

    #[test]
    fn a_lone_network_is_tried_unheard() {
        // Given
        let card = networks(&["Home"]);

        // When
        let order = join_order(&card, None, []);

        // Then
        assert_eq!(order.as_slice(), &[0]);
    }
}
