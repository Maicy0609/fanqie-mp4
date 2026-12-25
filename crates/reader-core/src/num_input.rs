//! Number-only input method (简易数字输入法) for quick chapter jump from
//! the table-of-contents page: type a chapter number on a 3×4 keypad,
//! confirm, jump.
//!
//! Pure logic only — this module owns the input state machine and the
//! keypad geometry; the sim/firmware layers draw the keys and execute
//! [`NumInputOutcome::JumpToChapter`]. No external code was borrowed.
//!
//! # Input rules
//!
//! - Keys: digits `0..=9`, backspace, cancel, confirm.
//! - At most [`NumInputConfig::max_digits`] digits (default 5, clamped
//!   to `1..=9` so the value always fits a `u32`); extra digits are
//!   [`NumInputOutcome::Ignored`], never silently truncated.
//! - Leading zeros are normalised away as you type: `0` then `5`
//!   becomes `5`, and a second `0` on a lone `0` is ignored. A lone `0`
//!   confirmed is [`InvalidReason::Zero`] (there is no chapter 0), which
//!   is distinct from confirming an empty buffer
//!   ([`InvalidReason::Empty`]).
//! - Confirm validates `1..=total_chapters`. Out-of-range handling is
//!   configurable via [`OutOfRangePolicy`]: reject (default — stay in
//!   editing, buffer kept so the user can backspace and fix it) or
//!   clamp into range.
//! - [`NumInputOutcome::JumpToChapter`] carries the **1-based** chapter
//!   number as typed; the caller converts to a 0-based index (`n - 1`)
//!   into [`crate::book::Book::chapters`].
//! - Terminal outcomes (jump / cancel) clear the buffer, so reopening
//!   the keypad always starts empty. Invalid confirms keep the buffer.
//!
//! # Keypad geometry
//!
//! [`KEYPAD_KEYS`] is the shared 3×4 layout (rows `1 2 3` / `4 5 6` /
//! `7 8 9` / cancel `0` backspace) plus a full-width confirm bar below
//! it. [`layout_keypad`] turns an area rectangle into per-key rectangles
//! for drawing and hit-testing ([`key_at`]).
//!
//! Touch targets follow the panel's physical size (Maicy 2026-12-26:
//! visible area ≈73.4×49mm, 1px≈0.153mm): every key is at least
//! [`MIN_KEY_HEIGHT_PX`] (44px ≈6.7mm) tall and the confirm bar at
//! least [`CONFIRM_HEIGHT_PX`] (40px ≈6.1mm), *provided the area is
//! tall enough* — see [`keypad_min_height`]. In a too-short area the
//! keys shrink proportionally rather than overflowing the area, so
//! callers should reserve at least the minimum height (on the 320×480
//! panel the jump keypad area is 204×240px: 64×44px keys).

use alloc::string::String;

/// Minimum touch-target height for a keypad key, in pixels.
pub const MIN_KEY_HEIGHT_PX: u16 = 44;
/// Height of the full-width confirm bar below the 3×4 grid.
pub const CONFIRM_HEIGHT_PX: u16 = 40;
/// Minimum height for a table-of-contents list row, in pixels. Lives
/// here (next to the other big-touch-target constants) so the sim and
/// firmware list rendering share one number.
pub const LIST_ROW_HEIGHT_PX: u16 = 40;
/// Default gap between adjacent keys, in pixels.
pub const DEFAULT_KEY_GAP_PX: u16 = 6;
/// Default maximum number of digits (5 → up to chapter 99999).
pub const DEFAULT_MAX_DIGITS: u8 = 5;
/// Hard cap on digits: 9 digits always fit a `u32`, 10 might not.
pub const MAX_DIGITS_CAP: u8 = 9;

/// One keypad key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// Digit `0..=9`. Values above 9 are ignored by the state machine.
    Digit(u8),
    Backspace,
    Cancel,
    Confirm,
}

