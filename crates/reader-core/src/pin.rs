//! Lock-screen PIN (锁屏 PIN): fixed 4-digit code, keypad entry,
//! escalating cool-down lockout, and PIN set/change/clear flow.
//!
//! Pure logic only — drawing, NVS storage and the clock live in the
//! firmware/sim layers. This module decides *what happens* for each
//! key press and hands back outcomes to render. No external code was
//! borrowed; the hash below is written from the public FNV-1a
//! definition.
//!
//! # Default policy: no PIN
//!
//! Out of the box there is **no PIN**: [`PinGate::disabled`] (or a
//! missing credential in NVS) means the lock screen is skipped and
//! boot goes straight to the home screen (see
//! [`crate::nav::Nav::boot`]). The lock screen only appears after the
//! user sets a PIN in settings ([`PinSetup`]) and the firmware
//! persists the resulting [`PinCredential`] plus
//! `settings.pin_enabled = true` (see [`crate::settings`]).
//!
//! # Entry UX (design choice)
//!
//! Fixed length [`PIN_LEN`] = 4, **auto-submit on the 4th digit** —
//! there is no confirm key on the lock screen. Keys reuse
//! [`crate::num_input::Key`] and the shared 3×4 keypad geometry
//! ([`crate::num_input::layout_keypad`]); the firmware simply does
//! not draw (or ignores) the confirm bar, and [`Key::Confirm`] is
//! [`PinOutcome::Ignored`] here. Leading zeros are significant
//! (`0123` ≠ `123` — the latter is not even a complete PIN), unlike
//! chapter-number entry. The buffer is never exposed as text, only
//! [`PinGate::entered`] (dot count for `●●○○` rendering).
//!
//! # Storage: hash only, not cryptography
//!
//! Only a hash is stored, never the digits. The hash is FNV-1a/64
//! over a domain separator plus the digit values, finished with a
//! splitmix-style avalanche, truncated to 60 bits to fit the
//! versioned `u64` packing (see [`PinCredential`]). This is
//! **deliberately not cryptographic**: a 4-digit PIN has only 10 000
//! possibilities, so no hash can resist offline brute force — the
//! point is only to keep casual eyes out （防随手翻） and to avoid the
//! PIN sitting in NVS as plaintext. Maicy's call: 「一个 mp4 谁破解」.
//!
//! # Cool-down lockout (iPhone-style, capped)
//!
//! Consecutive failures escalate ([`cooldown_ms_for_failures`]):
//!
//! | consecutive failures | lockout |
//! | --- | --- |
//! | 1–2 | none |
//! | 3 | 1 min |
//! | 4 | 5 min |
//! | 5+ | 10 min (cap, never longer) |
//!
//! During cool-down the keypad is disabled: every key returns
//! [`PinOutcome::LockedOut`] with the remaining time for the UI
//! countdown, the buffer stays empty and the failure count does not
//! move. A correct PIN clears the failure count and any lockout.
//! After a cool-down expires the count is *kept*, so the next wrong
//! PIN escalates to the next rung instead of restarting the ladder.
//!
//! # Clock injection and persistence (restart cannot bypass)
//!
//! Time is injected: every press takes `now_ms` from a monotonic
//! clock owned by the caller, which keeps this module testable and
//! clock-source agnostic. There is no reliable RTC on the device, so
//! the firmware clock is *accumulated powered-on time* (or plain
//! uptime within a boot — see below). Consequences, by design:
//!
//! - Powered-off / deep-sleep time does **not** count down the
//!   cool-down; only powered-on time does.
//! - The failure count and remaining cool-down persist via
//!   [`LockoutState::pack`] into one NVS `u64` (firmware's job), so
//!   rebooting cannot reset the ladder.
//! - The persisted form stores *remaining* milliseconds, not a
//!   deadline, so it survives the clock domain resetting at reboot:
//!   [`PinGate::restore`] re-anchors the remainder at the new
//!   `now_ms`. If the firmware only persists at the moment of
//!   failure, a reboot restarts that rung's full duration (never a
//!   bypass, at most 10 min from boot); persisting
//!   [`PinGate::lockout_state`] periodically (e.g. on a 1 s UI tick
//!   while locked, and before deep sleep) makes the countdown resume
//!   where it left off instead.
//! - `now_ms` must be monotonic within a boot; a backwards jump is
//!   clamped so the displayed remainder never exceeds the 10 min cap.

use crate::num_input::Key;

/// Fixed PIN length in digits.
pub const PIN_LEN: usize = 4;
/// Failures before the first cool-down kicks in.
pub const LOCKOUT_THRESHOLD: u8 = 3;
/// First-rung cool-down (3rd failure): 1 minute.
pub const COOLDOWN_FIRST_MS: u64 = 60_000;
/// Second-rung cool-down (4th failure): 5 minutes.
pub const COOLDOWN_SECOND_MS: u64 = 300_000;
/// Cool-down cap (5th failure and beyond): 10 minutes, never more.
pub const COOLDOWN_MAX_MS: u64 = 600_000;

