//! Protocol-version constants (wire protocol 1 and its sibling surfaces).
//!
//! Per `docs/10-cross-cutting/protocol-versioning.md` §2. The versioned
//! surfaces are exposed as `u16` because the magic-prefix layout encodes
//! them in 2 bytes big-endian; the wire protocol's `Hello` / `HelloAck`
//! frames also carry them as small unsigned ints.

/// Wire protocol version constant (frame layout, message kinds, error codes).
pub const WIRE_PROTO_V: u16 = 1;

/// Envelope **container format** version: the `OpEnvelope` field layout, its
/// canonical-CBOR ordering, the AAD construction, and the signature input.
///
/// This is deliberately *not* [`DOC_SCHEMA_V`]. The container and the document
/// schema it carries evolve independently: adding a field to a Task must not
/// make every already-signed envelope undecodable. A reader rejects an envelope
/// whose container format it does not implement, because it cannot locate the
/// bytes; it accepts any document schema at or above its floor, because the
/// container tells it where the payload is regardless.
///
/// `2` was the first format to carry the document schema as its own field
/// (field 12); `3` changed field 5 from a bare wall-clock millisecond count to
/// a hybrid logical clock `[physical_ms, logical]`. Neither number ever
/// shipped: v1 opens at `3`. See ADR-0015 and ADR-0016.
///
/// A writer stamps this in envelope field 1, and stamps
/// [`ENVELOPE_FORMAT_FLOOR`] in the magic prefix (ADR-0045 §5). A reader takes
/// any container whose floor it implements, so an *additive* change — a new
/// field whose absence has a defined meaning — bumps this constant alone.
///
/// Every build before the floor compares both numbers for equality, so this
/// MUST stay equal to [`ENVELOPE_FORMAT_FLOOR`] until `core.envelope_floor` is
/// in `vault_requires` and the relay agrees server capability bit 9
/// (`SrvEnvelopeFloor`). A test in `sunrise-crypto` pins that.
pub const ENVELOPE_FORMAT_V: u16 = 3;

/// Lowest envelope **container format** that still reads this build's
/// envelopes correctly, and the lowest one this build reads (ADR-0045 §5).
///
/// It rides in the envelope's magic prefix. A reader accepts an envelope when
/// `ENVELOPE_FORMAT_FLOOR <= prefix.version <= ENVELOPE_FORMAT_V` and field 1
/// is at least `prefix.version`; the rule is
/// [`crate::envelope_header::envelope_format_readable`], which the client
/// decoder and the relay's header decoder both call.
///
/// The floor MUST be raised by any container change that alters the meaning of
/// fields 1–12, the AAD construction (the `Omit` set), or the signature input
/// (`SIG_DOMAIN`). `sunrise-crypto` pins all three to the floor they were
/// frozen at, so changing one without moving the floor fails the build.
pub const ENVELOPE_FORMAT_FLOOR: u16 = 3;