/// The shared 3×4 key grid, row-major. The confirm bar is separate
/// (see [`layout_keypad`]) so it can span the full width.
pub const KEYPAD_KEYS: [[Key; 3]; 4] = [
    [Key::Digit(1), Key::Digit(2), Key::Digit(3)],
    [Key::Digit(4), Key::Digit(5), Key::Digit(6)],
    [Key::Digit(7), Key::Digit(8), Key::Digit(9)],
    [Key::Cancel, Key::Digit(0), Key::Backspace],
];

/// What confirming an out-of-range chapter number does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutOfRangePolicy {
    /// Return [`NumInputOutcome::Invalid`] and stay in editing with the
    /// buffer intact, so the user can correct the number. Default:
    /// jumping somewhere the user did not type is surprising.
    #[default]
    Reject,
    /// Clamp into `1..=total_chapters` and jump there (`0` → chapter 1,
    /// too-large → last chapter). With zero chapters there is nothing
    /// to clamp to, so confirm is still invalid.
    Clamp,
}

/// Input-method configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumInputConfig {
    /// Maximum digits accepted; clamped to `1..=9` when used.
    pub max_digits: u8,
    /// Total chapter count; valid input is `1..=total_chapters`.
    /// `0` (empty book) makes every confirm invalid.
    pub total_chapters: u32,
    pub out_of_range: OutOfRangePolicy,
}

impl NumInputConfig {
    pub fn new(total_chapters: u32) -> Self {
        Self {
            max_digits: DEFAULT_MAX_DIGITS,
            total_chapters,
            out_of_range: OutOfRangePolicy::default(),
        }
    }

    fn normalized_max_digits(&self) -> usize {
        usize::from(self.max_digits.clamp(1, MAX_DIGITS_CAP))
    }
}

/// Why a confirm was rejected. The buffer is kept for correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidReason {
    /// Confirm with nothing typed.
    Empty,
    /// Confirm with `0` (chapters are 1-based).
    Zero,
    /// Value outside `1..=total` under [`OutOfRangePolicy::Reject`]
    /// (or any value when the book has zero chapters).
    OutOfRange { value: u32, total: u32 },
}

/// Result of feeding one [`Key`] to [`NumInput::press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumInputOutcome {
    /// Buffer changed; redraw the input display.
    Editing,
    /// Key had no effect (digit past the length limit, backspace on an
    /// empty buffer, redundant leading zero, digit value above 9).
    Ignored,
    /// Confirmed: jump to this **1-based** chapter number.
    JumpToChapter(u32),
    /// Cancelled; buffer cleared.
    Cancelled,
    /// Confirm rejected; still editing, buffer kept.
    Invalid(InvalidReason),
}

/// The number-only input state machine. The buffer is a fixed array —
/// no allocation while typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumInput {
    config: NumInputConfig,
    digits: [u8; MAX_DIGITS_CAP as usize],
    len: usize,
}

impl NumInput {
    pub fn new(config: NumInputConfig) -> Self {
        Self {
            config,
            digits: [0; MAX_DIGITS_CAP as usize],
            len: 0,
        }
    }

    /// Convenience constructor with default digit limit / policy.
    pub fn for_chapters(total_chapters: u32) -> Self {
        Self::new(NumInputConfig::new(total_chapters))
    }

    pub fn config(&self) -> &NumInputConfig {
        &self.config
    }