/// Cool-down imposed *by* the `failures`-th consecutive failure
/// (0 = no lockout). Ladder: 3→1 min, 4→5 min, 5+→10 min cap.
pub fn cooldown_ms_for_failures(failures: u8) -> u64 {
    match failures {
        0..=2 => 0,
        3 => COOLDOWN_FIRST_MS,
        4 => COOLDOWN_SECOND_MS,
        _ => COOLDOWN_MAX_MS,
    }
}

/// FNV-1a/64 over a domain separator and the digit values, with a
/// splitmix64-style avalanche finaliser. Not cryptographic — see the
/// module docs. Returns the low 60 bits (the packed form's payload).
fn hash_pin_digits(digits: &[u8; PIN_LEN]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &byte in b"fanqie-mp4 pin v1\0".iter().chain(digits.iter()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    // Avalanche so similar PINs (1234 vs 1235) land far apart and the
    // truncated 60 bits are well mixed.
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    hash & ((1u64 << 60) - 1)
}

/// The stored form of a PIN: a 60-bit hash, no plaintext.
///
/// # Packing (version 1)
///
/// ```text
///  63        60 59                                          0
/// ┌────────────┬──────────────────────────────────────────────┐
/// │ version(4) │                 hash (60)                    │
/// └────────────┴──────────────────────────────────────────────┘
/// ```
///
/// Version 0 is never produced, so raw `0` unambiguously means "no
/// PIN set" (missing NVS key / first boot) and
/// [`PinCredential::unpack`] rejects it — matching the default
/// no-PIN policy. The firmware stores the packed `u64` in one NVS
/// key, like the bookmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PinCredential {
    hash: u64, // low 60 bits
}

impl PinCredential {
    /// Current packing version, bits 63..=60.
    pub const VERSION: u64 = 1;

    /// Build from 4 digit values (`0..=9` each). `None` if any digit
    /// is out of range. Any 4 digits are accepted, including `0000`
    /// and `1234` — weak-PIN warnings are a UI choice, not enforced
    /// here.
    pub fn from_digits(digits: [u8; PIN_LEN]) -> Option<Self> {
        if digits.iter().any(|&d| d > 9) {
            return None;
        }
        Some(Self {
            hash: hash_pin_digits(&digits),
        })
    }

    /// Does `digits` match this credential? Compares hashes with an
    /// xor-fold (no early exit on the first differing byte — cheap
    /// hygiene, not a real side-channel defence on this hardware).
    pub fn verify(&self, digits: &[u8; PIN_LEN]) -> bool {
        if digits.iter().any(|&d| d > 9) {
            return false;
        }
        let diff = self.hash ^ hash_pin_digits(digits);
        diff == 0
    }

    /// Pack into one `u64` for a single NVS key. Never `0`.
    pub fn pack(&self) -> u64 {
        (Self::VERSION << 60) | self.hash
    }

    /// Unpack a raw NVS value. `None` for `0` (no PIN set) and for
    /// unknown versions — the firmware then treats the PIN as unset
    /// (lock screen skipped) rather than locking the user out with a
    /// credential nobody can satisfy.
    pub fn unpack(raw: u64) -> Option<Self> {
        if raw >> 60 != Self::VERSION {
            return None;
        }
        Some(Self {
            hash: raw & ((1u64 << 60) - 1),
        })
    }
}

/// Persistable cool-down state: consecutive failure count plus the
/// cool-down time still remaining when saved.
///
/// # Packing (version 1)
///
/// ```text
///  63        60 59        52 51        32 31                 0
/// ┌────────────┬────────────┬────────────┬────────────────────┐
/// │ version(4) │ failures(8)│ reserved   │ remaining_ms (32)  │
/// └────────────┴────────────┴────────────┴────────────────────┘
/// ```
///
/// Raw `0` means "clean slate" (no failures, no lockout) and unpacks
/// to [`LockoutState::default`]. Reserved bits are written as 0 and
/// ignored on unpack (forward compatibility within the version).
/// `remaining_ms` is clamped to [`COOLDOWN_MAX_MS`] on unpack, so a
/// corrupt value can never lock the device for longer than the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LockoutState {
    /// Consecutive wrong PINs since the last success (saturates).
    pub failures: u8,
    /// Cool-down milliseconds remaining at save time.
    pub remaining_ms: u32,
}

impl LockoutState {
    /// Current packing version, bits 63..=60.
    pub const VERSION: u64 = 1;

    /// Pack into one `u64` for a single NVS key. A clean slate packs
    /// to `0` (the firmware may also just delete the key).
    pub fn pack(&self) -> u64 {
        if self.failures == 0 && self.remaining_ms == 0 {
            return 0;
        }
        (Self::VERSION << 60)
            | (u64::from(self.failures) << 52)
            | u64::from(self.remaining_ms.min(COOLDOWN_MAX_MS as u32))
    }

