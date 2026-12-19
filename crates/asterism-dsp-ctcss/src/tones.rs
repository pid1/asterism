//! The standard CTCSS tones.

/// The 50 standard CTCSS tones (TIA-603), in tenths of a hertz, ascending:
/// 67.0 Hz to 254.1 Hz. This is the list amateur and commercial radios
/// offer.
pub const TONES_TENTHS: [u16; 50] = [
    670, 693, 719, 744, 770, 797, 825, 854, 885, 915, //
    948, 974, 1000, 1035, 1072, 1109, 1148, 1188, 1230, 1273, //
    1318, 1365, 1413, 1462, 1514, 1567, 1598, 1622, 1655, 1679, //
    1713, 1738, 1773, 1799, 1835, 1862, 1899, 1928, 1966, 1995, //
    2035, 2065, 2107, 2181, 2257, 2291, 2336, 2418, 2503, 2541,
];

/// The tones in [`TONES_TENTHS`] that published tone charts commonly mark
/// as later additions outside the original EIA set. Radios support them,
/// but they sit closest to their neighbours (2.3 to 3.8 Hz away), so
/// some older equipment does not, and they need the full decode window.
///
/// 150.0 Hz, used on some military and commercial systems, is not in the
/// table: it is only 1.4 Hz from 151.4 Hz, too close to tell apart in a
/// 250 ms window.
pub const NON_EIA_TENTHS: [u16; 12] = [
    693, 1598, 1655, 1713, 1773, 1835, 1899, 1966, 1995, 2065, 2291, 2541,
];

/// One of the standard CTCSS tones, by its index in [`TONES_TENTHS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tone(u8);

impl Tone {
    /// Every standard tone, ascending.
    pub fn all() -> impl Iterator<Item = Tone> {
        (0..TONES_TENTHS.len() as u8).map(Tone)
    }

    /// The tone at `index` in [`TONES_TENTHS`], if any.
    pub const fn from_index(index: usize) -> Option<Tone> {
        if index < TONES_TENTHS.len() {
            Some(Tone(index as u8))
        } else {
            None
        }
    }

    /// The standard tone of exactly `tenths` tenths of a hertz (100.0 Hz is
    /// `1000`), if there is one.
    pub fn from_tenths(tenths: u16) -> Option<Tone> {
        TONES_TENTHS
            .iter()
            .position(|&t| t == tenths)
            .map(|i| Tone(i as u8))
    }

    /// Index in [`TONES_TENTHS`].
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Frequency in tenths of a hertz.
    pub const fn tenths(self) -> u16 {
        TONES_TENTHS[self.0 as usize]
    }

    /// False for the tones in [`NON_EIA_TENTHS`].
    pub fn is_eia(self) -> bool {
        !NON_EIA_TENTHS.contains(&self.tenths())
    }

    /// The frequencies, in tenths of a hertz, the decoder compares this tone
    /// against: the table entries just below and just above. At the ends of
    /// the table, where one side has no neighbour, the other side's spacing
    /// is mirrored (64.7 Hz below 67.0 Hz, 257.9 Hz above 254.1 Hz), so a
    /// signal just outside the table cannot pass for the end tone.
    pub const fn neighbours_tenths(self) -> (u16, u16) {
        let i = self.0 as usize;
        let f = TONES_TENTHS[i];
        let last = TONES_TENTHS.len() - 1;
        let below = if i > 0 {
            TONES_TENTHS[i - 1]
        } else {
            f - (TONES_TENTHS[1] - f)
        };
        let above = if i < last {
            TONES_TENTHS[i + 1]
        } else {
            f + (f - TONES_TENTHS[last - 1])
        };
        (below, above)
    }
}

impl core::fmt::Display for Tone {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let t = self.tenths();
        write!(f, "{}.{} Hz", t / 10, t % 10)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    #[test]
    fn table_is_the_50_standard_tones() {
        assert_eq!(TONES_TENTHS.len(), 50);
        assert_eq!(TONES_TENTHS[0], 670);
        assert_eq!(TONES_TENTHS[49], 2541);
        assert!(TONES_TENTHS.windows(2).all(|w| w[0] < w[1]));
        // Closest pair: 2.3 Hz (67.0 / 69.3).
        let min_gap = TONES_TENTHS.windows(2).map(|w| w[1] - w[0]).min();
        assert_eq!(min_gap, Some(23));
        for t in NON_EIA_TENTHS {
            assert!(TONES_TENTHS.contains(&t));
        }
        assert_eq!(Tone::all().filter(|t| t.is_eia()).count(), 38);
    }

    #[test]
    fn lookups_and_neighbours() {
        let t = Tone::from_tenths(1000).unwrap();
        assert_eq!(t.to_string(), "100.0 Hz");
        assert_eq!(t.neighbours_tenths(), (974, 1035));
        assert_eq!(Tone::from_tenths(1001), None);
        assert_eq!(Tone::from_index(50), None);
        assert_eq!(Tone::from_index(0).unwrap().neighbours_tenths(), (647, 693));
        assert_eq!(
            Tone::from_index(49).unwrap().neighbours_tenths(),
            (2503, 2579)
        );
        for t in Tone::all() {
            assert_eq!(Tone::from_tenths(t.tenths()), Some(t));
            assert_eq!(Tone::from_index(t.index()), Some(t));
        }
    }
}