    /// Update the chapter count (e.g. a different book was opened).
    /// The buffer is cleared: a half-typed number for another book is
    /// meaningless.
    pub fn set_total_chapters(&mut self, total_chapters: u32) {
        self.config.total_chapters = total_chapters;
        self.clear();
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of digits currently typed.
    pub fn len(&self) -> usize {
        self.len
    }

    /// The typed digits, most significant first (no leading zeros
    /// except a lone `0`).
    pub fn digits(&self) -> &[u8] {
        &self.digits[..self.len]
    }

    /// Display text for the input box (`""` when empty — the caller
    /// decides on a placeholder such as `输入章节号`).
    pub fn text(&self) -> String {
        self.digits().iter().map(|d| char::from(b'0' + d)).collect()
    }

    /// Current numeric value, or `None` when empty.
    pub fn value(&self) -> Option<u32> {
        if self.len == 0 {
            return None;
        }
        Some(
            self.digits()
                .iter()
                .fold(0u32, |acc, &d| acc * 10 + u32::from(d)),
        )
    }

    /// Feed one key press.
    pub fn press(&mut self, key: Key) -> NumInputOutcome {
        match key {
            Key::Digit(d) => self.press_digit(d),
            Key::Backspace => {
                if self.len == 0 {
                    NumInputOutcome::Ignored
                } else {
                    self.len -= 1;
                    NumInputOutcome::Editing
                }
            }
            Key::Cancel => {
                self.clear();
                NumInputOutcome::Cancelled
            }
            Key::Confirm => self.confirm(),
        }
    }

    fn press_digit(&mut self, d: u8) -> NumInputOutcome {
        if d > 9 {
            return NumInputOutcome::Ignored;
        }
        // Leading-zero normalisation: a lone "0" is replaced by the
        // next non-zero digit and swallows further zeros.
        if self.len == 1 && self.digits[0] == 0 {
            if d == 0 {
                return NumInputOutcome::Ignored;
            }
            self.digits[0] = d;
            return NumInputOutcome::Editing;
        }
        if self.len >= self.config.normalized_max_digits() {
            return NumInputOutcome::Ignored;
        }
        self.digits[self.len] = d;
        self.len += 1;
        NumInputOutcome::Editing
    }

    fn confirm(&mut self) -> NumInputOutcome {
        let Some(value) = self.value() else {
            return NumInputOutcome::Invalid(InvalidReason::Empty);
        };
        let total = self.config.total_chapters;
        if total == 0 {
            return NumInputOutcome::Invalid(InvalidReason::OutOfRange { value, total });
        }
        if (1..=total).contains(&value) {
            self.clear();
            return NumInputOutcome::JumpToChapter(value);
        }
        match self.config.out_of_range {
            OutOfRangePolicy::Reject => {
                if value == 0 {
                    NumInputOutcome::Invalid(InvalidReason::Zero)
                } else {
                    NumInputOutcome::Invalid(InvalidReason::OutOfRange { value, total })
                }
            }
            OutOfRangePolicy::Clamp => {
                let clamped = value.clamp(1, total);
                self.clear();
                NumInputOutcome::JumpToChapter(clamped)
            }
        }
    }
}

/// An axis-aligned pixel rectangle (drawing area / key bounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    /// Right edge (exclusive), saturating.
    pub fn right(&self) -> u16 {
        self.x.saturating_add(self.w)
    }

    /// Bottom edge (exclusive), saturating.
    pub fn bottom(&self) -> u16 {
        self.y.saturating_add(self.h)
    }

    /// Hit test: `x`/`y` inside the rectangle (edges: left/top
    /// inclusive, right/bottom exclusive, so adjacent keys never both
    /// claim a point; gaps between keys claim nothing).
    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// A key plus where to draw / hit-test it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRect {
    pub key: Key,
    pub rect: Rect,
}

/// Computed keypad geometry: the 12 grid keys (row-major, matching
/// [`KEYPAD_KEYS`]) and the full-width confirm bar below them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeypadLayout {
    pub keys: [KeyRect; 12],
    pub confirm: KeyRect,
}

impl KeypadLayout {
    /// All 13 key rectangles (grid keys then confirm), for drawing.
    pub fn iter(&self) -> impl Iterator<Item = &KeyRect> {
        self.keys.iter().chain(core::iter::once(&self.confirm))
    }
}