    /// Unpack a raw NVS value. `0` is the clean slate; unknown
    /// versions also fall back to the clean slate (a future format
    /// must not brick the lock screen on old firmware — the failure
    /// ladder simply restarts, and the PIN itself still protects).
    pub fn unpack(raw: u64) -> Self {
        if raw == 0 || raw >> 60 != Self::VERSION {
            return Self::default();
        }
        Self {
            failures: ((raw >> 52) & 0xFF) as u8,
            remaining_ms: ((raw & 0xFFFF_FFFF) as u32).min(COOLDOWN_MAX_MS as u32),
        }
    }
}

/// Result of feeding one [`Key`] to [`PinGate::press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinOutcome {
    /// Buffer changed; redraw the dots ([`PinGate::entered`]).
    Editing,
    /// Key had no effect (confirm key, backspace/cancel on an empty
    /// buffer, digit value above 9).
    Ignored,
    /// Correct PIN (or no PIN set): leave the lock screen. Failure
    /// count and lockout are cleared — persist the clean
    /// [`LockoutState`].
    Unlock,
    /// Wrong PIN: shake the dots and clear them (buffer already
    /// cleared). `cooldown_ms` is the lockout this failure imposed
    /// (0 for the first two failures). Persist
    /// [`PinGate::lockout_state`] now — this is what makes reboot
    /// unable to bypass the ladder.
    ShakeAndClear { failures: u8, cooldown_ms: u64 },
    /// Cool-down in progress: keypad disabled, key rejected, buffer
    /// and failure count untouched. `remaining_ms` feeds the UI
    /// countdown.
    LockedOut { remaining_ms: u64 },
}

/// The lock-screen state machine. Construct with
/// [`PinGate::new`] (PIN set), [`PinGate::restore`] (PIN set plus
/// persisted lockout), or [`PinGate::disabled`] (default: no PIN).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinGate {
    credential: Option<PinCredential>,
    digits: [u8; PIN_LEN],
    len: usize,
    failures: u8,
    /// Deadline in the caller's monotonic `now_ms` domain, if a
    /// cool-down is (or was) running. Kept after expiry so the
    /// failure ladder position is obvious; expiry is `now >= until`.
    locked_until_ms: Option<u64>,
}

impl PinGate {
    /// Gate for a set PIN, clean failure history.
    pub fn new(credential: PinCredential) -> Self {
        Self {
            credential: Some(credential),
            digits: [0; PIN_LEN],
            len: 0,
            failures: 0,
            locked_until_ms: None,
        }
    }

    /// No PIN set (the default): the lock screen is skipped entirely.
    /// Defensive: if the firmware shows it anyway, any key press
    /// returns [`PinOutcome::Unlock`] — never trap the user behind a
    /// PIN that does not exist.
    pub fn disabled() -> Self {
        Self {
            credential: None,
            digits: [0; PIN_LEN],
            len: 0,
            failures: 0,
            locked_until_ms: None,
        }
    }

    /// Rebuild after boot from the persisted credential and lockout
    /// state, re-anchoring the remaining cool-down at `now_ms` (the
    /// clock domain may have reset across the reboot; powered-off
    /// time does not count down — see module docs).
    pub fn restore(credential: PinCredential, state: LockoutState, now_ms: u64) -> Self {
        let locked_until_ms = if state.remaining_ms > 0 {
            Some(now_ms.saturating_add(u64::from(state.remaining_ms)))
        } else {
            None
        };
        Self {
            credential: Some(credential),
            digits: [0; PIN_LEN],
            len: 0,
            failures: state.failures,
            locked_until_ms,
        }
    }

    /// Is a PIN set at all? `false` → skip the lock screen.
    pub fn is_enabled(&self) -> bool {
        self.credential.is_some()
    }

    /// Digits typed so far (`0..=PIN_LEN`), for dot rendering. The
    /// digits themselves are deliberately not exposed.
    pub fn entered(&self) -> usize {
        self.len
    }

    /// Consecutive failures since the last success.
    pub fn failures(&self) -> u8 {
        self.failures
    }

    /// Cool-down time left at `now_ms` (0 = not locked). Clamped to
    /// [`COOLDOWN_MAX_MS`] so a backwards clock jump cannot display
    /// (or impose) more than the cap.
    pub fn remaining_lockout_ms(&self, now_ms: u64) -> u64 {
        match self.locked_until_ms {
            Some(until) => until.saturating_sub(now_ms).min(COOLDOWN_MAX_MS),
            None => 0,
        }
    }

    pub fn is_locked(&self, now_ms: u64) -> bool {
        self.remaining_lockout_ms(now_ms) > 0
    }

    /// Snapshot for NVS persistence at `now_ms`. Persist after every
    /// [`PinOutcome::ShakeAndClear`] / [`PinOutcome::Unlock`], and
    /// periodically while locked if the countdown should resume
    /// mid-rung after a reboot (module docs).
    pub fn lockout_state(&self, now_ms: u64) -> LockoutState {
        LockoutState {
            failures: self.failures,
            remaining_ms: self.remaining_lockout_ms(now_ms) as u32,
        }
    }

