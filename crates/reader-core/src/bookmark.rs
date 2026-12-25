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
//!
//! # Shelf bookmark (version 2, [`ShelfBookmark`])
//!
//! Real sync-service book ids are numeric strings up to 19 digits
//! — they do not fit a `u32` (or leave room for chapter + offset
//! in a `u64`), so the firmware's reading bookmark cannot store
//! the id itself. Instead version 2 stores the book's **shelf
//! index** plus a 10-bit check value derived from the id string:
//!
//! ```text
//!  63..60 59..50      49..40   39..20         19..0
//! ┌──────┬───────────┬────────┬──────────────┬──────────────┐
//! │ ver=2│ shelf_idx │ check  │ chapter_idx  │ char_offset  │
//! │  (4) │   (10)    │  (10)  │    (20)      │    (20)      │
//! └──────┴───────────┴────────┴──────────────┴──────────────┘
//! ```
//!
//! The shelf only ever appends (search-add) and its TF index
//! preserves order, so the index is stable across reboots; if the
//! shelf is ever reordered or the book removed, the check value
//! mismatches and the caller ignores the bookmark instead of
//! opening the wrong book (1/1024 false-accept on a collision).
//! Chapter index and char offset are 20 bits each (about a
//! million chapters / a million chars per chapter — far beyond
//! real chapters); out-of-range values clamp on construction
//! rather than truncating into a different position silently
//! wrapping. Still one NVS key, still atomic.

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

/// Version-2 reading bookmark: shelf index + id check + chapter
/// index + char offset within the chapter, packed into one `u64`
/// for the same single NVS key. See the module docs for why the
/// book id itself cannot be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShelfBookmark {
    /// Index into the local shelf's book list (0-based).
    pub shelf_index: usize,
    /// 10-bit check derived from the book id string
    /// ([`ShelfBookmark::check_for`]).
    pub book_check: u16,
    /// 0-based chapter index within the book.
    pub chapter_index: u32,
    /// Char offset of the current page within the chapter body.
    pub char_offset: u32,
}

impl ShelfBookmark {
    /// Layout version stored in bits 63..=60.
    pub const VERSION: u64 = 2;
    /// Largest shelf index representable in 10 bits.
    pub const MAX_SHELF_INDEX: usize = (1 << 10) - 1;
    /// Largest chapter index / char offset representable in 20 bits.
    pub const MAX_FIELD: u32 = (1 << 20) - 1;

    const CHECK_MASK: u64 = 0x3FF;
    const FIELD_MASK: u64 = 0xF_FFFF;

    /// Build from a live reading position. Chapter/offset clamp
    /// to the 20-bit field (a longer chapter resumes near its
    /// end, never wraps to its start); a shelf index beyond the
    /// format returns `None` instead of pointing at another book.
    pub fn new(
        shelf_index: usize,
        book_id: &str,
        chapter_index: u32,
        char_offset: u32,
    ) -> Option<Self> {
        if shelf_index > Self::MAX_SHELF_INDEX {
            return None;
        }
        Some(Self {
            shelf_index,
            book_check: Self::check_for(book_id),
            chapter_index: chapter_index.min(Self::MAX_FIELD),
            char_offset: char_offset.min(Self::MAX_FIELD),
        })
    }

    /// 10-bit check value for a book id string. FNV-1a folded to
    /// 10 bits — a reorder detector, not a security hash.
    pub fn check_for(book_id: &str) -> u16 {
        let mut hash: u32 = 0x811c_9dc5;
        for byte in book_id.bytes() {
            hash ^= u32::from(byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        ((hash >> 10) ^ hash) as u16 & (Self::CHECK_MASK as u16)
    }

    /// True when this bookmark still points at `book_id` sitting
    /// at `shelf_index` on the shelf (i.e. the shelf was not
    /// reordered under it).
    pub fn matches(&self, shelf_index: usize, book_id: &str) -> bool {
        self.shelf_index == shelf_index && self.book_check == Self::check_for(book_id)
    }

    pub fn pack(&self) -> u64 {
        (Self::VERSION << 60)
            | ((self.shelf_index as u64 & Self::CHECK_MASK) << 50)
            | ((u64::from(self.book_check) & Self::CHECK_MASK) << 40)
            | ((u64::from(self.chapter_index) & Self::FIELD_MASK) << 20)
            | (u64::from(self.char_offset) & Self::FIELD_MASK)
    }

    /// Unpack a raw NVS value. Returns `None` for `0` (no
    /// bookmark), for version-1 values and for the firmware's
    /// old placeholder packing (`book_id << 32 | offset` with a
    /// small book id reads as version 0) — all mean "no usable
    /// reading position, start from the shelf".
    pub fn unpack(raw: u64) -> Option<Self> {
        if raw >> 60 != Self::VERSION {
            return None;
        }
        Some(Self {
            shelf_index: ((raw >> 50) & Self::CHECK_MASK) as usize,
            book_check: ((raw >> 40) & Self::CHECK_MASK) as u16,
            chapter_index: ((raw >> 20) & Self::FIELD_MASK) as u32,
            char_offset: (raw & Self::FIELD_MASK) as u32,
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
    fn shelf_bookmark_round_trip_and_match() {
        let bm = ShelfBookmark::new(3, "7234567890123456789", 42, 12_345).unwrap();
        assert_eq!(ShelfBookmark::unpack(bm.pack()), Some(bm));
        assert!(bm.matches(3, "7234567890123456789"));
        assert!(!bm.matches(2, "7234567890123456789"), "moved on shelf");
        assert!(!bm.matches(3, "111"), "different book at same slot");
        // Extremes round-trip; fields clamp instead of wrapping.
        let max =
            ShelfBookmark::new(ShelfBookmark::MAX_SHELF_INDEX, "1", u32::MAX, u32::MAX).unwrap();
        assert_eq!(max.chapter_index, ShelfBookmark::MAX_FIELD);
        assert_eq!(ShelfBookmark::unpack(max.pack()), Some(max));
        assert!(ShelfBookmark::new(ShelfBookmark::MAX_SHELF_INDEX + 1, "1", 0, 0).is_none());
    }

    #[test]
    fn shelf_bookmark_rejects_old_formats() {
        assert_eq!(ShelfBookmark::unpack(0), None);
        // Version-1 Bookmark values are not shelf bookmarks.
        let v1 = Bookmark::new(7, 99).try_pack().unwrap();
        assert_eq!(ShelfBookmark::unpack(v1), None);
        // Firmware placeholder packing (book_id 0, offset only).
        assert_eq!(ShelfBookmark::unpack(4096), None);
    }

    #[test]
    fn book_id_overflow_rejected_not_truncated() {
        assert!(Bookmark::new(Bookmark::MAX_BOOK_ID, 0).try_pack().is_some());
        assert_eq!(Bookmark::new(Bookmark::MAX_BOOK_ID + 1, 0).try_pack(), None);
        assert_eq!(Bookmark::new(u32::MAX, 0).try_pack(), None);
    }
}
