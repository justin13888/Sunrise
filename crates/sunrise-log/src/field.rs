//! The log-field allowlist — the redaction rule, expressed as data.
//!
//! Per `docs/10-cross-cutting/logging.md` §6, a Sunrise log record may only
//! carry context under keys drawn from a fixed allowlist. Everything else is
//! assumed to be plaintext user data until proven otherwise, and is refused.
//!
//! `tracing` supplies the transport, the levels, and the values; this module
//! supplies the *vocabulary*. [`crate::RedactionLayer`] enforces it: an event
//! from a `sunrise_*` target carrying a field name outside [`ALLOWED`] never
//! reaches a subscriber.
//!
//! Adding a key here is a deliberate act — it asserts that values under that
//! name can never be user-authored content.

/// Field names permitted on events emitted from `sunrise_*` targets.
///
/// **Sorted**; [`is_allowed`] binary-searches it and a unit test asserts the
/// ordering, so insertions must keep it sorted.
///
/// Grouped by role in the comments below; the array itself is one flat sorted
/// run because that is what makes the lookup cheap.
pub static ALLOWED: &[&str] = &[
    // --- per-device entity hashes: `BLAKE3(id || device_log_salt, 4)` hex ---
    "account_h",
    // --- structural enums (never content) ---
    "action_kind",
    "aead_alg",
    // --- versions / build identity ---
    // The app's build number and commit as its Info.plist states them
    // (`CFBundleVersion`, `SunriseCommit`), on `app.start`. Build metadata
    // the app was compiled with, never anything a user wrote.
    "app_build",
    "app_commit",
    "app_v",
    "attachment_h",
    // --- counters, sizes, latencies ---
    "attempt",
    // The sender's per-session outbox batch counter, not an entity id. It is
    // minted by the client, restarts at 1 on every reconnect, and names
    // nothing outside one live session — which is also why the relay refuses
    // to dedup on it. Carved out of the `_id` rule by `NOT_ENTITY_IDS`.
    "batch_id",
    // Server's own listen address from operator config. Not a client IP:
    // §6.2 forbids logging peer addresses, not the socket we opened.
    "bind",
    // A truncated hex of an attachment's 16-byte blob id, like every other
    // `_h` here. The id names ciphertext the relay already holds and can
    // already correlate; what it never appears beside is the per-blob key,
    // which lives sealed inside an op envelope and is not loggable at all.
    "blob_h",
    // The relay's blob backend on its startup line: `filesystem`,
    // `temporary` or `s3`. A closed set of literals, like `storage`.
    "blobs",
    "block_h",
    // A build's commit and `-dirty` flag, as the binary passed it to
    // `sunrise_log::init`; written by the panic hook (`core.panic`). A hash
    // of the source tree, which no user wrote.
    "build",
    "cause",
    // A client address truncated to its `/24` (IPv4) or `/48` (IPv6), the
    // finest §6.2 of logging.md permits. Written only by the relay's
    // rate-limit refusal (`sunrise_server::api::ratelimit::policy::address_net`),
    // which needs to say which client it refused and must not say who.
    "client_net",
    "crypto_v",
    "delay_ms",
    "device_h",
    "doc_v",
    // --- redaction-layer self-reporting (see `RedactionLayer`) ---
    "dropped_field",
    "dropped_target",
    // Templated request target. Never a raw URI: the server takes it from
    // the matched route's template (`sunrise_server::api::observe`), and
    // [`templatize_path`] is the fallback for any future caller that only has
    // a concrete path.
    "endpoint",
    // Short hash of the entity a merge conflict is on (`core.merge.conflict`),
    // whatever its kind, which `kind` names. Same form as `task_h`.
    "entity_h",
    "epoch",
    // --- error envelope (logging.md §5) ---
    "err_code",
    "err_kind",
    // The hierarchical event name (logging.md §3). Its grammar is
    // [`crate::is_valid_name`].
    "ev",
    // --- server-minted wall-clock instants (machine time, never authored) ---
    // The deadline the relay adopted for a refreshed bearer, and the relay's
    // own arrival stamp for an op batch. Both are the server's clock talking
    // about itself; neither is derived from anything a user typed.
    "expires_at_ms",
    // A registry field name (`title`, `state`, `due`) on `core.merge.conflict`,
    // or `unknown` for one this build does not declare. A schema name, never
    // the field's value.
    "field",
    "first_seen_ms",
    "from_v",
    // --- account-identity hashes on the transition chain ---
    // `hex_short` of an `identity_id`: `issuer_h` is the chain identity that
    // verified a device cert, `head_h` the identity in force when it did. Both
    // are truncations of a public, derived value -- `identity_id` is
    // `BLAKE3.derive_key("sunrise.identity_id.v1", ID_S_pub)[..16]`, and
    // `ID_S_pub` is in every cert the account has ever published -- so neither
    // discloses anything a holder of one cert does not already have. They are
    // here because the one event that needs them, `cert_superseded_identity`,
    // is unreadable without both: "a cert was issued under a retired identity"
    // says nothing an operator can act on unless it names which, and which is
    // current.
    "head_h",
    "issuer_h",
    "kind",
    "lat_ms",
    // The epoch this vault currently holds for a stream, printed beside the
    // `epoch` an incoming envelope names so a refusal says which two numbers
    // disagreed. A locally minted `u32` counter; nothing authored reaches it.
    "live_epoch",
    // `file:line:column` of a panic, from the compiler's `Location`; written
    // by the panic hook (`core.panic`). A source path, never data.
    "loc",
    // `message` is tracing's name for the format-string body. It is
    // allowlisted because every event has one; keeping it free of plaintext
    // is the job of the `.expose()` CI gate, not of this list.
    "message",
    "method",
    "mode",
    "n_bytes",
    "n_chunks",
    "n_devices",
    // Indexed entities: a count of search docs, never their text.
    "n_docs",
    "n_dropped",
    "n_exported",
    "n_imported",
    "n_ops",
    "n_retained",
    "n_streams",
    "n_total",
    // A count of version rows compaction pruned (ADR-0065 D25), never which.
    "n_versions",
    "n_wanted",
    "note_h",
    "op_kind",
    "person_h",
    "provider",
    // A closed set of static discriminants explaining a refusal ("self",
    // "undecodable", "names_another_device", "binding"). Distinct from
    // `cause`, which carries an error's `Display`. Values under this name
    // must stay string literals chosen at the call site — the moment one is
    // interpolated from data, it belongs under `cause` instead.
    "reason",
    // Relay *hostname* — §6.2 names this as the sanctioned stand-in for a
    // client's own IP in connection diagnostics.
    "relay",
    "result",
    // Whether an SSE stream opened on a `Last-Event-ID` or cold. A bool the
    // server derives from the *presence* of that header, never from its value,
    // which is what makes it safe beside `account_h`: the ratio of resumes to
    // cold opens is the only thing it can say.
    "resumed",
    "retryable",
    "routine_h",
    // --- per-device device-id hashes on control ops ---
    // The device that signed a control op, and the device that op names as
    // its subject. Both are `hex_short` of a device id, so both are covered
    // by the §6 rule that admits a truncation in place of the full id — and
    // admitting them here is what makes `sender_id` and `subject_id`
    // forbidden, via `entity_ids_implied_by_hashes`.
    "sender_h",
    "seq",
    "sig_alg",
    // --- trace correlation (`sunrise-server`'s OpenTelemetry tracing) ---
    // The W3C trace and span ids of the sampled request a record was written
    // in, lowercase hex, so a log line joins the trace it belongs to. Random
    // ids the tracer minted, or a client's own `traceparent` trace id, which
    // names a trace and nothing else; neither names an entity, which is why
    // both are carved out of the `_id` rule by `NOT_ENTITY_IDS`.
    "span_id",
    "status",
    // The relay's metadata store on its startup line: `sqlite`, `memory` or
    // `postgres`. Never a path or a URL, which would name the host's layout
    // or carry a password.
    "storage",
    "storage_v",
    "stream_h",
    "subject_h",
    "task_h",
    "tier",
    "to_v",
    "trace_id",
    "view",
    "wire_v",
];