/// Document schema version constant (per-entity field shapes).
///
/// Rides in `OpEnvelope` field 12 and in `Hello.doc_schema_{min,max}`. Bumping
/// it is a **forward-compatible** act: older readers keep decoding, and see
/// fields they do not know as preserved unknowns.
///
/// The entries below are the only record of what each version changed;
/// `docs/10-cross-cutting/protocol-versioning.md` §2 states the rule they
/// follow and links here. A bump adds its entry in the same change.
///
/// `2` re-typed `Task.scheduled_at` / `due_at` / `completed_at` and
/// `Block.starts_at` / `ends_at` from a bare instant to a tagged
/// `SunriseTime` (issue #6, ADR-0017). A v1 payload still decodes: the bare
/// instant reads as `SunriseTime::Instant`, which is why the floor stays at 1.
///
/// `3` added `Block.title_track_task`, `Task.reminder_lead_s` and
/// `Stream.reminder_lead_s`, and the `blk_` / `att_` op families (issues #22,
/// #9). Every one of those is an *addition*: a v2 payload decodes here with
/// the new fields at their defaults, and a v2 reader keeps a v3 payload's
/// unknown fields verbatim through the `unknown` map. The floor therefore
/// stays at 1.
///
/// A v2 build handed a `blk_` or `att_` op cannot decode it — a new op variant
/// is not a new field — and reports it as an invalid remote op rather than
/// applying it wrongly. That is acceptable while no build older than
/// this one exists (ADR-0018), and it is why the op vocabulary is documented
/// as a wire contract in `sunrise_core::inner_op`.
///
/// `5` added the three control op families — `KeyEnvelope`, `DeviceRevoke` and
/// `DeviceCertPublish` (ADR-0024). Like `blk_` and `att_` before them these are
/// new *variants*, so an older build refuses one rather than misreading it, and
/// the floor still does not move: every v1..v4 payload shape is unchanged and
/// still decodes here.
///
/// `6` added the fourth control family, `IdentityTransition` (ADR-0032,
/// issue #105): the account's `ID_S`/`ID_D` pair becomes replaceable, and the
/// op carries the successor's public halves, a re-issued `DeviceCert` for
/// every surviving device, and the successor's secrets sealed to each of them.
/// A new variant again, so a v5 build refuses one rather than misreading it —
/// and refusing is the right answer here rather than merely the safe one: a
/// build that skipped a transition would go on verifying every later op
/// against an identity the account has retired. Every v1..v5 payload shape is
/// unchanged, so the floor still does not move.
///
/// Those refusals describe the builds that shipped them. A build with
/// `STORAGE_V` 31 or later no longer refuses a variant it does not know: it
/// parks the verified op in `ops` and `parked_ops`, counts it toward the sync
/// cursor, and replays it through the full apply path once a build with a
/// different `DOC_SCHEMA_V` opens the vault (issue #320, ADR-0045 §4). That
/// replay is keyed on this constant, so a new variant MUST move it, or a
/// parked op of that kind is not retried until something else does.
///
/// `7` is the first version with a fingerprint (issue #323, ADR-0045 §2–§3):
/// [`DOC_SCHEMA_FP_FIRST`]. Its shapes are the ones v6 had plus what landed
/// since without a bump, all of it additive: the `Unknown` arm of every
/// lossless enum (#321), unknown maps on every nested record and
/// `SunriseTime`'s unknown kind (#322). A writer at 7 stamps envelope field
/// 13 with the first 8 bytes of the fingerprint registered here, and every
/// later version MUST be registered in [`DOC_SCHEMA_FINGERPRINTS`] in the
/// change that bumps it. A test in `sunrise-core` fails while the generated
/// schema's fingerprint differs from this version's entry, so a shape cannot
/// change without the bump.
///
/// `8` adds the `Patch` op family (ADR-0044, issue #319): some fields of one
/// entity, each written as a self-describing field op and merged by the
/// field's own CRDT type. Every v7 shape is unchanged, so the floor does not
/// move. A v7 build parks a `Patch` and replays it after an upgrade. This
/// build applies one and never emits one: ADR-0044 §9 gates the first `Patch`
/// on the vault's `vault_requires`, which does not exist yet (#324).
///
/// `9` adds the `StreamDigest` control family (ADR-0043, issue #325): a
/// replica's frontier in one stream and its digest, which a receiver compares
/// with its own chain roots. Every v8 shape is unchanged, so the floor does
/// not move. A v8 build parks a `StreamDigest` and replays it after an
/// upgrade. It is emitted without a feature gate, because a build that parks
/// one loses no data: a digest changes no entity, and the parked op only
/// delays that replica's comparison until it upgrades. Envelope fields 14 and
/// 15 land with it, but they are container fields, not document schema, and
/// move nothing here.
///
/// `10` adds the two feature control families, `VaultRequires` and
/// `DeviceFeatures`, and the feature registry to the canonical schema
/// (issue #324, ADR-0045 §7). A v9 build parks an op of either family, and
/// replays it once a v10 build opens the vault. Every v1..v9 payload shape is
/// unchanged, so the floor still does not move.
///
/// `11` adds the `prf_` Preferences entity and its feature,
/// `preferences.entity` (issue #337, ADR-0050). It has no op family of its
/// own: it is written only by `Patch`, one map register per key. A v10 build
/// cannot decode a `Patch` whose `ref` has a prefix it does not know, and
/// refuses it as an invalid op; it never receives one, because a vault write
/// waits until every device has advertised `preferences.entity`. Every v1..v10
/// payload shape is unchanged, so the floor still does not move.
///
/// `12` changes no shape on the wire. It is the version at which the
/// canonical schema describes what it only named before (issue #439): every
/// value type a record carries (`RRule`, `SunriseTime`, `ScheduleConstraint`
/// and the rest) and every op payload the entity registry does not declare,
/// field by field. A field added to one of them now moves the fingerprint.
/// The payloads a v11 build writes are the payloads a v12 build writes, so
/// the floor does not move.
///
/// `13` adds eight optional fields to the Attachment record, the original's
/// `width` and `height` and six `thumbnail_*` fields, and their feature,
/// `attachment.thumbnail` (issue #346, ADR-0053). An attachment without a
/// thumbnail encodes exactly as before. A v12 build keeps the fields as
/// unknowns and writes them back unchanged, and refuses to write attachments
/// once the vault requires the feature. Every v1..v12 payload shape is
/// unchanged, so the floor still does not move.
///
/// `14` gives every registered field a conflict class and adds the rules the
/// classes follow to the schema: the terminal task states, the precedence
/// among concurrent writes, and that a generated write yields (ADR-0065 §3).
/// It also adds two optional keys to `Patch`, `parents` and `group`
/// (ADR-0065 §1, §6), which no build writes yet. A `Patch` without them
/// encodes exactly as before, and a v13 build keeps them as unknown keys.
/// Every v1..v13 payload shape is unchanged, so the floor still does not
/// move.
///
/// `15` retypes six fields from a bare instant to a `SunriseTime` (issue
/// #506, ADR-0066 §1): `Routine.starts_at`, `ends_at`, `paused_until` and
/// `last_completed_at`, `RRule.until`, and `Stream.paused_until`, each a
/// `CompatTime`: an instant is still written as the bare timestamp, and
/// every other kind tagged. A routine time a v14 build cannot read (a
/// floating anchor, an all-day end, a non-instant pause) is written only into
/// a vault that requires the feature `routine.civil_times`, which a v14 build
/// lacks and so stops writing routines; a routine whose times all have a
/// bare instant is written as one, so a v14 build reads it as it always did.
/// A v14 payload still decodes, its bare instants read as zoned in the
/// routine's zone, so the floor does not move. It also hashes each
/// feature's `retyped` fields.
///
/// `16` adds one optional field to the Task record, `sort_order`, a
/// fractional-index key (issue #340): a task's place in a hand-arranged
/// list. A task nobody placed omits it and encodes exactly as before. A v15
/// build keeps the key as an unknown field and writes it back unchanged in
/// its own full-state ops, so it needs no feature: an older device keeps
/// writing tasks, and only shows them in its own order. Every v1..v15
/// payload shape is unchanged, so the floor does not move.
///
/// `17` adds the `svw_` saved-view entity (issue #341), written only by
/// `Patch`, its value types (`ViewFilter`, `PriorityRange`, `DateWindow`)
/// and lossless enums (`ViewKind`, `ViewSort`, `WindowField`), and its
/// feature, `saved_view.entity`. A v16 build cannot decode a `Patch` naming a
/// prefix it does not know, so none is written until every device has
/// advertised the feature. Every v1..v16 payload shape is unchanged, so the
/// floor does not move.
///
/// `18` adds the structural feature `core.field_ops` (ADR-0065 §7): once a
/// vault requires it, every command writes `Patch` naming its writer's heads,
/// and a multi-entity commit is a group of them. No shape changes: `parents`
/// and `group` arrived in `14`, and a v17 build folds a `Patch` with them as
/// this one does. A v17 build lacks the feature, so it stops writing entities
/// in a vault that requires it and goes on applying what it receives. Every
/// v1..v17 payload shape is unchanged, so the floor does not move.
///
/// `19` makes a stream optional (ADR-0046, issue #332). `Task.stream_id`,
/// `Block.stream_id` and `TaskTemplate.stream_id` become `Option`s; "no
/// stream" is still written as the legacy Inbox reference every older build
/// reads as its Inbox, and that reference reads back as no stream, so the
/// wire shape of the three fields does not change. `Task` gains `triaged_at`
/// and `Stream` gains `rehomed_to`, both optional and absent when unset, and
/// `ViewFilter` gains `no_stream`, absent when false. A v18 build keeps all
/// three as unknown fields and writes them back unchanged, so none needs a
/// feature: an older device keeps writing tasks, reads a stream-less task as
/// an Inbox task, and reads a re-homed stream's late dependents in the
/// deleted stream until it updates. Every v1..v18 payload shape is
/// unchanged, so the floor does not move.
///
/// `20` gives a task a plan and two deadlines (ADR-0047, issue #334).
/// `Task.planned_at` and `Task.hard_due_at` are the old `scheduled_at` and
/// `due_at`, and keep those wire keys, which every older build reads with
/// these meanings (ADR-0047 clarification C1); `Task.target_at`, the soft
/// deadline, is new and absent when unset. `ViewFilter` gains `lateness`,
/// absent when empty, and `WindowField` the spelling `target`. A v19 build
/// keeps each as an unknown field or value and writes it back unchanged, so
/// none needs a feature: an older device keeps writing tasks, and reads a
/// target-only task as undated until it updates. Every v1..v19 payload shape
/// is unchanged, so the floor does not move.
///
/// `21` adds what the triage queue writes (ADR-0047 §3–§4, issue #335):
/// `Task.cancel_reason`, a Drop's reason, and `Task.late_acknowledged_at`, a
/// Keep, both absent when unset. A backdated completion is the
/// `completed_at` field every build since `DOC_SCHEMA_V` 2 decodes. A v20
/// build keeps the two new fields as unknown fields and writes them back
/// unchanged, so neither needs a feature. Every v1..v20 payload shape is
/// unchanged, so the floor does not move.
///
/// `22` gives a routine a series (issue #331,
/// `docs/02-domain/routines-and-recurrence.md` §Edit scope): `Routine`
/// gains `split_from`, the series root a routine split off by an edit "this
/// and future" continues, absent when unset, and its feature,
/// `routine.series`, which an op carrying it uses: a build that did not read
/// it would key the continuation's occurrences on the wrong id and generate
/// them twice, so no split is written until every device has advertised it.
/// `Task` gains `hard_constraint_violated`, absent when false, which a v21
/// build keeps as an unknown field and writes back unchanged, so it needs no
/// feature. Every v1..v21 payload shape is unchanged, so the floor does not
/// move.
///
/// `23` adds the control family `DeviceRevokeByIdentity` (ADR-0058, issue
/// #454): a device revocation signed by the account identity in force, which
/// the revocation fold never gates and whose revoker the discount never
/// removes. Its feature, the structural `core.revoke_authority`, names it, and
/// the op is emitted only into a vault that requires it, because a build
/// that cannot read it parks it and would fold a different register. Every
/// v1..v22 payload shape is unchanged, so the floor does not move.
///
/// `24` adds the eight optional Block fields of
/// `docs/02-domain/time-blocks.md` §Fields (issue #1147), each absent when
/// unset: `kind` and `source`, lossless enums (`BlockKind`, whose unknown
/// value reads as `fixed`, and `BlockSource`); a recurring block's `rrule`,
/// `exceptions` (a map of `BlockException` registers, one per occurrence key)
/// and `split_from`; and `location`, `notes` and `external_id`. An op carrying
/// `rrule`, `exceptions` or `split_from` uses the new feature
/// `block.recurrence`: a v23 build keeps them as unknown fields but draws the
/// block as its anchor alone, so none is written until every device has
/// advertised it. The other five a v23 build keeps and writes back unchanged,
/// so they need no feature. Every v1..v23 payload shape is unchanged, so the
/// floor does not move.
///
/// `25` adds the Block's `occurrence_tasks` (#1162), an OR-set of `[occurrence-key,
/// entity-ref]` pairs, behind the new feature `block.occurrence_tasks`: a v24 build
/// keeps it unknown and shows no task on the occurrence. The floor does not move.
///
/// `26` adds the Place entity (`plc_`, tag `place`, #1128, ADR-0051), written
/// only by `Patch` behind the new feature `place.entity`, and the optional
/// `at_place` list of `plc_` refs on `ScheduleConstraint`. A v25 build keeps
/// `at_place` as an unknown field, where it restricts nothing, which is what
/// an unknown place evaluates to anyway, so it needs no feature. The floor
/// does not move.
///
/// `27` adds the feature `stream.civil_times` (#788): a stream op whose
/// `paused_until` is `floating`, `zoned` or `all_day` uses it, and is written
/// only into a vault that requires it. An instant expiry is still the bare
/// timestamp every build reads, so no payload shape changes and the floor
/// does not move.
///
/// `28` adds the control family `DeviceRevokeWithdraw` (ADR-0056, issue
/// #383): a device withdrawing its own revocation of another, which the
/// revocation fold reads as the head of that sender's pair. Its feature, the
/// structural `core.revoke_withdraw`, names it, and the op is emitted only
/// into a vault that requires it, because a build that cannot read it parks
/// it and would keep the device revoked. Every v1..v27 payload shape is
/// unchanged, so the floor does not move.
///
/// `29` adds `upcoming` to `ViewKind` (#1229), unknown to v28: no feature or floor.
///
/// `30` adds the control family `DeviceRevokeWithdrawByIdentity` (ADR-0058 §6,
/// issue #1239): the account identity in force withdrawing its own authority
/// revocation, which the revocation fold reads in the sender's authority pair.
/// Its feature, the structural `core.revoke_withdraw_authority`, names it, and
/// the op is emitted only into a vault that requires it, because a build that
/// cannot read it parks it and would keep the device revoked. Every v1..v29
/// payload shape is unchanged, so the floor does not move.
///
/// `31` adds the Shift entity (`shf_`, tag `shift`, #1244, ADR-0073), written
/// only by `Patch` behind the new feature `shift.entity`, and the Routine's
/// `shift_policy`, a lossless string enum behind the new feature
/// `routine.shift_policy`. `pause` is never written, so a routine that keeps
/// it encodes as it did at v30; a v30 build keeps any other value as an
/// unknown field and writes it back verbatim. The floor does not move.
///
/// `32` adds the control family `ShareGrant` (#1318,
/// `docs/03-crypto/sharing-with-others.md`): the account's record of one
/// Stream shared with one Person, carrying the sealed viewer grant and the
/// recipient key a rotation re-seals to. It needs no feature: it writes no
/// entity, and a build that cannot read it parks it and only fails to
/// re-seal the share, which a device without `ID_S_priv` cannot do either.
/// Every v1..v31 payload shape is unchanged, so the floor does not move.
///
/// `33` adds the control families `ShareRevoke` and `ShareDecline` (#1325),
/// which end a share, `ShareResealRequest`, by which a device without
/// `ID_S_priv` names the shares a holder is to re-seal its epoch to, and the
/// `reseal` flag on `ShareGrant`, absent when false, which marks a grant that
/// carries a share forward rather than sharing anew. A v32 grant decodes as
/// fresh, which every v32 grant made by `share_stream` is. A v32 build parks
/// the three new families, so its own rotation still re-seals to a share they
/// ended; no client shares yet. The floor does not move.
///
/// `34` adds the control families `StreamWriterCert` and `StreamShareGrant`
/// (ADR-0076, #1336), logged in a shared Stream's own log rather than the
/// vault-meta stream: a device's identity-signed cert, and a copy of a
/// re-sealed grant, each beside the account's identity chain record, for a
/// recipient that reads only that Stream. They need no feature: the
/// account's own replicas store nothing from either, and a v33 build parks
/// them at no cost to itself. The floor does not move.
///
/// `35` adds the control family `DeviceReadBound` (ADR-0078, #1246): a
/// replica's claim that its own revocation fold bounded a device's reads,
/// from one ordinary revocation pair, which a receiver believes while the
/// sender has no revoker and the pair is live in its own ledger. Its feature,
/// the structural `core.read_bound`, names it, and the op is emitted only into
/// a vault that requires it. A v34 build parks it and keeps the bound it had.
/// Every v1..v34 payload shape is unchanged, so the floor does not move.
///
/// `36` adds `unplanned` to `ViewKind` (#1416), unknown to v35, which keeps
/// such a view verbatim and evaluates it to no tasks: no feature or floor.
///
/// `37` rebuilds the routine (#1465). `TaskTemplate` gains `target_offset` and
/// `hard_due_offset`, each a `CivilOffset`, under the feature
/// `routine.deadlines`; `Frequency` gains `AFTER_COMPLETION` and `RRule` gains
/// `unit`, under `routine.after_completion` (ADR-0082). `Routine` loses
/// `skip_dates`, which nothing wrote since skips have keys, `split_from`, and
/// the four streak fields, which the keys add up to. A v36 build defaults
/// every field that is gone, and a v37 one keeps what it wrote in them as
/// unknown fields: the root a split routine names is still what its
/// occurrences are keyed on. The floor does not move.
///
/// `38` adds `held_by` to `KeyEnvelope` (#1550), absent when empty: the devices
/// known to hold the key, which a recipient records so that it does not write
/// under a key a revoked device planted. A v37 build ignores the field and
/// stores the key as it always did: no feature or floor.
///
/// `39` adds `Task.never_stale` (#1473), omitted when false. A v38 build keeps
/// it as an unknown field and still calls the task stale: no feature or floor.
///
/// `40` lets `Routine.starts_at` be `all_day` (#1480). An older build applies
/// the op, reads the anchor as midnight and generates there. So the feature
/// `routine.all_day` refuses the write while a current device lacks it; no
/// floor.
///
/// `41` adds `after` and `identity` to `KeyEnvelope` (#1600), which a v40 build
/// ignores. `42` adds the control family `DeviceKeyRequest` (#1622, ADR-0088), which a
/// v41 build parks: it answers no request. Neither needs a feature or a floor.
///
/// `43` adds the control family `IdentityFollow` (#1642, ADR-0089). A v42 build parks it
/// and goes on ranking replacements of the account identity as before: no feature or floor.
pub const DOC_SCHEMA_V: u16 = 43;

