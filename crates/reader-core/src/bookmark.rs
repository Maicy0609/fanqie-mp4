//! Bookmark packed into a single `u64` (scheme doc §5.4).
//!
//! The firmware stores the bookmark as **one NVS key** holding one `u64`,
//! written and committed on every page turn. A single-key NVS update is
//! atomic — power loss loses at most the write in flight — so no
//! double-slot/CRC scheme is needed. Packing book id and offset into one
//! integer is what makes that possible.
//!
//! # Bit layout (version 1)
//!
//! ```text
//!  63        60 59                         32 31                          0
//! ┌────────────┬─────────────────────────────┬─────────────────────────────┐
//! │ version(4) │        book_id (28)         │       char_offset (32)      │
//! └────────────┴─────────────────────────────┴─────────────────────────────┘
//! ```
//!
//! - **version** (bits 63..=60): layout version, currently
//!   [`Bookmark::VERSION`] = 1. Version 0 is never produced, so the raw
//!   value `0` unambiguously means "no bookmark" (missing NVS key /
//!   first boot) and [`Bookmark::unpack`] rejects it — the firmware then
//!   falls back to the start of the book, per §5.4.
//! - **book_id** (bits 59..=32): 28 bits, `0 ..= 268_435_455`
//!   ([`Bookmark::MAX_BOOK_ID`]). The task brief said `u32` book id; a
//!   full `u32 + u32` plus version bits cannot fit in a `u64`, so the
//!   version is carved out of the book id's high bits. 2^28 distinct
//!   books is far beyond a TF card's library, and
//!   [`Bookmark::try_pack`] fails loudly instead of truncating if an id
//!   ever exceeds the range. If a future format needs the full `u32`,
//!   bump the version and reinterpret the bits — old values stay
//!   recognisable by their version nibble.
//! - **char_offset** (bits 31..=0): full `u32` char offset into the
//!   book's text (chars, not bytes — matches [`crate::layout::Line`]
//!   offsets and survives re-pagination).

/// A reading position: which book, and how far into it (in chars).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Bookmark {
    pub book_id: u32,
    pub char_offset: u32,
}

impl Bookmark {
    /// Current layout version stored in bits 63..=60.
    pub const VERSION: u64 = 1;
    /// Largest book id representable in 28 bits.
    pub const MAX_BOOK_ID: u32 = (1 << 28) - 1;

    const VERSION_SHIFT: u32 = 60;
    const BOOK_SHIFT: u32 = 32;
    const BOOK_MASK: u64 = 0x0FFF_FFFF; // 28 bits, before shifting
    const OFFSET_MASK: u64 = 0xFFFF_FFFF;

    pub fn new(book_id: u32, char_offset: u32) -> Self {
        Self {
            book_id,
            char_offset,
        }
    }

    /// Pack into a single `u64` for one atomic NVS write.
    ///
    /// Returns `None` if `book_id > MAX_BOOK_ID` (never truncates).
    pub fn try_pack(&self) -> Option<u64> {
        if self.book_id > Self::MAX_BOOK_ID {
            return None;
        }
        Some(
            (Self::VERSION << Self::VERSION_SHIFT)
                | (u64::from(self.book_id) << Self::BOOK_SHIFT)
                | u64::from(self.char_offset),
        )
    }

    /// Unpack a raw NVS value. Returns `None` for `0` (no bookmark) and
    /// for unknown version nibbles, so the caller falls back to the
    /// start of the book instead of jumping to a garbage offset.
    pub fn unpack(raw: u64) -> Option<Self> {
        let version = raw >> Self::VERSION_SHIFT;
        if version != Self::VERSION {
            return None;
        }
        Some(Self {
            book_id: ((raw >> Self::BOOK_SHIFT) & Self::BOOK_MASK) as u32,
            char_offset: (raw & Self::OFFSET_MASK) as u32,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for (book_id, char_offset) in [
            (0, 0),
            (1, 0),
            (42, 12_345),
            (Bookmark::MAX_BOOK_ID, u32::MAX),
            (0, u32::MAX),
            (Bookmark::MAX_BOOK_ID, 0),
        ] {
            let bm = Bookmark::new(book_id, char_offset);
            let raw = bm.try_pack().expect("in range");
            assert_eq!(
                Bookmark::unpack(raw),
                Some(bm),
                "book={book_id} off={char_offset}"
            );
        }
    }

    #[test]
    fn bit_layout() {
        // version=1 | book_id=0xABCDE (20 bits used) | offset=0x12345678
        let raw = Bookmark::new(0x000A_BCDE, 0x1234_5678).try_pack().unwrap();
        assert_eq!(raw >> 60, 1, "version nibble");
        assert_eq!((raw >> 32) & 0x0FFF_FFFF, 0x000A_BCDE);
        assert_eq!(raw & 0xFFFF_FFFF, 0x1234_5678);
        // Exact value, computed by hand: 1<<60 | 0xABCDE<<32 | 0x12345678
        assert_eq!(raw, (1u64 << 60) | (0x000A_BCDEu64 << 32) | 0x1234_5678);
    }

    #[test]
    fn zero_means_no_bookmark() {
        assert_eq!(Bookmark::unpack(0), None);
        // Even book 0 / offset 0 packs to a non-zero raw (version bit).
        assert_ne!(Bookmark::new(0, 0).try_pack().unwrap(), 0);
    }

    #[test]
    fn unknown_version_rejected() {
        for version in [0u64, 2, 15] {
            let raw = (version << 60) | (7u64 << 32) | 99;
            assert_eq!(Bookmark::unpack(raw), None, "version {version}");
        }
    }

    #[test]
    fn book_id_overflow_rejected_not_truncated() {
        assert!(Bookmark::new(Bookmark::MAX_BOOK_ID, 0).try_pack().is_some());
        assert_eq!(Bookmark::new(Bookmark::MAX_BOOK_ID + 1, 0).try_pack(), None);
        assert_eq!(Bookmark::new(u32::MAX, 0).try_pack(), None);
    }
}