/// Whether `name` may appear as a field on a Sunrise log event.
#[must_use]
pub fn is_allowed(name: &str) -> bool {
    ALLOWED.binary_search(&name).is_ok()
}

/// Rewrite a request target into something loggable.
///
/// Two things happen, and both are load-bearing:
///
/// 1. **The query string is dropped entirely.** Browsers that cannot set an
///    `Authorization` header pass `?access_token=…`; a request log that keeps
///    the query is a bearer-token log.
/// 2. **Opaque path segments are replaced with `:id`.** `/api/v1/devices/
///    01J8…` carries a full device id, which §6 lists as a stable identifier
///    that must never be logged. What is useful for debugging is the *route*,
///    so that is what survives.
///
/// A segment is opaque if it is at least 12 bytes and consists only of
/// `[0-9A-Za-z_-]` with at least one digit — which catches Crockford base-32
/// ULIDs, hex ids, and base64url tokens while leaving real route words
/// (`devices`, `accounts`, `blobs`) alone.
///
/// # It has no caller today, and is kept deliberately
///
/// `sunrise-server`'s request log takes `endpoint` from the matched route's
/// `paths` key (`sunrise_server::api::observe`), so it is never handed a
/// concrete target and has nothing to sanitise; `docs/06-server/auth.md` calls
/// this function "the old mitigation" for that reason. It stays exported and
/// tested as the tool for the *next* caller that logs a concrete path — a
/// client-side HTTP log, or a server surface that kynos does not describe.
/// Read it as available, not as a guard currently standing.
#[must_use]
pub fn templatize_path(target: &str) -> String {
    let path = target.split(['?', '#']).next().unwrap_or("");
    let mut out = String::with_capacity(path.len());
    for (i, seg) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        if is_opaque_segment(seg) {
            out.push_str(":id");
        } else {
            out.push_str(seg);
        }
    }
    out
}