mod fingerprint;
#[cfg(test)]
use fingerprint::hex32;
pub use fingerprint::{
    doc_schema_fingerprint, doc_schema_fp_prefix, DOC_SCHEMA_FINGERPRINTS, DOC_SCHEMA_FP_DOMAIN,
    DOC_SCHEMA_FP_FIRST, DOC_SCHEMA_FP_PREFIX_LEN,
};

/// Lowest [`DOC_SCHEMA_V`] this build can still interpret.
///
/// An envelope below the floor is refused: its entity shapes predate anything
/// this build knows how to read. An envelope at or above it is accepted —
/// forward compatibility is the whole point of splitting the two versions.
///
/// Still `1` even though [`DOC_SCHEMA_V`] is `2`, because a v1 payload really
/// does still decode. The floor moves only when a shape stops being readable,
/// never merely because a newer one exists.
pub const DOC_SCHEMA_FLOOR: u16 = 1;

/// Crypto suite version constant (AEAD, signature, KDF, HPKE choices).
///
/// `2` is ADR-0024: Stream keys stopped being derived from the vault root and
/// became independently random per `(stream_id, epoch)`, distributed by RFC
/// 9180 HPKE Base envelopes (DHKEM(X25519,HKDF-SHA256) / HKDF-SHA256 /
/// ChaCha20-Poly1305), and device certs became identity-signed rather than
/// self-signed. None of the *primitives* changed — which is why
/// [`ENVELOPE_FORMAT_V`] does not move — but the key schedule they are applied
/// to did, and that is what this constant names.
///
/// `3` re-derives the blob-chunk nonce. It was
/// `BLAKE3.derive_key("sunrise.blob_chunk_nonce.v1", blob_key ||
/// u32_be(chunk_idx))`, with `chunk_count` bound in the chunk's AAD and
/// nowhere else — and AAD does not enter the keystream. Two different
/// chunkings of one plaintext under one `blob_key` therefore shared a
/// keystream. The derivation now hashes the chunk AAD itself
/// (`"sunrise.blob_chunk_nonce.v2"`, `blob_key || chunk_aad`), so everything
/// the AAD distinguishes the nonce distinguishes too, by construction rather
/// than by two definitions being kept in step. No primitive changed, which is
/// again why [`ENVELOPE_FORMAT_V`] does not move: the key schedule did.
///
/// Nothing is deployed, so no blob sealed under `2` exists to migrate. A `2`
/// chunk is simply unopenable here, and that is the intended behaviour of a
/// suite bump.
///
/// `4` splits the AAD of the account identity's two wrapped halves. Both
/// `ID_S_priv` and `ID_D_priv` were sealed under
/// `"sunrise.local_identity.identity.v1" || identity_id`, so either blob opened
/// under the other's domain and the `identity` row's two columns were
/// interchangeable to the AEAD. They are now
/// `"sunrise.local_identity.identity.sign.v2"` and
/// `"sunrise.local_identity.identity.dh.v2"`.
///
/// [`STORAGE_V`] deliberately does **not** move for it. The change is to the
/// wrapping domain of two blobs and to no table shape, and `STORAGE_V` is
/// defined as the id of the last migration
/// (`sunrise_storage::migrations::current_storage_v`, asserted equal to this
/// constant), so bumping it would mean writing a migration with no DDL in it.
/// A vault written under the shared domain simply does not open here, which is
/// what a suite bump is supposed to do and what the absence of any deployment
/// makes free.
///
/// `5` changes how a `DeviceCert` carries its body. It was a nested CBOR map,
/// so a verifier parsed it and re-encoded the parse to rebuild the signature
/// input — checking the signature against a *re-encoding* rather than against
/// the bytes that arrived. Every parse/encode asymmetry was therefore a
/// verification gap. The body now travels as an opaque `bstr` and the signature
/// covers exactly those bytes, which is the construction COSE uses for its
/// protected header. This is a change to how a signature input is built, which
/// is what this constant names; the signature algorithm is unchanged.
pub const CRYPTO_SUITE_V: u16 = 5;