    fn clear_buffer(&mut self) {
        self.digits = [0; PIN_LEN];
        self.len = 0;
    }

    /// Feed one key press at monotonic time `now_ms`. The 4th digit
    /// auto-submits; there is no confirm step.
    pub fn press(&mut self, key: Key, now_ms: u64) -> PinOutcome {
        let Some(credential) = self.credential else {
            return PinOutcome::Unlock;
        };
        let remaining = self.remaining_lockout_ms(now_ms);
        if remaining > 0 {
            return PinOutcome::LockedOut {
                remaining_ms: remaining,
            };
        }
        match key {
            Key::Digit(d) => {
                if d > 9 {
                    return PinOutcome::Ignored;
                }
                self.digits[self.len] = d;
                self.len += 1;
                if self.len < PIN_LEN {
                    return PinOutcome::Editing;
                }
                let attempt = self.digits;
                self.clear_buffer();
                if credential.verify(&attempt) {
                    self.failures = 0;
                    self.locked_until_ms = None;
                    PinOutcome::Unlock
                } else {
                    self.failures = self.failures.saturating_add(1);
                    let cooldown_ms = cooldown_ms_for_failures(self.failures);
                    if cooldown_ms > 0 {
                        self.locked_until_ms = Some(now_ms.saturating_add(cooldown_ms));
                    }
                    PinOutcome::ShakeAndClear {
                        failures: self.failures,
                        cooldown_ms,
                    }
                }
            }
            Key::Backspace => {
                if self.len == 0 {
                    PinOutcome::Ignored
                } else {
                    self.len -= 1;
                    self.digits[self.len] = 0;
                    PinOutcome::Editing
                }
            }
            Key::Cancel => {
                if self.len == 0 {
                    PinOutcome::Ignored
                } else {
                    self.clear_buffer();
                    PinOutcome::Editing
                }
            }
            // No confirm key on the lock screen: the 4th digit submits.
            Key::Confirm => PinOutcome::Ignored,
        }
    }
}

/// Which step of the settings PIN flow is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSetupStage {
    /// Change/clear: prove knowledge of the current PIN first.
    VerifyOld,
    /// Type the new PIN (first time).
    EnterNew,
    /// Type the new PIN again; must match.
    ConfirmNew,
}

/// Result of feeding one [`Key`] to [`PinSetup::press`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSetupOutcome {
    /// Buffer changed; redraw dots for the current stage.
    Editing,
    /// Key had no effect (confirm key, empty-buffer backspace, …).
    Ignored,
    /// Moved to the next stage (old PIN verified, or first new PIN
    /// captured); redraw with the new stage's prompt.
    StageChanged(PinSetupStage),
    /// Wrong old PIN: shake, clear, stay in `VerifyOld`. `attempts`
    /// counts wrong tries in this session. (No cool-down here: the
    /// user is already past the lock screen, in settings.)
    WrongOldPin { attempts: u8 },
    /// The two new-PIN entries differed: shake, restart from
    /// `EnterNew`.
    Mismatch,
    /// Set/change finished: persist this credential and set
    /// `settings.pin_enabled = true`.
    Completed(PinCredential),
    /// Clear finished (old PIN verified): delete the credential from
    /// NVS and set `settings.pin_enabled = false`.
    Cleared,
    /// Cancel key: abandon the flow, nothing changed.
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupKind {
    SetNew,
    Change { current: PinCredential },
    Clear { current: PinCredential },
}

/// Settings-page PIN flow skeleton: set (new ×2), change
/// (old → new ×2), clear (old → done). Same auto-submit-on-4th-digit
/// entry as the lock screen; [`Key::Cancel`] abandons at any stage.
///
/// The first new-PIN entry is held in RAM only, only until the
/// confirmation matches or the flow ends, and is overwritten on
/// completion/cancel/mismatch. It is never persisted — only the
/// resulting [`PinCredential`] hash leaves this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinSetup {
    kind: SetupKind,
    stage: PinSetupStage,
    digits: [u8; PIN_LEN],
    len: usize,
    first_new: Option<[u8; PIN_LEN]>,
    wrong_old_attempts: u8,
    finished: bool,
}

impl PinSetup {
    /// First-time set (no PIN currently): new PIN twice.
    pub fn set_new() -> Self {
        Self::new(SetupKind::SetNew, PinSetupStage::EnterNew)
    }

    /// Change an existing PIN: old PIN, then new PIN twice.
    pub fn change(current: PinCredential) -> Self {
        Self::new(SetupKind::Change { current }, PinSetupStage::VerifyOld)
    }

    /// Remove the PIN: old PIN once, then [`PinSetupOutcome::Cleared`].
    pub fn clear(current: PinCredential) -> Self {
        Self::new(SetupKind::Clear { current }, PinSetupStage::VerifyOld)
    }

    fn new(kind: SetupKind, stage: PinSetupStage) -> Self {
        Self {
            kind,
            stage,
            digits: [0; PIN_LEN],
            len: 0,
            first_new: None,
            wrong_old_attempts: 0,
            finished: false,
        }
    }