fn is_opaque_segment(seg: &str) -> bool {
    seg.len() >= 12
        && seg.bytes().any(|b| b.is_ascii_digit())
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_is_sorted_and_unique() {
        // `is_allowed` binary-searches, so an unsorted entry would silently
        // become unreachable rather than fail loudly.
        let mut sorted = ALLOWED.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, ALLOWED, "ALLOWED must stay sorted");
        sorted.dedup();
        assert_eq!(sorted.len(), ALLOWED.len(), "ALLOWED has duplicates");
    }

    #[test]
    fn allowlist_names_are_snake_case() {
        for name in ALLOWED {
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "field {name:?} is not [a-z0-9_]"
            );
        }
    }

    #[test]
    fn known_keys_allowed_unknown_keys_refused() {
        assert!(is_allowed("stream_h"));
        assert!(is_allowed("lat_ms"));
        assert!(is_allowed("ev"));
        assert!(is_allowed("message"));
        // The shapes a leak actually takes.
        assert!(!is_allowed("title"));
        assert!(!is_allowed("body"));
        assert!(!is_allowed("email"));
        assert!(!is_allowed("task_id"));
        assert!(!is_allowed("device_id"));
        assert!(!is_allowed("token"));
        assert!(!is_allowed("query"));
        assert!(!is_allowed("uri"));
    }

    /// Names ending `_id` that are not entity identifiers.
    ///
    /// The suffix rule is worth keeping literal, so its exceptions are listed
    /// one by one rather than pattern-matched: each has to be argued for by
    /// hand, which is the point of the rule. What stops the list being a
    /// loophole is [`entity_ids_implied_by_hashes`] — an exception may not name
    /// something the allowlist has already called an entity.
    const NOT_ENTITY_IDS: &[&str] = &["batch_id", "span_id", "trace_id"];

    /// The `_id` names the allowlist's own `_h` entries forbid.
    ///
    /// §6 bans full ids and admits a truncated hash in their place, so every
    /// `x_h` on the list is a standing statement that `x_id` is an entity
    /// identifier. Deriving the forbidden set from that, rather than listing a
    /// few names by hand, is what makes the rule hold for entities nobody has
    /// thought of yet: `op_id`, `session_id` and `frame_id` become forbidden
    /// the moment their hashes are admitted, with no one having to remember.
    fn entity_ids_implied_by_hashes() -> Vec<String> {
        ALLOWED
            .iter()
            .filter_map(|n| n.strip_suffix("_h"))
            .map(|stem| format!("{stem}_id"))
            .collect()
    }

    #[test]
    fn no_raw_identifier_keys_on_the_allowlist() {
        // §6 bans full ids; only the `_h` hashes may appear. This catches a
        // future edit that adds `task_id` next to `task_h`.
        for name in ALLOWED {
            if NOT_ENTITY_IDS.contains(name) {
                continue;
            }
            assert!(
                !name.ends_with("_id"),
                "field {name:?} looks like a raw identifier"
            );
        }
    }

    #[test]
    fn the_id_carve_out_cannot_admit_an_entity() {
        let forbidden = entity_ids_implied_by_hashes();
        assert!(
            forbidden.len() >= 9,
            "the allowlist's `_h` entries went missing: {forbidden:?}"
        );

        for name in NOT_ENTITY_IDS {
            // A carve-out for a name that is not on the list would quietly
            // widen the rule the next time someone added that name.
            assert!(
                ALLOWED.contains(name),
                "stale carve-out {name:?}: not on the allowlist"
            );
            // And an exception may not name something the allowlist has
            // already declared an entity by admitting its hash. This is the
            // half a hand-written list of leaks could not enforce: adding
            // `stream_id` to both this array and `ALLOWED` used to pass.
            assert!(
                !forbidden.contains(&(*name).to_owned()),
                "carve-out {name:?} is an entity id — the allowlist admits its \
                 `_h` hash, which is the reason the raw id is banned"
            );
        }

        // Nothing the `_h` entries forbid may be on the list at all.
        for id in &forbidden {
            assert!(
                !is_allowed(id),
                "{id:?} is an entity id: the allowlist admits its `_h` hash"
            );
        }
    }

    #[test]
    fn templatize_drops_query_string() {
        assert_eq!(
            templatize_path("/sync?access_token=eyJhbGciOiJIUzI1NiJ9.secret"),
            "/sync"
        );
        assert_eq!(templatize_path("/api/v1/meta#frag"), "/api/v1/meta");
    }

    #[test]
    fn templatize_replaces_opaque_segments() {
        assert_eq!(
            templatize_path("/api/v1/devices/01J8ZQ7X9K3M5N7P9R1T3V5W7Y"),
            "/api/v1/devices/:id"
        );
        assert_eq!(
            templatize_path("/api/v1/blobs/a3f9c1d20b4e8867"),
            "/api/v1/blobs/:id"
        );
    }

    #[test]
    fn templatize_keeps_route_words() {
        assert_eq!(templatize_path("/api/v1/accounts"), "/api/v1/accounts");
        assert_eq!(templatize_path("/healthz"), "/healthz");
        assert_eq!(templatize_path("/"), "/");
        // Long but alphabetic: a route word, not an id.
        assert_eq!(
            templatize_path("/api/v1/notifications"),
            "/api/v1/notifications"
        );
    }
}