/// Minimum area height that keeps every key ≥ [`MIN_KEY_HEIGHT_PX`]
/// and the confirm bar at [`CONFIRM_HEIGHT_PX`] with `gap_px` spacing:
/// `4·44 + 40 + 4·gap` (four gaps: three between rows, one above the
/// confirm bar).
pub fn keypad_min_height(gap_px: u16) -> u16 {
    (4 * MIN_KEY_HEIGHT_PX + CONFIRM_HEIGHT_PX).saturating_add(gap_px.saturating_mul(4))
}

/// Lay out the keypad inside `area` with `gap_px` between keys.
///
/// The confirm bar gets [`CONFIRM_HEIGHT_PX`] (or less only if the area
/// cannot even hold the gaps plus a sliver of grid); the remaining
/// height is split evenly over the 4 rows and the width over the 3
/// columns, with remainder pixels going to the first rows/columns so
/// the grid fills the area exactly. Keys stay inside `area` and never
/// overlap, for any area — but key height only reaches
/// [`MIN_KEY_HEIGHT_PX`] when `area.h >= keypad_min_height(gap_px)`.
pub fn layout_keypad(area: Rect, gap_px: u16) -> KeypadLayout {
    let area_w = u32::from(area.w);
    let area_h = u32::from(area.h);
    // Clamp the gap so even a degenerate area keeps keys inside it.
    let gap_x = u32::from(gap_px).min(area_w / 2);
    let gap_y = u32::from(gap_px).min(area_h / 4);

    // Horizontal: 3 columns, 2 gaps.
    let cols = split_evenly(area_w - gap_x * 2, 3);
    // Vertical: 4 rows + confirm bar, 4 gaps. Reserve the confirm bar
    // first, but never so much that the grid vanishes entirely.
    let after_gaps = area_h - gap_y * 4;
    let confirm_h = u32::from(CONFIRM_HEIGHT_PX).min(after_gaps.saturating_sub(4));
    let rows = split_evenly(after_gaps - confirm_h, 4);

    let mut keys = [KeyRect {
        key: Key::Digit(0),
        rect: Rect::default(),
    }; 12];
    let mut y = u32::from(area.y);
    for (r, row_keys) in KEYPAD_KEYS.iter().enumerate() {
        let mut x = u32::from(area.x);
        for (c, &key) in row_keys.iter().enumerate() {
            keys[r * 3 + c] = KeyRect {
                key,
                rect: Rect::new(
                    clamp_u16(x),
                    clamp_u16(y),
                    clamp_u16(cols[c]),
                    clamp_u16(rows[r]),
                ),
            };
            x += cols[c] + gap_x;
        }
        y += rows[r] + gap_y;
    }
    let confirm = KeyRect {
        key: Key::Confirm,
        rect: Rect::new(area.x, clamp_u16(y), area.w, clamp_u16(confirm_h)),
    };
    KeypadLayout { keys, confirm }
}

/// Which key (if any) contains point `x, y` — the touch hit test.
/// Points in the gaps between keys return `None`.
pub fn key_at(layout: &KeypadLayout, x: u16, y: u16) -> Option<Key> {
    layout
        .iter()
        .find(|kr| kr.rect.contains(x, y))
        .map(|kr| kr.key)
}

/// Split `total` into `n` parts differing by at most 1; the remainder
/// goes to the first parts so the sum is exactly `total`.
fn split_evenly(total: u32, n: u32) -> [u32; 4] {
    let mut parts = [0u32; 4];
    if n == 0 {
        return parts;
    }
    let base = total / n;
    let rem = total % n;
    for (i, part) in parts.iter_mut().enumerate().take(n as usize) {
        *part = base + u32::from((i as u32) < rem);
    }
    parts
}