    pub fn stage(&self) -> PinSetupStage {
        self.stage
    }

    /// Digits typed in the current stage, for dot rendering.
    pub fn entered(&self) -> usize {
        self.len
    }

    fn clear_buffer(&mut self) {
        self.digits = [0; PIN_LEN];
        self.len = 0;
    }

    fn finish(&mut self) {
        self.clear_buffer();
        self.first_new = None;
        self.finished = true;
    }

    /// Feed one key press. After a terminal outcome (`Completed` /
    /// `Cleared` / `Cancelled`) further presses are `Ignored`.
    pub fn press(&mut self, key: Key) -> PinSetupOutcome {
        if self.finished {
            return PinSetupOutcome::Ignored;
        }
        match key {
            Key::Digit(d) => {
                if d > 9 {
                    return PinSetupOutcome::Ignored;
                }
                self.digits[self.len] = d;
                self.len += 1;
                if self.len < PIN_LEN {
                    return PinSetupOutcome::Editing;
                }
                let attempt = self.digits;
                self.clear_buffer();
                self.submit(attempt)
            }
            Key::Backspace => {
                if self.len == 0 {
                    PinSetupOutcome::Ignored
                } else {
                    self.len -= 1;
                    self.digits[self.len] = 0;
                    PinSetupOutcome::Editing
                }
            }
            Key::Cancel => {
                self.finish();
                PinSetupOutcome::Cancelled
            }
            Key::Confirm => PinSetupOutcome::Ignored,
        }
    }

