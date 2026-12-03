//! Which access points a scan keeps, when it hears more than it has room for.
//!
//! A scan visits one channel at a time, so the strongest can come last.

/// Keeps `heard` among the strongest in `kept[..*len]`.
///
/// With room left, it is added. Otherwise it replaces the weakest kept, if
/// it is stronger. `strength` reads an access point's signal strength.
pub fn keep_strongest<T>(kept: &mut [T], len: &mut usize, heard: T, strength: impl Fn(&T) -> i8) {
    if *len < kept.len() {
        kept[*len] = heard;
        *len += 1;
        return;
    }
    let weakest = kept
        .iter()
        .enumerate()
        .min_by_key(|(_, ap)| strength(ap))
        .map(|(i, _)| i);
    if let Some(i) = weakest {
        if strength(&heard) > strength(&kept[i]) {
            kept[i] = heard;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(kept: &mut [i8], len: &mut usize, heard: i8) {
        keep_strongest(kept, len, heard, |&s| s);
    }

    #[test]
    fn an_access_point_is_added_while_there_is_room() {
        // Given
        let mut kept = [0i8; 2];
        let mut len = 1;
        kept[0] = -70;

        // When
        keep(&mut kept, &mut len, -90);

        // Then
        assert_eq!((len, kept), (2, [-70, -90]));
    }

    #[test]
    fn a_stronger_access_point_replaces_the_weakest_when_full() {
        // Given
        let mut kept = [-60i8, -90, -70];
        let mut len = 3;

        // When
        keep(&mut kept, &mut len, -50);

        // Then
        assert_eq!((len, kept), (3, [-60, -50, -70]));
    }

    #[test]
    fn a_weaker_access_point_is_dropped_when_full() {
        // Given
        let mut kept = [-60i8, -90, -70];
        let mut len = 3;

        // When
        keep(&mut kept, &mut len, -95);

        // Then
        assert_eq!((len, kept), (3, [-60, -90, -70]));
    }

    #[test]
    fn nothing_is_kept_without_room() {
        // Given
        let mut kept: [i8; 0] = [];
        let mut len = 0;

        // When
        keep(&mut kept, &mut len, -40);

        // Then
        assert_eq!(len, 0);
    }
}