/// Local storage schema version. Per-device; never appears on the wire.
///
/// `17` was migration `0017_key_hierarchy.sql`: the `identity` table, the
/// re-keyed `stream_keys`, `deferred_ops`, and the device/revocation columns
/// ADR-0024 needs.
///
/// `18` is migration `0018_key_envelope_recipients.sql`, which adds the index
/// of which device has been sent which `(stream, epoch)` key. That question was
/// unanswerable from the database before — the recipient lives inside the
/// `key_envelope` op's sealed payload — and nothing needed to ask it while
/// every device held `ID_D_priv` and could open the identity copy of any
/// envelope it was left out of. Removing `ID_D_priv` from `PairingPayload`
/// removes that fallback, so `Engine::backfill_key_envelopes` has to know what
/// is actually missing, and this table is what it reads.
///
/// `19` is migration `0019_identity_minted_by.sql`. 0018 left one hole open in
/// terms: a device paired while this constant read `17` had wrapped the
/// account's `ID_D_priv` into its own `identity` row, kept it through the
/// upgrade, and went on opening the identity-sealed copy of every rotated
/// epoch. Clearing the column needed a way to tell that device from the
/// account's *creator*, on which the same column holds the only copy of the
/// key. `stream_keys.source` already carried the answer -- only the creator
/// mints the vault-meta stream's first epoch -- so 19 reads it, records the
/// minting device on the `identity` row, and clears the column everywhere
/// else.
///
/// `20` is migration `0020_relay_revocation_intents.sql`, the queue that
/// carries the relay's half of a revocation. A `device_revoke` op is sealed
/// under the vault-meta Stream key and the relay holds no Stream keys, so the
/// relay has to be told out of band; `revoke_device` must work with no network,
/// because a device that is gone is the whole scenario, so the telling cannot
/// be part of the command. The row is what remembers it is owed.
///
/// `21` is migration `0021_ops_by_ts.sql`, an index on `ops (ts_ms)`. The HLC
/// restore at open (`Engine::prime_hlc`, ADR-0036) reads the greatest stamp in
/// the op log, and `ops` carried no index on that column, so every open ran two
/// full scans of the widest table in the vault, decrypting it a page at a time.
/// Measured at 18.1 ms for a 10k-op log, 183 ms at 100k and 2.01 s at 1M;
/// with the index, about 60 us at all three.
///
/// `22` is migration `0022_identity_transition.sql`. The account identity
/// stopped being a value and became a chain: `identity_transitions` holds one
/// append-only row per absorbed transition, and `identity.genesis_identity_id`
/// is the fixed point the chain is folded from. `identity.identity_id` could
/// not serve as that anchor — it is the identity *in force*, so it moves on
/// every transition, and replicas at different points in the chain would fold
/// from different starts and disagree about who the account is.
///
/// `23` is migration `0023_identity_chain_verification.sql`. 22 built the chain
/// and left it unverifiable: the fold needs `(identity_id, ID_S_pub)` per link
/// to check each transition's `prev_sig`, and the *genesis* key is in no row
/// once `identity.id_s_pub` moves to the successor -- `identity_id` is a
/// one-way derivation of it. It also needs the two digests the signatures are
/// taken over, which were inside the payload blob, so the fold would have had
/// to CBOR-decode a roster on every link at every open.
///
/// `24` is migration `0024_attachment_upload.sql`, which makes an attachment's
/// bytes reachable from a second device (issue #176). It adds
/// `attachments.ciphertext_hash` — the only thing that names a blob on the
/// relay, since `finalize` content-addresses by the ciphertext and
/// `content_hash` covers the plaintext — and `blob_uploads`, the durable queue
/// of blobs whose chunks are sealed locally and not yet committed upstream.
/// The queue is a table rather than a direct call for the reason 0020's is:
/// attaching a file has to work offline.
///
/// `25` is migration `0025_blob_fetch_requests.sql`, the other half of that
/// route (issue #227). 24 made a blob *reachable*; the 10 MiB auto-fetch
/// threshold in `docs/02-domain/attachments.md` §Lazy fetch then decided which
/// blobs were actually reached, and nothing carried the rest — an attachment
/// over the threshold was unreachable on every device but the one that sealed
/// it. `blob_fetches` is the durable record of "the user pressed Download on
/// this one", read by the sync driver, which holds the transport, and it
/// carries the document's `partial` cache state for a transfer the user
/// cancelled.
/// `26` is migration `0026_device_admitted_after_revocation.sql`, which keeps a
/// signal the core had and only logged (issue #144). `DeviceCertPublish`
/// already recognises a device id this vault has never seen arriving in an
/// account that has revoked something, and emitted
/// `core.device.admitted_after_revocation` about it; the column is the same
/// answer written down, because the predicate is about the moment the cert
/// applied and nothing else in the schema can reconstruct that afterwards. It
/// feeds the device list on every client rather than an operator's NDJSON.
///
/// `27` is migration `0027_device_revoke_ops.sql`, the ledger that turns
/// `device_revocations` from a running upsert into a fold (issue #82,
/// ADR-0041). Keeping every `device_revoke` op is what lets a replica skip one
/// whose sender the account had already revoked without the answer depending on
/// which of the two ops it saw first, and what lets a skipped op be folded again
/// when somebody revokes that sender's revoker and the gate stops reading the
/// sender as revoked. A cut correction is not that: the gate reads no cut.
///
/// `28` is migration `0028_device_read_bounds.sql`, which separates the read
/// bound from the register 27 made derived. The register answers "is this
/// device currently called revoked?", which has to converge and therefore has
/// to be a fold that can take a row back out; the four key-distribution sites
/// ask "is this device read-bounded?", which has to be monotone or it is not a
/// bound. One table could not be both, so the second question gets its own
/// ratchet — never deleted for a device this replica holds a cert for — and an
/// unwound revocation stops handing the device back every epoch the vault
/// mints (ADR-0041 §Decision 1 records the unwind; this is its read half).
///
/// `29` is migration `0029_stream_key_senders.sql`, which records which devices
/// delivered each Stream key this vault absorbed (issue #280, ADR-0041
/// §Decision 4). A key a read-bounded device delivered is still stored, so
/// every op sealed under it stays readable, and it is never the key this
/// device writes under.
///
/// `30` is migration `0030_read_bounds_from_sponsor.sql`, which marks the read
/// bounds a paired device adopted from its sponsor's pairing grant (issue
/// #282). A device that paired used to start with no bound and learn the
/// revocations from the relay in whatever order it had them, which left it the
/// weakest replica in the account; it now starts with its sponsor's bound, and
/// the mark keeps the orphan release from taking an adopted bound back before
/// the device's cert arrives.
///
/// `31` is migration `0031_parked_ops.sql`, which parks a verified op whose
/// inner kind this build does not know instead of dropping it as corruption
/// (issue #320, ADR-0045 §4). The op is kept in `ops`, unapplied, and counts
/// toward the sync cursor; `parked_ops` marks it and orders its replay after
/// an upgrade. Unlike `deferred_ops` it has no TTL and no cap, because what it
/// holds has been verified and cannot be fetched again.
///
/// `32` is migration `0032_routine_rrule_blob.sql`, which stores a routine's
/// recurrence rule as canonical CBOR beside its RFC 5545 text (issue #321,
/// ADR-0045 §6). A `FREQ`, `BYDAY` or `WKST` value this build does not know is
/// now kept verbatim, and a raw value holding `;`, `,` or `=` cannot survive
/// the text form; the blob holds any string. Schema-only: rows written before
/// it read their text, which only ever held known values.
///
/// `33` is migration `0033_field_merge_state.sql`, which adds the per-field
/// merge state of ADR-0044 (issue #319): one register per field, the per-key
/// registers of a map field, an add-wins observed-remove set per set field,
/// and the deltas of a counter. The entity rows become its read projection.
/// Schema-only: an entity the vault already held is seeded from its row the
/// first time an op touches it.
///
/// `34` is migration `0034_op_chain.sql`, which adds the per-device op chains
/// of ADR-0043 (issue #325): each op's `op_hash` and running chain root on
/// `ops`, what the writer has listed in envelope field 15, the ops a later op
/// named that this replica does not hold, the peer frontier entries it could
/// not check yet, fork evidence, and digest disagreements. Schema-only: the
/// hashes and roots of rows already held are computed from their envelopes
/// the first time each device's prefix is folded.
///
/// `35` is migration `0035_op_log_compaction.sql`, which adds client op-log
/// compaction (issue #330, ADR-0059): a per-`(stream, device)` floor below
/// which ops are covered by the merge state and the floor's chain root, the
/// last frontier each peer published in its stream digest, and the latest
/// snapshot record per stream. Schema-only: a vault without a floor reads its
/// prefix from seq 1, exactly as before.
///
/// `36` is migration `0036_vault_features.sql`, the folds of the two feature
/// control ops (issue #324, ADR-0045 §7–§8): the vault's grow-only set of
/// required feature ids, and each device's latest list of supported ones.
/// Schema-only: both start empty, which is what a vault no feature-aware build
/// has written to means.
///
/// `37` is migration `0037_preferences.sql` (issue #337, ADR-0050): the
/// projection of the vault's one `Preferences` entity, and this device's
/// preference overlay. Schema-only: both start empty, and every key then
/// resolves to its default, which is what a vault with no preferences means.
///
/// `38` is migration `0038_attachment_thumbnails.sql` (issue #346, ADR-0053):
/// eight nullable `attachments` columns for the thumbnail and dimensions, and
/// the device-local `blob_cache` index the LRU reads, with
/// `blob_cache_backfill`, the record that the one pass indexing blobs from
/// before the index has run. Schema-only: every new column is NULL and both
/// tables start empty.
///
/// `39` is migration `0039_entity_versions.sql` (ADR-0065, issue #447): the
/// version DAG of every mergeable entity (`entity_versions` and each
/// version's causal frontier, `entity_frontier`), the concurrent writes a
/// register keeps (`register_losers`), the members of a group waiting for the
/// rest (`pending_groups`), and `projection_rebuild`, the record of the last
/// full rebuild of the projection. Schema-only: every table starts empty, and
/// the first `Core::open` after it fills them by rebuilding the projection
/// from the op log, because `projection_rebuild` holds no row.
///
/// `40` is migration `0040_search_indexes.sql` (issue #345, ADR-0052): the
/// task-only `search_idx` is dropped for two full-text indexes over every
/// searchable kind, `search_words` (words, stemmed only for English) and
/// `search_tri` (trigrams, for CJK and substrings), keyed through
/// `search_docs`, with `search_meta` recording how they were built. Not
/// schema-only in effect: no `search_idx` row is carried, and the first
/// `Core::open` after it rebuilds both indexes from the entity rows, because
/// `search_meta` holds no row.
///
/// `41` is migration `0041_civil_times.sql` (issue #506, ADR-0066 §2): every
/// `SunriseTime` column gains a `*_civil` sidecar holding the wall-clock value a
/// civil kind means, so a read never re-derives it from the index key, and
/// the routine's anchor, end, pause and last completion and the stream's
/// pause gain the `_kind` and `_tz` sidecars the task times have, back-filled
/// with what their bare instants meant. Not schema-only in effect: no civil
/// value is computed in SQL, and the first `Core::open` after it rebuilds the
/// projection from the op log, which carries each civil value as written,
/// because the fold's version moved with it.
///
/// `42` is migration `0042_task_sort_order.sql` (issue #340): a task's place in
/// a hand-arranged list, `tasks.sort_order`, NULL for a task nobody placed,
/// and the index a stream's list in manual order reads. Schema-only in what
/// it writes; the first `Core::open` after it rebuilds the projection,
/// because the fold's version moved with it, which moves a key a build
/// before it kept as an unknown field into the column.
///
/// `43` is migration `0043_saved_views.sql` (issue #341): `saved_views`, the
/// projection of the `SavedView` entity, empty. Schema-only: no build before
/// it folded a saved-view op, and one it parked replays through the full
/// apply path at the first open of this build, which changes `DOC_SCHEMA_V`.
///
/// `44` is migration `0044_optional_stream.sql` (issue #332, ADR-0046): the
/// `stream_id` of `tasks`, `blocks` and `routines` becomes nullable, without
/// its foreign key, and every value naming the old Inbox sentinel becomes
/// NULL; the sentinel's synthetic `streams` row is deleted; `tasks` gains
/// `triaged_at_ms` and `streams` gains `rehomed_to`. The three tables are
/// rebuilt to drop the constraints, their bindings carried across. The first
/// `Core::open` after it rebuilds the projection, because the fold's version
/// moved with it.
///
/// `45` is migration `0045_task_deadlines.sql` (issue #334, ADR-0047 §1):
/// the `scheduled_at_*` columns of `tasks` become `planned_at_*` and the
/// `due_at_*` ones `hard_due_at_*`, value and kind unchanged, and
/// `target_at_*` columns are added, NULL for every task, with an index. The
/// first `Core::open` after it rebuilds the projection, because the fold's
/// version moved with it, which moves a target a build before it kept as an
/// unknown field into its column.
///
/// `46` is migration `0046_task_triage.sql` (issue #335, ADR-0047 §4):
/// `tasks.cancel_reason` and `tasks.late_acknowledged_at_ms`, NULL for every
/// task. The first `Core::open` after it rebuilds the projection, because the
/// fold's version moved with it.
///
/// `47` is migration `0047_routine_series.sql` (issue #331): `routines` gains
/// `split_from`, the series root a split routine continues, NULL for every
/// existing routine, and `tasks` gains `hard_constraint_violated`, 0 for
/// every existing task. Schema-only in what it writes; the first
/// `Core::open` after it rebuilds the projection, because the fold's version
/// moved with it, which moves either value a build before it kept as an
/// unknown field into its column.
///
/// `48` is migration `0048_device_revoke_authority.sql` (issue #454,
/// ADR-0058 §3): `device_revoke_ops` gains `authority_identity_id` and
/// `authority_sig`, NULL on every existing row, and the identity it names
/// joins the row's identity, so the table is rebuilt with that identity as a
/// unique index; `device_revocations` gains `by_authority`, 0 on every
/// existing row. No row is otherwise rewritten, and no projection moves.
///
/// `49` is migration `0049_block_series_fields.sql` (issue #1147): `blocks`
/// gains `kind`, `rrule_cbor`, `exceptions`, `split_from`, `location`,
/// `notes`, `source` and `external_id`, NULL for every existing block.
/// Schema-only in what it writes; the first `Core::open` after it rebuilds
/// the projection, because the fold's version moved with it, which moves any
/// of them a build before it kept as an unknown field into its column.
///
/// `50` is migration `0050_planner_commit_inverse.sql` (issue #1158):
/// `planner_commits` and `planner_commit_fields`, the local-only inverse of
/// each planner commit that `plan_undo` restores from. Both start empty; no
/// row is rewritten and no projection moves.
///
/// `51` is migration `0051_block_occurrence_tasks.sql` (#1162): `block_tasks` gains
/// `occurrence_key` in its primary key, empty (the whole block) on every existing row.
///
/// `52` is migration `0052_places.sql` (#1128, ADR-0051): `places`, the Place
/// entity's projection. It starts empty; no row is rewritten.
///
/// `53` is migration `0053_device_revoke_ops_kind.sql` (#383, ADR-0056 §2):
/// `device_revoke_ops` gains `kind`, `revoke` on every existing row, and the
/// column joins the row's unique identity, so a revocation and a withdrawal at
/// one stamp are two rows. No row is otherwise rewritten, and no projection
/// moves.
///
/// `54` is migration `0054_shift.sql` (#1244, ADR-0073): `shifts`, the Shift
/// entity's projection, which starts empty, and `routines.shift_policy`,
/// `pause` on every existing row. No row is otherwise rewritten.
///
/// `55` is migration `0055_relay_reinstatement_intents.sql` (#1299, ADR-0056
/// §5): `relay_reinstatement_intents`, the local queue that asks the relay to
/// accept a device whose revocation this device withdrew. It starts empty; no
/// row is rewritten and no projection moves.
///
/// `56` is migration `0056_share_keys_and_relay_grants.sql` (#1335):
/// `held_share_keys`, the Stream keys accepted share grants sealed to this
/// account, apart from `stream_keys`, and `share_relay_grants`, the relay
/// viewer grant ids this device registered for its outgoing shares. Both
/// start empty; no row is rewritten and no projection moves.
///
/// `57` is migration `0057_shared_stream_readers.sql` (#1337, ADR-0076):
/// `shared_stream_readers`, `shared_stream_identities`,
/// `shared_stream_writers` and `shared_stream_pending`, what a recipient
/// believes about each shared Stream it reads and the envelopes of one still
/// waiting on a cert or a key. All four start empty; no row is rewritten and
/// no projection moves.
///
/// `58` is migration `0058_ops_by_stream_inner_kind.sql` (#1339): the index
/// `ops_by_stream_inner_kind` on `ops (stream_id, inner_kind)`, and
/// `share_named_streams`, every Stream id a share grant in the log has named,
/// which starts with one empty-blob row meaning "any Stream" where the log
/// already holds a grant. No row is otherwise rewritten and no projection
/// moves.
///
/// `59` is migration `0059_shared_stream_pending_by_envelope.sql` (#1346):
/// `shared_stream_pending` is rebuilt keyed by the envelope's bytes as well
/// as the device and `seq` it claims, so an unverified envelope no longer
/// shadows another that claims the same ones. Every waiting row is copied as
/// it is; no projection moves.
///
/// `60` is migration `0060_device_read_bound_claims.sql` (#1246, ADR-0078):
/// `device_read_bound_claims`, the ledger of `device_read_bound` ops, which
/// starts empty, and two columns on `device_read_bounds`, `from_claim` and
/// `claim_sent`, both 0 on every existing row. No row is otherwise rewritten
/// and no projection moves.
///
/// `61` is migration `0061_schema_history.sql`: `schema_history`, one row per
/// migration a vault runs, with the opener's clock and the commit of the build
/// that ran it. The batch that adds it records itself and every migration
/// before it in the batch; no row is otherwise rewritten and no projection
/// moves.
///
/// `62` is migration `0062_own_seq_floor.sql` (#1460, ADR-0079):
/// `own_seq_floor`, the sequence numbers a restore must not hand out again,
/// which starts empty. No row is otherwise rewritten and no projection moves.
///
/// `63` is migration `0063_search_terms.sql` (#1492): `search_terms`, the
/// words search corrects a typo to. It starts empty and is written with both
/// full-text indexes at the next open, whose layout version changed. Not wire.
///
/// `64` is migration `0064_routine_derived_columns.sql` (#1465): `routines`
/// loses `skip_dates`, `streak_counter`, `split_from` and the four columns of
/// `last_completed_at`. The next open folds the vault again, which moves what
/// an older build wrote in those fields to `extra`.
///
/// `65` is migration `0065_pin_repairs.sql` (#1538, ADR-0084): `pin_repairs`,
/// what this device remembers of the snapshot records the relay pins, which
/// starts empty. No row is otherwise rewritten and no projection moves.
///
/// `66` is migration `0066_blob_lifecycle.sql` (#1490): `blob_staging`,
/// `blob_removals` and `blob_returns`, which start empty, `blob_checks`, which
/// starts with every attachment's blobs, `blob_cache.complete`,
/// `blob_uploads.last_error` and two indexes over `attachments`. All local to
/// the device; no row is rewritten and no projection moves. Not wire.
///
/// `67` is migration `0067_task_never_stale.sql` (#1473): `tasks.never_stale`,
/// 0 for every existing row. The rebuild `FOLD_V` 13 forces fills it.
///
/// `68` is migration `0068_stream_key_holders.sql` (#1558, ADR-0041
/// §Decision 4): `stream_key_holders`, one row per statement that a device
/// holds a Stream key, with who made it. It is filled from
/// `stream_key_senders` and `key_envelope_recipients`, which stay and are no
/// longer read. No projection moves, nor with `69` and `70`, which add the tables of
/// `0069_stream_key_revocations.sql` (#1600) and `0070_key_requests.sql` (#1622).
///
/// `71` is migration `0071_identity_follows.sql` (#1642). No projection moves.
pub const STORAGE_V: u16 = 71;

#[cfg(test)]
mod tests;