fn clamp_u16(v: u32) -> u16 {
    v.min(u32::from(u16::MAX)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn type_digits(input: &mut NumInput, digits: &[u8]) -> NumInputOutcome {
        let mut last = NumInputOutcome::Ignored;
        for &d in digits {
            last = input.press(Key::Digit(d));
        }
        last
    }

    #[test]
    fn type_and_confirm_jumps_one_based() {
        let mut input = NumInput::for_chapters(500);
        assert_eq!(
            type_digits(&mut input, &[1, 2, 3]),
            NumInputOutcome::Editing
        );
        assert_eq!(input.text(), "123");
        assert_eq!(input.value(), Some(123));
        assert_eq!(input.digits(), &[1, 2, 3]);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::JumpToChapter(123)
        );
        // Terminal outcome clears the buffer for the next open.
        assert!(input.is_empty());
        assert_eq!(input.value(), None);
    }

    #[test]
    fn boundaries_first_and_last_chapter() {
        let mut input = NumInput::for_chapters(42);
        type_digits(&mut input, &[1]);
        assert_eq!(input.press(Key::Confirm), NumInputOutcome::JumpToChapter(1));
        type_digits(&mut input, &[4, 2]);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::JumpToChapter(42)
        );
    }

    #[test]
    fn empty_and_zero_confirm_invalid() {
        let mut input = NumInput::for_chapters(100);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::Invalid(InvalidReason::Empty)
        );
        type_digits(&mut input, &[0]);
        assert_eq!(input.text(), "0");
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::Invalid(InvalidReason::Zero)
        );
        // Buffer kept after invalid confirm: backspace then type works.
        assert_eq!(input.press(Key::Backspace), NumInputOutcome::Editing);
        type_digits(&mut input, &[7]);
        assert_eq!(input.press(Key::Confirm), NumInputOutcome::JumpToChapter(7));
    }

    #[test]
    fn leading_zeros_normalised() {
        let mut input = NumInput::for_chapters(100);
        type_digits(&mut input, &[0, 0, 0]);
        assert_eq!(input.text(), "0");
        assert_eq!(input.len(), 1);
        assert_eq!(input.press(Key::Digit(5)), NumInputOutcome::Editing);
        assert_eq!(input.text(), "5");
        type_digits(&mut input, &[0]);
        assert_eq!(input.text(), "50");
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::JumpToChapter(50)
        );
        // "007" from scratch is chapter 7.
        type_digits(&mut input, &[0, 0, 7]);
        assert_eq!(input.text(), "7");
    }

    #[test]
    fn max_digits_enforced_default_and_custom() {
        let mut input = NumInput::for_chapters(999_999);
        assert_eq!(
            type_digits(&mut input, &[1, 2, 3, 4, 5]),
            NumInputOutcome::Editing
        );
        assert_eq!(input.press(Key::Digit(6)), NumInputOutcome::Ignored);
        assert_eq!(input.text(), "12345");

        let config = NumInputConfig {
            max_digits: 3,
            ..NumInputConfig::new(999)
        };
        let mut input = NumInput::new(config);
        type_digits(&mut input, &[9, 8, 7]);
        assert_eq!(input.press(Key::Digit(6)), NumInputOutcome::Ignored);
        assert_eq!(input.text(), "987");

        // Degenerate configs clamp instead of breaking: 0 -> 1 digit,
        // 200 -> 9 digits (u32-safe).
        let config = NumInputConfig {
            max_digits: 0,
            ..NumInputConfig::new(9)
        };
        let mut input = NumInput::new(config);
        type_digits(&mut input, &[3]);
        assert_eq!(input.press(Key::Digit(4)), NumInputOutcome::Ignored);
        let config = NumInputConfig {
            max_digits: 200,
            ..NumInputConfig::new(u32::MAX)
        };
        let mut input = NumInput::new(config);
        type_digits(&mut input, &[9; 9]);
        assert_eq!(input.press(Key::Digit(9)), NumInputOutcome::Ignored);
        assert_eq!(input.value(), Some(999_999_999));
    }

    #[test]
    fn backspace_and_cancel() {
        let mut input = NumInput::for_chapters(100);
        assert_eq!(input.press(Key::Backspace), NumInputOutcome::Ignored);
        type_digits(&mut input, &[1, 2, 3]);
        assert_eq!(input.press(Key::Backspace), NumInputOutcome::Editing);
        assert_eq!(input.text(), "12");
        assert_eq!(input.press(Key::Cancel), NumInputOutcome::Cancelled);
        assert!(input.is_empty());
        // Cancel on empty still reports Cancelled (close the keypad).
        assert_eq!(input.press(Key::Cancel), NumInputOutcome::Cancelled);
    }

    #[test]
    fn invalid_digit_value_ignored() {
        let mut input = NumInput::for_chapters(100);
        assert_eq!(input.press(Key::Digit(10)), NumInputOutcome::Ignored);
        assert_eq!(input.press(Key::Digit(255)), NumInputOutcome::Ignored);
        assert!(input.is_empty());
    }

    #[test]
    fn out_of_range_rejected_by_default_buffer_kept() {
        let mut input = NumInput::for_chapters(300);
        type_digits(&mut input, &[3, 0, 1]);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::Invalid(InvalidReason::OutOfRange {
                value: 301,
                total: 300
            })
        );
        // Still editing with the same buffer; fix by backspacing.
        assert_eq!(input.text(), "301");
        input.press(Key::Backspace);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::JumpToChapter(30)
        );
    }

    #[test]
    fn out_of_range_clamped_when_configured() {
        let config = NumInputConfig {
            out_of_range: OutOfRangePolicy::Clamp,
            ..NumInputConfig::new(300)
        };
        let mut input = NumInput::new(config);
        type_digits(&mut input, &[9, 9, 9]);
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::JumpToChapter(300)
        );
        type_digits(&mut input, &[0]);
        assert_eq!(input.press(Key::Confirm), NumInputOutcome::JumpToChapter(1));
        // Empty is still invalid even under Clamp.
        assert_eq!(
            input.press(Key::Confirm),
            NumInputOutcome::Invalid(InvalidReason::Empty)
        );
    }

    #[test]
    fn zero_chapters_everything_invalid() {
        for policy in [OutOfRangePolicy::Reject, OutOfRangePolicy::Clamp] {
            let config = NumInputConfig {
                out_of_range: policy,
                ..NumInputConfig::new(0)
            };
            let mut input = NumInput::new(config);
            type_digits(&mut input, &[1]);
            assert_eq!(
                input.press(Key::Confirm),
                NumInputOutcome::Invalid(InvalidReason::OutOfRange { value: 1, total: 0 })
            );
        }
    }

    #[test]
    fn set_total_chapters_clears_buffer() {
        let mut input = NumInput::for_chapters(100);
        type_digits(&mut input, &[5, 0]);
        input.set_total_chapters(10);
        assert!(input.is_empty());
        type_digits(&mut input, &[5, 0]);
        assert!(matches!(
            input.press(Key::Confirm),
            NumInputOutcome::Invalid(InvalidReason::OutOfRange { .. })
        ));
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
    }

    #[test]
    fn keypad_layout_big_keys_on_panel() {
        // Real jump-keypad area on the 320x480 panel: centred
        // 204x240px, default 6px gaps → 64x44px keys.
        let area = Rect::new(58, 104, 204, 240);
        let layout = layout_keypad(area, DEFAULT_KEY_GAP_PX);
        let rects: Vec<KeyRect> = layout.iter().copied().collect();
        assert_eq!(rects.len(), 13);
        for kr in &rects {
            assert!(
                kr.rect.h >= CONFIRM_HEIGHT_PX,
                "{:?} key height {} < {MIN_KEY_HEIGHT_PX}",
                kr.key,
                kr.rect.h
            );
            // Inside the area.
            assert!(kr.rect.x >= area.x && kr.rect.right() <= area.right());
            assert!(kr.rect.y >= area.y && kr.rect.bottom() <= area.bottom());
        }
        assert_eq!(layout.confirm.key, Key::Confirm);
        assert_eq!(layout.confirm.rect.h, CONFIRM_HEIGHT_PX);
        assert_eq!(layout.confirm.rect.w, 204);
        // (240 - 40 - 4*6) / 4 = 44px rows, (204 - 2*6) / 3 = 64px cols.
        assert!(layout
            .keys
            .iter()
            .all(|kr| kr.rect.h == 44 && kr.rect.w == 64));
        // No overlaps, and horizontal neighbours are a full gap apart.
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                assert!(!overlaps(rects[i].rect, rects[j].rect), "{i} vs {j}");
            }
        }
        let first_row = &layout.keys[0..3];
        assert_eq!(
            first_row[1].rect.x - first_row[0].rect.right(),
            DEFAULT_KEY_GAP_PX
        );
        assert_eq!(
            first_row[2].rect.x - first_row[1].rect.right(),
            DEFAULT_KEY_GAP_PX
        );
        // Grid order matches KEYPAD_KEYS.
        for (i, kr) in layout.keys.iter().enumerate() {
            assert_eq!(kr.key, KEYPAD_KEYS[i / 3][i % 3]);
        }
    }

    #[test]
    fn keypad_min_height_guarantees_44px_keys() {
        let gap = DEFAULT_KEY_GAP_PX;
        let min_h = keypad_min_height(gap);
        assert_eq!(min_h, 4 * 44 + 40 + 4 * 6);
        let layout = layout_keypad(Rect::new(0, 0, 320, min_h), gap);
        assert!(layout.keys.iter().all(|kr| kr.rect.h >= MIN_KEY_HEIGHT_PX));
        assert_eq!(layout.confirm.rect.h, CONFIRM_HEIGHT_PX);
        assert_eq!(layout.confirm.rect.bottom(), min_h);
    }

    #[test]
    fn keypad_layout_fills_area_and_hit_tests() {
        // Odd sizes: remainder pixels distributed, grid fills exactly.
        let area = Rect::new(10, 20, 301, 361);
        let layout = layout_keypad(area, 8);
        assert_eq!(layout.keys[2].rect.right(), area.right());
        assert_eq!(layout.confirm.rect.bottom(), area.bottom());
        assert_eq!(layout.confirm.rect.x, area.x);
        // Centre of each key hit-tests to that key.
        for kr in layout.iter() {
            let cx = kr.rect.x + kr.rect.w / 2;
            let cy = kr.rect.y + kr.rect.h / 2;
            assert_eq!(key_at(&layout, cx, cy), Some(kr.key), "{:?}", kr.key);
        }
        // A point in the horizontal gap hits nothing.
        let gap_x = layout.keys[0].rect.right() + 1;
        let row_y = layout.keys[0].rect.y + 1;
        assert_eq!(key_at(&layout, gap_x, row_y), None);
        // Outside the area hits nothing.
        assert_eq!(key_at(&layout, 0, 0), None);
    }

    #[test]
    fn keypad_layout_degenerate_area_does_not_panic() {
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 10, 10),
            Rect::new(300, 460, 20, 20),
            Rect::new(0, 0, 320, 100),
        ] {
            let layout = layout_keypad(area, DEFAULT_KEY_GAP_PX);
            for kr in layout.iter() {
                assert!(kr.rect.x >= area.x && kr.rect.right() <= area.right());
                assert!(kr.rect.y >= area.y && kr.rect.bottom() <= area.bottom());
            }
        }
        // Huge gap is clamped to the area instead of overflowing.
        let layout = layout_keypad(Rect::new(0, 0, 320, 480), u16::MAX);
        assert_eq!(layout.confirm.rect.bottom(), 480);
    }
}
