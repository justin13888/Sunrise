//! What a stored Stream key may be used for, as SQL (ADR-0041 §Decision 4).
//!
//! Each is a predicate over a `stream_keys` row aliased `k`, but for
//! [`BELIEVED`]. All of them are decided when they are read and not when a
//! statement arrived, so two devices with the same statements and the same read
//! bounds decide alike.
//!
//! `cut_off_devices` (migration 0070) reads the engine's tables and not this
//! module's. The keychain reads it here, in one place, because the live epoch is the
//! keychain's answer and the bound is part of the question.

/// Over a `stream_key_holders` row aliased `h`: this device believes the row.
/// The holder delivered the key itself, or whoever names it is not cut off here.
macro_rules! believed {
    () => {
        "(h.named_by = h.holder_device_id OR NOT EXISTS (
    SELECT 1 FROM cut_off_devices n WHERE n.device_id = h.named_by))"
    };
}

macro_rules! held_by_a_cut_off_device {
    () => {
        concat!(
            "EXISTS (
    SELECT 1 FROM stream_key_holders h
    JOIN cut_off_devices b ON b.device_id = h.holder_device_id
    WHERE h.stream_id = k.stream_id AND h.epoch = k.epoch AND h.key_id = k.key_id
      AND ",
            believed!(),
            ")"
        )
    };
}

/// SQL for "an op of device `$device` below `$seq` in the vault-meta stream may be
/// missing, though the log goes on past it" (`engine::passed`, ADR-0086 §9).
macro_rules! passed_hole {
    ($device:literal, $seq:literal) => {
        concat!(
            "EXISTS (
    SELECT 1 FROM chain_expected g
    WHERE g.stream_id = zeroblob(16) AND g.device_id = ",
            $device,
            " AND g.seq < ",
            $seq,
            " AND g.op_hash = zeroblob(32))"
        )
    };
}