    fn submit(&mut self, attempt: [u8; PIN_LEN]) -> PinSetupOutcome {
        match self.stage {
            PinSetupStage::VerifyOld => {
                let current = match self.kind {
                    SetupKind::Change { current } | SetupKind::Clear { current } => current,
                    // SetNew never enters VerifyOld.
                    SetupKind::SetNew => return PinSetupOutcome::Ignored,
                };
                if !current.verify(&attempt) {
                    self.wrong_old_attempts = self.wrong_old_attempts.saturating_add(1);
                    return PinSetupOutcome::WrongOldPin {
                        attempts: self.wrong_old_attempts,
                    };
                }
                match self.kind {
                    SetupKind::Clear { .. } => {
                        self.finish();
                        PinSetupOutcome::Cleared
                    }
                    _ => {
                        self.stage = PinSetupStage::EnterNew;
                        PinSetupOutcome::StageChanged(PinSetupStage::EnterNew)
                    }
                }
            }
            PinSetupStage::EnterNew => {
                self.first_new = Some(attempt);
                self.stage = PinSetupStage::ConfirmNew;
                PinSetupOutcome::StageChanged(PinSetupStage::ConfirmNew)
            }
            PinSetupStage::ConfirmNew => {
                if self.first_new == Some(attempt) {
                    // from_digits cannot fail: digits came from the keypad.
                    let credential =
                        PinCredential::from_digits(attempt).expect("keypad digits are 0..=9");
                    self.finish();
                    PinSetupOutcome::Completed(credential)
                } else {
                    self.first_new = None;
                    self.stage = PinSetupStage::EnterNew;
                    PinSetupOutcome::Mismatch
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cred(digits: [u8; 4]) -> PinCredential {
        PinCredential::from_digits(digits).unwrap()
    }

    fn type_pin(gate: &mut PinGate, digits: [u8; 4], now_ms: u64) -> PinOutcome {
        let mut last = PinOutcome::Ignored;
        for d in digits {
            last = gate.press(Key::Digit(d), now_ms);
        }
        last
    }

    #[test]
    fn credential_pack_round_trip_and_zero_means_unset() {
        for digits in [[0, 0, 0, 0], [1, 2, 3, 4], [0, 1, 2, 3], [9, 9, 9, 9]] {
            let c = cred(digits);
            assert_ne!(c.pack(), 0, "packed credential is never the unset value");
            assert_eq!(c.pack() >> 60, PinCredential::VERSION);
            assert_eq!(PinCredential::unpack(c.pack()), Some(c));
            assert!(c.verify(&digits));
        }
        assert_eq!(PinCredential::unpack(0), None);
        for version in [0u64, 2, 15] {
            assert_eq!(PinCredential::unpack((version << 60) | 42), None);
        }
    }

    #[test]
    fn hash_distinguishes_pins_and_leading_zeros_matter() {
        assert_ne!(cred([1, 2, 3, 4]), cred([1, 2, 3, 5]));
        assert_ne!(cred([0, 1, 2, 3]), cred([1, 2, 3, 0]));
        assert!(!cred([0, 1, 2, 3]).verify(&[1, 2, 3, 4]));
        assert_eq!(PinCredential::from_digits([1, 2, 3, 10]), None);
        assert!(!cred([1, 2, 3, 4]).verify(&[1, 2, 3, 10]));
        // Deterministic across constructions (same PIN, same hash).
        assert_eq!(cred([4, 2, 4, 2]).pack(), cred([4, 2, 4, 2]).pack());
    }

    #[test]
    fn disabled_gate_unlocks_immediately() {
        let mut gate = PinGate::disabled();
        assert!(!gate.is_enabled());
        assert_eq!(gate.press(Key::Digit(1), 0), PinOutcome::Unlock);
        assert_eq!(gate.press(Key::Cancel, 0), PinOutcome::Unlock);
    }

    #[test]
    fn correct_pin_unlocks_on_fourth_digit_no_confirm() {
        let mut gate = PinGate::new(cred([1, 2, 3, 4]));
        assert!(gate.is_enabled());
        for (i, d) in [1u8, 2, 3].iter().enumerate() {
            assert_eq!(gate.press(Key::Digit(*d), 0), PinOutcome::Editing);
            assert_eq!(gate.entered(), i + 1);
        }
        // Confirm does nothing; the 4th digit submits.
        assert_eq!(gate.press(Key::Confirm, 0), PinOutcome::Ignored);
        assert_eq!(gate.press(Key::Digit(4), 0), PinOutcome::Unlock);
        assert_eq!(gate.entered(), 0);
        assert_eq!(gate.failures(), 0);
    }

    #[test]
    fn wrong_pin_shakes_clears_and_counts() {
        let mut gate = PinGate::new(cred([1, 2, 3, 4]));
        assert_eq!(
            type_pin(&mut gate, [9, 9, 9, 9], 0),
            PinOutcome::ShakeAndClear {
                failures: 1,
                cooldown_ms: 0
            }
        );
        assert_eq!(gate.entered(), 0, "buffer cleared after wrong PIN");
        assert_eq!(
            type_pin(&mut gate, [9, 9, 9, 9], 0),
            PinOutcome::ShakeAndClear {
                failures: 2,
                cooldown_ms: 0
            }
        );
        assert!(!gate.is_locked(0), "first two failures do not lock");
    }

    #[test]
    fn backspace_cancel_and_bad_digit() {
        let mut gate = PinGate::new(cred([1, 2, 3, 4]));
        assert_eq!(gate.press(Key::Backspace, 0), PinOutcome::Ignored);
        assert_eq!(gate.press(Key::Cancel, 0), PinOutcome::Ignored);
        assert_eq!(gate.press(Key::Digit(10), 0), PinOutcome::Ignored);
        type_pin(&mut gate, [1, 2, 9, 0], 0); // 4 digits auto-submit: wrong PIN
        assert_eq!(gate.failures(), 1);
        gate.press(Key::Digit(1), 0);
        gate.press(Key::Digit(2), 0);
        assert_eq!(gate.press(Key::Backspace, 0), PinOutcome::Editing);
        assert_eq!(gate.entered(), 1);
        assert_eq!(gate.press(Key::Cancel, 0), PinOutcome::Editing);
        assert_eq!(gate.entered(), 0);
        // Backspace correction can still reach the right PIN.
        gate.press(Key::Digit(1), 0);
        gate.press(Key::Digit(2), 0);
        gate.press(Key::Digit(9), 0);
        gate.press(Key::Backspace, 0);
        gate.press(Key::Digit(3), 0);
        assert_eq!(gate.press(Key::Digit(4), 0), PinOutcome::Unlock);
        assert_eq!(gate.failures(), 0, "success clears the failure count");
    }

    #[test]
    fn cooldown_ladder_escalates_and_caps_at_ten_minutes() {
        assert_eq!(cooldown_ms_for_failures(0), 0);
        assert_eq!(cooldown_ms_for_failures(1), 0);
        assert_eq!(cooldown_ms_for_failures(2), 0);
        assert_eq!(cooldown_ms_for_failures(3), 60_000);
        assert_eq!(cooldown_ms_for_failures(4), 300_000);
        assert_eq!(cooldown_ms_for_failures(5), 600_000);
        assert_eq!(cooldown_ms_for_failures(6), 600_000);
        assert_eq!(cooldown_ms_for_failures(255), 600_000);
    }

    #[test]
    fn third_failure_locks_for_one_minute_and_rejects_input() {
        let mut gate = PinGate::new(cred([1, 2, 3, 4]));
        let t0 = 10_000;
        type_pin(&mut gate, [9, 9, 9, 9], t0);
        type_pin(&mut gate, [9, 9, 9, 9], t0);
        assert_eq!(
            type_pin(&mut gate, [9, 9, 9, 9], t0),
            PinOutcome::ShakeAndClear {
                failures: 3,
                cooldown_ms: 60_000
            }
        );
        assert!(gate.is_locked(t0));
        assert_eq!(gate.remaining_lockout_ms(t0), 60_000);
        assert_eq!(gate.remaining_lockout_ms(t0 + 30_000), 30_000);
        // Keypad disabled during cool-down: even the correct PIN is
        // rejected, buffer and failure count untouched.
        assert_eq!(
            gate.press(Key::Digit(1), t0 + 1_000),
            PinOutcome::LockedOut {
                remaining_ms: 59_000
            }
        );
        assert_eq!(
            gate.press(Key::Backspace, t0 + 1_000),
            PinOutcome::LockedOut {
                remaining_ms: 59_000
            }
        );
        assert_eq!(gate.entered(), 0);
        assert_eq!(gate.failures(), 3);
        // One ms before expiry still locked; at expiry, entry resumes.
        assert!(gate.is_locked(t0 + 59_999));
        assert!(!gate.is_locked(t0 + 60_000));
        assert_eq!(
            type_pin(&mut gate, [1, 2, 3, 4], t0 + 60_000),
            PinOutcome::Unlock
        );
        assert_eq!(gate.failures(), 0, "success after cool-down clears count");
        assert_eq!(gate.lockout_state(t0 + 60_000), LockoutState::default());
    }

    #[test]
    fn failure_after_cooldown_escalates_instead_of_restarting() {
        let mut gate = PinGate::new(cred([1, 2, 3, 4]));
        let mut now = 0u64;
        // Failures 1, 2 free; 3 → 1 min; wait it out; 4 → 5 min;
        // wait; 5 → 10 min; wait; 6 → still 10 min (cap).
        for (failures, cooldown) in [
            (1u8, 0u64),
            (2, 0),
            (3, 60_000),
            (4, 300_000),
            (5, 600_000),
            (6, 600_000),
            (7, 600_000),
        ] {
            assert_eq!(
                type_pin(&mut gate, [9, 9, 9, 9], now),
                PinOutcome::ShakeAndClear {
                    failures,
                    cooldown_ms: cooldown
                },
                "failure #{failures}"
            );
            now += cooldown; // wait out the cool-down (powered-on time)
            assert!(!gate.is_locked(now));
        }
    }

    #[test]
    fn lockout_state_pack_round_trip() {
        assert_eq!(LockoutState::default().pack(), 0);
        assert_eq!(LockoutState::unpack(0), LockoutState::default());
        for state in [
            LockoutState {
                failures: 1,
                remaining_ms: 0,
            },
            LockoutState {
                failures: 2,
                remaining_ms: 0,
            },
            LockoutState {
                failures: 3,
                remaining_ms: 60_000,
            },
            LockoutState {
                failures: 5,
                remaining_ms: 600_000,
            },
            LockoutState {
                failures: 255,
                remaining_ms: 600_000,
            },
        ] {
            assert_eq!(LockoutState::unpack(state.pack()), state);
        }
        // Bit layout: version | failures | reserved | remaining.
        let raw = LockoutState {
            failures: 3,
            remaining_ms: 60_000,
        }
        .pack();
        assert_eq!(raw >> 60, 1);
        assert_eq!((raw >> 52) & 0xFF, 3);
        assert_eq!(raw & 0xFFFF_FFFF, 60_000);
        // Reserved bits ignored; remaining clamped to the cap;
        // unknown version falls back to clean slate.
        let with_reserved = raw | (0xABCDEu64 << 32);
        assert_eq!(LockoutState::unpack(with_reserved).failures, 3);
        let over_cap = (1u64 << 60) | (9u64 << 52) | u64::from(u32::MAX);
        assert_eq!(LockoutState::unpack(over_cap).remaining_ms, 600_000);
        assert_eq!(LockoutState::unpack(2u64 << 60), LockoutState::default());
    }

    #[test]
    fn lockout_survives_reboot_via_persisted_state() {
        let credential = cred([1, 2, 3, 4]);
        let mut gate = PinGate::new(credential);
        for _ in 0..3 {
            type_pin(&mut gate, [9, 9, 9, 9], 5_000);
        }
        // Firmware persists at failure time; device reboots, clock
        // domain resets to a small uptime value.
        let saved = gate.lockout_state(5_000);
        assert_eq!(
            saved,
            LockoutState {
                failures: 3,
                remaining_ms: 60_000
            }
        );
        let mut restored = PinGate::restore(credential, LockoutState::unpack(saved.pack()), 2_000);
        assert!(
            restored.is_locked(2_000),
            "reboot does not bypass cool-down"
        );
        assert_eq!(restored.remaining_lockout_ms(2_000), 60_000);
        assert_eq!(
            restored.press(Key::Digit(1), 2_000),
            PinOutcome::LockedOut {
                remaining_ms: 60_000
            }
        );
        // After the powered-on minute passes, a wrong PIN is failure
        // #4 and escalates to 5 minutes — the ladder survived too.
        assert_eq!(
            type_pin(&mut restored, [9, 9, 9, 9], 62_000),
            PinOutcome::ShakeAndClear {
                failures: 4,
                cooldown_ms: 300_000
            }
        );
    }

    #[test]
    fn periodic_persist_resumes_mid_rung() {
        let credential = cred([1, 2, 3, 4]);
        let mut gate = PinGate::new(credential);
        for _ in 0..3 {
            type_pin(&mut gate, [9, 9, 9, 9], 0);
        }
        // 45 s of powered-on time pass; firmware's 1 s tick persisted
        // the shrinking remainder, then the device reboots.
        let saved = gate.lockout_state(45_000);
        assert_eq!(saved.remaining_ms, 15_000);
        let restored = PinGate::restore(credential, saved, 1_000);
        assert_eq!(restored.remaining_lockout_ms(1_000), 15_000);
        assert!(!restored.is_locked(16_000));
    }

    #[test]
    fn failures_before_threshold_persist_too() {
        // Two failures, reboot, third failure must still lock —
        // otherwise power-cycling every two guesses bypasses the ladder.
        let credential = cred([1, 2, 3, 4]);
        let mut gate = PinGate::new(credential);
        type_pin(&mut gate, [9, 9, 9, 9], 0);
        type_pin(&mut gate, [9, 9, 9, 9], 0);
        let saved = gate.lockout_state(0);
        assert_eq!(
            saved,
            LockoutState {
                failures: 2,
                remaining_ms: 0
            }
        );
        let mut restored = PinGate::restore(credential, LockoutState::unpack(saved.pack()), 0);
        assert_eq!(
            type_pin(&mut restored, [9, 9, 9, 9], 0),
            PinOutcome::ShakeAndClear {
                failures: 3,
                cooldown_ms: 60_000
            }
        );
    }

    fn type_setup(setup: &mut PinSetup, digits: [u8; 4]) -> PinSetupOutcome {
        let mut last = PinSetupOutcome::Ignored;
        for d in digits {
            last = setup.press(Key::Digit(d));
        }
        last
    }

    #[test]
    fn setup_set_new_twice_then_gate_accepts() {
        let mut setup = PinSetup::set_new();
        assert_eq!(setup.stage(), PinSetupStage::EnterNew);
        assert_eq!(
            type_setup(&mut setup, [0, 7, 0, 7]),
            PinSetupOutcome::StageChanged(PinSetupStage::ConfirmNew)
        );
        let outcome = type_setup(&mut setup, [0, 7, 0, 7]);
        let PinSetupOutcome::Completed(credential) = outcome else {
            panic!("expected Completed, got {outcome:?}");
        };
        assert!(credential.verify(&[0, 7, 0, 7]));
        // Terminal: further presses ignored.
        assert_eq!(setup.press(Key::Digit(1)), PinSetupOutcome::Ignored);
        let mut gate = PinGate::new(credential);
        assert_eq!(type_pin(&mut gate, [0, 7, 0, 7], 0), PinOutcome::Unlock);
    }

    #[test]
    fn setup_mismatch_restarts_at_enter_new() {
        let mut setup = PinSetup::set_new();
        type_setup(&mut setup, [1, 1, 1, 1]);
        assert_eq!(
            type_setup(&mut setup, [2, 2, 2, 2]),
            PinSetupOutcome::Mismatch
        );
        assert_eq!(setup.stage(), PinSetupStage::EnterNew);
        type_setup(&mut setup, [3, 3, 3, 3]);
        assert!(matches!(
            type_setup(&mut setup, [3, 3, 3, 3]),
            PinSetupOutcome::Completed(_)
        ));
    }

    #[test]
    fn setup_change_requires_old_pin() {
        let old = cred([1, 2, 3, 4]);
        let mut setup = PinSetup::change(old);
        assert_eq!(setup.stage(), PinSetupStage::VerifyOld);
        assert_eq!(
            type_setup(&mut setup, [9, 9, 9, 9]),
            PinSetupOutcome::WrongOldPin { attempts: 1 }
        );
        assert_eq!(setup.stage(), PinSetupStage::VerifyOld);
        assert_eq!(
            type_setup(&mut setup, [1, 2, 3, 4]),
            PinSetupOutcome::StageChanged(PinSetupStage::EnterNew)
        );
        type_setup(&mut setup, [5, 6, 7, 8]);
        let PinSetupOutcome::Completed(new_credential) = type_setup(&mut setup, [5, 6, 7, 8])
        else {
            panic!("expected Completed");
        };
        assert!(new_credential.verify(&[5, 6, 7, 8]));
        assert!(!new_credential.verify(&[1, 2, 3, 4]));
    }

    #[test]
    fn setup_clear_requires_old_pin() {
        let old = cred([1, 2, 3, 4]);
        let mut setup = PinSetup::clear(old);
        assert_eq!(
            type_setup(&mut setup, [0, 0, 0, 0]),
            PinSetupOutcome::WrongOldPin { attempts: 1 }
        );
        assert_eq!(
            type_setup(&mut setup, [1, 2, 3, 4]),
            PinSetupOutcome::Cleared
        );
        assert_eq!(setup.press(Key::Digit(1)), PinSetupOutcome::Ignored);
    }

    #[test]
    fn setup_cancel_abandons_at_any_stage() {
        let mut setup = PinSetup::change(cred([1, 2, 3, 4]));
        setup.press(Key::Digit(1));
        assert_eq!(setup.entered(), 1);
        assert_eq!(setup.press(Key::Cancel), PinSetupOutcome::Cancelled);
        assert_eq!(setup.entered(), 0);
        assert_eq!(setup.press(Key::Digit(2)), PinSetupOutcome::Ignored);
    }
}