macro_rules! accounted_for {
    () => {
        concat!(
            "(k.source IN ('local', 'legacy', 'recovery') OR EXISTS (
    SELECT 1 FROM stream_key_origins o
    WHERE o.stream_id = k.stream_id AND o.epoch = k.epoch AND o.key_id = k.key_id
      AND NOT EXISTS (
          SELECT 1 FROM cut_off_devices n WHERE n.device_id IN (o.named_by, o.made_by))
      AND (o.known_from_seq = 0 OR EXISTS (
          SELECT 1 FROM sync_cursors s
          WHERE s.stream_id = zeroblob(16) AND s.device_id = o.named_by
            AND s.last_applied_seq >= o.known_from_seq
            AND NOT ",
            passed_hole!("o.named_by", "o.known_from_seq"),
            "))))"
        )
    };
}

macro_rules! known_origin {
    () => {
        concat!(
            "(NOT EXISTS (SELECT 1 FROM cut_off_devices) OR ",
            accounted_for!(),
            ")"
        )
    };
}

pub(super) const BELIEVED: &str = believed!();

/// Over an `o` of `stream_key_origins`: something its maker wrote before it said that it
/// made the key may be missing for good. Never where the key's own envelope says what it
/// comes after and who holds it.
pub(super) const MAKER_HAS_A_PASSED_HOLE: &str = passed_hole!("o.made_by", "o.known_from_seq");

/// Over the device id `$id`: this device itself revoked it, at its own user's word.
macro_rules! removed_here {
    ($($id:literal),+) => {
        concat!(
            "EXISTS (
    SELECT 1 FROM device_revoke_ops m JOIN local_identity l ON l.device_id = m.sender
    WHERE m.kind = 'revoke' AND m.revoked_device_id = ",
            $($id,)+
            ")"
        )
    };
}

/// Over a row `$r` that says what a key comes after, goes with or was made by: it
/// counts for keeping the key from somebody.
///
/// It does while whoever said it is not cut off here. It goes on doing so once that
/// device is, where the device gave this one the key: a device that was removed can
/// revoke the one that removed it, and would otherwise be handed the keys made to shut
/// it out (issue #1640). A key from a grant or a bundle names no giver, so there
/// whoever spoke of it counts. It stops where this device made the revocation itself.
macro_rules! keeps_its_word {
    ($r:literal) => {
        concat!(
            "(NOT EXISTS (SELECT 1 FROM cut_off_devices n WHERE n.device_id = ",
            $r,
            ".named_by) OR (NOT ",
            $crate::keychain::predicates::removed_here!($r, ".named_by"),
            " AND (EXISTS (
    SELECT 1 FROM stream_key_holders d
    WHERE d.stream_id = ",
            $r,
            ".stream_id AND d.epoch = ",
            $r,
            ".epoch AND d.key_id = ",
            $r,
            ".key_id AND d.holder_device_id = ",
            $r,
            ".named_by AND d.named_by = ",
            $r,
            ".named_by) OR EXISTS (
    SELECT 1 FROM stream_keys g
    WHERE g.stream_id = ",
            $r,
            ".stream_id AND g.epoch = ",
            $r,
            ".epoch AND g.key_id = ",
            $r,
            ".key_id AND g.source IN ('pairing', 'bundle')))))"
        )
    };
}
pub(super) use {keeps_its_word, removed_here};

/// The key came with a pairing grant or a key bundle, which say nothing of who
/// holds it. Whoever gave it holds it too.
pub(super) const GRANTED: &str = "(k.source IN ('pairing', 'bundle'))";

/// A device in `device_read_bounds` is known to hold the key.
pub(super) const HELD_BY_A_CUT_OFF_DEVICE: &str = held_by_a_cut_off_device!();

/// Every device that holds the key is known here, as far as whoever made it or
/// passed it on knew: this device made it, or a device that is not cut off did
/// and is known to have (`stream_key_origins`, migration 0068).
///
/// `core-v0.2.0` passes a key on without saying whom it had it from, so one a
/// cut-off device planted there arrives here as that build's own (issue #1558).
/// What tells the two apart is that it seals a key it *made* to every member and
/// then to the account identity, and one it passes on to a single device. So its
/// identity copy says that it made the key, once everything it wrote before that
/// copy is here too: that is where it said whom it sealed the key to.
pub(super) const ACCOUNTED_FOR: &str = accounted_for!();

/// [`ACCOUNTED_FOR`], or no device is cut off here, so none can have planted it.
pub(super) const KNOWN_ORIGIN: &str = known_origin!();

macro_rules! unheld_key {
    () => {
        concat!(
            "k.epoch >= 1 AND NOT ",
            held_by_a_cut_off_device!(),
            " AND ",
            known_origin!()
        )
    };
}

/// No cut-off device is known to hold the key, nor could one without this device
/// being told.
pub(super) const UNHELD_KEY: &str = unheld_key!();

/// The account may write under the key: [`UNHELD_KEY`], and no member says that it
/// sealed the key to an account identity that was replaced to shut a device out
/// (`shut_out_identities`). ADR-0041 §Decision 4 is the rule: a device writes under
/// no other.
pub(super) const WRITABLE_KEY: &str = concat!(
    unheld_key!(),
    " AND NOT EXISTS (
    SELECT 1 FROM stream_key_identities i
    JOIN shut_out_identities s ON s.identity_id = i.identity_id
    WHERE i.stream_id = k.stream_id AND i.epoch = k.epoch AND i.key_id = k.key_id
      AND NOT EXISTS (SELECT 1 FROM cut_off_devices n WHERE n.device_id = i.named_by))"
);

/// The key is the account's: this device minted it or was given it with its
/// vault, or a device that is not cut off sent it or says another has it. The
/// others are known only from devices that are cut off, and are read with and
/// nothing else.
pub(super) const COUNTED_KEY: &str =
    "k.epoch >= 1 AND (k.source NOT IN ('envelope', 'bundle') OR EXISTS (
    SELECT 1 FROM stream_key_holders c
    WHERE c.stream_id = k.stream_id AND c.epoch = k.epoch AND c.key_id = k.key_id
      AND NOT EXISTS (SELECT 1 FROM cut_off_devices n WHERE n.device_id = c.named_by)))";

/// A device that is not cut off made the key. It sealed the key to every device
/// it meant to have it, so one it left out may be one that it had cut off and
/// this device has not heard of.
pub(super) const MADE_BY_A_MEMBER: &str = "(k.source IN ('local', 'legacy', 'recovery') OR EXISTS (
    SELECT 1 FROM stream_key_origins m
    WHERE m.stream_id = k.stream_id AND m.epoch = k.epoch AND m.key_id = k.key_id
      AND NOT EXISTS (
          SELECT 1 FROM cut_off_devices n WHERE n.device_id IN (m.named_by, m.made_by))))";

/// Over a `stream_key_holders` row aliased `p`, that of a device which sent this one
/// the key `k`: it is another device, was not removed by this one, and has said nothing
/// of the key but in a key bundle, which names neither what a key comes after nor who
/// made it.
pub(super) const GAVE_IT_SILENTLY: &str = concat!(
    "(p.holder_device_id = p.named_by
    AND p.stream_id = k.stream_id AND p.epoch = k.epoch AND p.key_id = k.key_id
    AND p.named_by NOT IN (SELECT device_id FROM local_identity)
    AND NOT ",
    removed_here!("p.named_by"),
    "
    AND NOT EXISTS (
        SELECT 1 FROM stream_key_origins o
        WHERE o.stream_id = k.stream_id AND o.epoch = k.epoch AND o.key_id = k.key_id
          AND o.named_by = p.named_by)
    AND NOT EXISTS (
        SELECT 1 FROM stream_key_holders h
        WHERE h.stream_id = k.stream_id AND h.epoch = k.epoch AND h.key_id = k.key_id
          AND h.named_by = p.named_by AND h.holder_device_id != p.named_by))"
);
