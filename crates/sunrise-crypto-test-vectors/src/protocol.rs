//! Domain-separated values that travel between two parties, frozen.
//!
//! Everything here is a string or a digest that one side computes and another
//! side has to agree with without either transmitting the rule. A pairing SAS
//! that two devices derive differently reads as an attack to the user; a
//! request signature whose canonical string differs by one line reads as a
//! forged device; a relay batch hash that moved silently un-dedups every retry.
//!
//! Specified by `docs/03-crypto/pairing-and-onboarding.md`, ADR-0022,
//! ADR-0033, `docs/02-domain/routines-and-recurrence.md` and
//! `docs/09-integrations`.

/// One `compute_sas` vector.
///
/// `sas_int = decimal_be(BLAKE3.derive_key("sunrise.pair_sas.v1",
/// handshake_hash, 3)) mod 1_000_000`, per
/// `docs/03-crypto/pairing-and-onboarding.md`.
///
/// The SAS is the *whole* of pairing's man-in-the-middle defence: the user
/// compares six digits on two screens. Neither device sends the rule, so two
/// builds that derive it differently show two different codes and the user is
/// told, correctly, that the pairing is unsafe — for no reason.
#[derive(Debug, Clone, Copy)]
pub struct SasVector {
    /// The 32-byte Noise XX handshake hash.
    pub handshake_hash: [u8; 32],
    /// The six ASCII digits shown to the user.
    pub sas: &'static str,
}

/// Three SAS vectors, both byte edges and one mid-range input.
pub const SAS_VECTORS: [SasVector; 3] = [
    SasVector {
        handshake_hash: [0x00; 32],
        sas: "249762",
    },
    SasVector {
        handshake_hash: [0x07; 32],
        sas: "297149",
    },
    SasVector {
        handshake_hash: [0xff; 32],
        sas: "343465",
    },
];

/// One `account_email_hash` vector.
///
/// `BLAKE3.derive_key("sunrise.account_email_hash.v1", lowercase(trim(email)),
/// 4)`, per `docs/03-crypto/pairing-and-onboarding.md`.
///
/// The account tag a pairing QR carries, so a screen can say which account it
/// is pairing without holding the address. It is not a rate-limit key: the
/// relay buckets attempts by `account_id`. A build that derived it differently
/// would show a different tag for the same account on a different device.
#[derive(Debug, Clone, Copy)]
pub struct EmailHashVector {
    /// The address as supplied, before normalisation.
    pub email: &'static str,
    /// The 4-byte account tag.
    pub hash: [u8; 4],
}

/// Three email-hash vectors, including the empty address and one that
/// exercises the lowercase-and-trim normalisation.
pub const EMAIL_HASH_VECTORS: [EmailHashVector; 3] = [
    EmailHashVector {
        email: "justin@example.com",
        hash: crate::hex("3409e3e0"),
    },
    EmailHashVector {
        email: "  A@B.co  ",
        hash: crate::hex("3b85fd6b"),
    },
    EmailHashVector {
        email: "",
        hash: crate::hex("777f6c37"),
    },
];

/// The `sunrise-device-sig-v2` canonical string and one signature over it.
///
/// ```text
/// canonical = "sunrise-device-sig-v2" \n method \n path_and_query \n date \n
///             hex(BLAKE3(canonical_json(body)))
/// header    = base64url_nopad(Ed25519(D_S_priv, canonical))
/// ```
///
/// per ADR-0022. The version tag is the first line of the signed string, so it
/// is only observable *through* a signature — a verifier that spelled it
/// differently would reject every request and blame the client. The two
/// signatures below are frozen because Ed25519 is deterministic; the canonical
/// string is frozen beside them so a reader can see what moved when one fails.
pub mod device_sig_v2 {
    /// `D_S_priv` — the same seed the envelope vectors sign with.
    pub const SIGNING_SECRET: [u8; 32] = crate::DEVICE_SIGNING_SECRET;
    /// The `Date` header value both vectors sign.
    pub const DATE: &str = "Tue, 14 Nov 2023 22:13:20 GMT";
    /// The canonical string for the bodyless `GET`, spelled out.
    ///
    /// The trailing hash is `BLAKE3("")`, which is what a request with no body
    /// contributes.
    pub const CANONICAL_NO_BODY: &str = concat!(
        "sunrise-device-sig-v2\n",
        "GET\n",
        "/api/v1/meta\n",
        "Tue, 14 Nov 2023 22:13:20 GMT\n",
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
    );
    /// `sign(GET /api/v1/meta, no body)`.
    pub const SIG_NO_BODY: &str =
        "e4zwUDEBY9SBVVojJGECjYNse3QDHbFnQj00T9uTL75h6Rtvccm4IdEI0whuculCyC6wizk8aXLuPWSnCxLgDQ";
    /// Path and query of the vector that carries a body.
    pub const PATH_WITH_BODY: &str = "/api/v1/sync/publish?x=1";
    /// The body, as RFC 8785 canonical JSON: keys sorted, which is the
    /// property the signature depends on and the caller does not control.
    pub const CANONICAL_BODY: &str = r#"{"a":1,"b":2}"#;
    /// `sign(POST /api/v1/sync/publish?x=1, {"b":2,"a":1})`.
    pub const SIG_WITH_BODY: &str =
        "JSND6ns9u7QRvetxfV7pMSSUGd6ojfPGCDhlm9w00h9H1sq1c4TqVrqPM_Xe0KCRAFK2fptiN5kJNjUr_Z8eBA";
    /// `device_pub_b64` of the public half of [`SIGNING_SECRET`].
    pub const DEVICE_PUB_B64: &str = "0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzc";
}

/// The relay's batch-dedup key, frozen.
///
/// `BLAKE3("sunrise.relay.batch.v1" || u64_le(count) || for each op:
/// u64_le(len) || op)`, per ADR-0033.
///
/// The relay dedups a retried publish on this hash and on nothing else, so a
/// build whose hash moved would accept a retry as a new batch — appending
/// every op twice — while the client's outbox reported success both times.
pub mod relay_batch {
    /// The first op of the frozen batch.
    pub const OP_ONE: &[u8] = b"op-one";
    /// The second, deliberately a different length so the length prefix is
    /// exercised.
    pub const OP_TWO: &[u8] = b"op-two-longer";
    /// `batch_ops_hash(&[OP_ONE, OP_TWO])`.
    pub const HASH: [u8; 32] =
        crate::hex("d6b68377ceef61b89a0ffe4081bb0fb8bc620b85b76ebcfdc7a1bd0f4b6ad45e");
}

/// One `imported_block_id` vector.
///
/// `BLAKE3("sunrise.import_block.v1" || u64_be(source.len()) || source ||
/// uid)[..16]`.
///
/// Every device that imports the same calendar has to land on the same Block
/// id or a re-import on a second device is a duplicate rather than an update.
/// The rule is never transmitted — the id is, and the two have to agree.
#[derive(Debug, Clone, Copy)]
pub struct ImportBlockVector {
    /// The import source label.
    pub source: &'static str,
    /// The external item's `UID`.
    pub uid: &'static str,
    /// The derived 16-byte Block id.
    pub block_id: [u8; 16],
}

/// Three import vectors: the spec's own example, the same `UID` under a second
/// source, and the empty pair.
pub const IMPORT_BLOCK_VECTORS: [ImportBlockVector; 3] = [
    ImportBlockVector {
        source: "ics",
        uid: "ev1@example.com",
        block_id: crate::hex("cf058891b76d8801566a00abc4199b0d"),
    },
    ImportBlockVector {
        source: "work-calendar",
        uid: "ev1@example.com",
        block_id: crate::hex("3ea28721733acfcebf3c21e23fb23be2"),
    },
    ImportBlockVector {
        source: "",
        uid: "",
        block_id: crate::hex("d65c580be79c4c0c5b9598d0861c6c19"),
    },
];

/// One `occurrence_task_id` vector.
///
/// `BLAKE3("sunrise.routine_task.v1" || routine_id_bytes || key)[..16]`.
///
/// Two replicas materialise the same routine occurrence independently and rely
/// on deriving the same Task id for the CRDT to dedup them. A build that
/// derived it differently produces two Tasks for one occurrence on every
/// device pair, for ever.
#[derive(Debug, Clone, Copy)]
pub struct OccurrenceTaskIdVector {
    /// Raw bytes of the routine's `EntityRef`.
    pub routine_id: [u8; 16],
    /// The occurrence key.
    pub key: &'static str,
    /// The derived 16-byte Task id.
    pub task_id: [u8; 16],
}

/// Two occurrence vectors: an ordinary key and the empty one.
pub const OCCURRENCE_TASK_ID_VECTORS: [OccurrenceTaskIdVector; 2] = [
    OccurrenceTaskIdVector {
        routine_id: [0x5c; 16],
        key: "2026-01-01T09:00",
        task_id: crate::hex("9c5cbdb430eb738d721f5bbe73f24891"),
    },
    OccurrenceTaskIdVector {
        routine_id: [0x5c; 16],
        key: "",
        task_id: crate::hex("f5440a32f336d581a2576058f0e2d87a"),
    },
];

/// The `derive_key` context of the document-schema fingerprint (ADR-0045 §2):
/// `fp = BLAKE3.derive_key(this, JCS(schema))`.
///
/// Two builds that hash the same schema under different contexts register
/// different fingerprints for the same shapes, and every envelope between
/// them reads as a version disagreement.
pub const DOC_SCHEMA_FP_DOMAIN: &str = "sunrise.doc_schema.fingerprint.v1";

/// Every registered document-schema fingerprint, frozen (ADR-0045 §2).
///
/// `sunrise_cbor::version::DOC_SCHEMA_FINGERPRINTS` must equal this list.
/// Both are **append-only**: a new `DOC_SCHEMA_V` appends its entry to both.
/// An entry is what every build that shipped that version believes it means,
/// so an edit here is never a test fix.
pub const DOC_SCHEMA_REGISTRY: &[(u16, [u8; 32])] = &[
    (
        7,
        crate::hex("fb893b62bb2f9bf7d9adf7ba95d5bee20498a63aa0e03c4f14a7a28a7d0d6fcb"),
    ),
    (
        8,
        crate::hex("69a555bc13a1b05143608bf16370bb6fcdb0268e514efdbc30df070049dbf58d"),
    ),
    (
        9,
        crate::hex("875fc9a8b8d426ff9c52dd6fa5ce2da8685903353fc58f98446c4825c2d7de01"),
    ),
    (
        10,
        crate::hex("e9a6d82f484ef86b75291f8d58f28e1a04bc6ee5f877de89da5afe0af03ff12c"),
    ),
    (
        11,
        crate::hex("3c75fc18c3369d0481d746a3534a34028ad1068a02ee6816e3062b830e6debd4"),
    ),
    (
        12,
        crate::hex("1be56767d868335916e893ff50e7a6097d942957f1687109b8cc17fb4e2176f1"),
    ),
    (
        13,
        crate::hex("09ede17ec2962b1bc05b1214681c7fc1f4af325955535c27119d709c35a2cf05"),
    ),
    (
        14,
        crate::hex("300fb530ec0d3b3c3e5e24ed878fb9cc866cb4f2a3496bd37388369887f3749b"),
    ),
    (
        15,
        crate::hex("953c59ed8729b185b79ca821da37d40facc115054b8c11150d19d8e0b6999de4"),
    ),
    (
        16,
        crate::hex("ac96923d0675fabe2162d286f5ba5af7cb15cc4c32a4311bcc36e2fa6ad6c9ef"),
    ),
    (
        17,
        crate::hex("2fc9c2a11793f1e1940133d9d5949ddff676fa2cb73fbfd65f2175c0215a2531"),
    ),
    (
        18,
        crate::hex("4093cc32794e193cf86235c9d79e31437b4e46f694f9b419e7f9414845617015"),
    ),
    (
        19,
        crate::hex("46ee3fe735d8a27674e96e7ea8962031c544c790aba22921c260dca4afee084e"),
    ),
    (
        20,
        crate::hex("7f0c318d6bb81e2f7d2c755d5271f3c229854133bbe21c1dbcf0a0da24979fc9"),
    ),
    (
        21,
        crate::hex("35b2c6020668ba962d8f799f533beebf2c3ee14d0237a05734b6cad8bb50cebe"),
    ),
    (
        22,
        crate::hex("878b79742cd6b1884edbbdc4977f89c29391aebff25cb005d9e1cfcaae9a9454"),
    ),
    (
        23,
        crate::hex("7f0884f51ccdb23cf36769d87c42284780101d1a4ddd0bee5afedcd78437be56"),
    ),
    (
        24,
        crate::hex("38b444fd794761d78a30a88636ba3d97fbe997c2152ff079db31e176013cdf67"),
    ),
    (
        25,
        crate::hex("c963f3ddbe7a950b0de0689ce797ae92f62c2ba0931e688926dcb45affd4d041"),
    ),
    (
        26,
        crate::hex("9dd27252fdf8a718cd9c7c956e2e3f02db6965debe1a4fd3b05d34aabf5b5bdd"),
    ),
    (
        27,
        crate::hex("13933824b64ec592adc2f55fa355339b331e8661fb7b9cc159444107289396f8"),
    ),
    (
        28,
        crate::hex("66507bdffc4e9ba02fe2fc0857d1fefd0c3815af2495b455180e0508fe602979"),
    ),
    (
        29,
        crate::hex("3602cfdc5e1d3bf31bc5948d33e3b89decf056299021c75c329b2f727dd5830d"),
    ),
    (
        30,
        crate::hex("5b3ed22a960742f10993af4cc6396424c46f4234a1ee1e5a207bc5856dd6e8e0"),
    ),
    (
        31,
        crate::hex("8594c078d9f1afcc5e9e6b430b6220b3e1a68b6064a050599b093ff81799539e"),
    ),
    (
        32,
        crate::hex("ec0dc7290af1db0ecfc1501eaf2ad6f31a9139d68b80c02bec4ee163f2f0a474"),
    ),
    (
        33,
        crate::hex("6c7c0cb5311f7c7a64f148aff800c1b7402bfe5536fb16f912c3d78074201ea5"),
    ),
    (
        34,
        crate::hex("3e1717301ffda3a0c63af64bb36570d1b08e6225f8a447fb3232ef53afd6d6ab"),
    ),
    (
        35,
        crate::hex("0c61d4dac6bd06036440285c9bb4c66d085360b183f77423df6d961067877709"),
    ),
    (
        36,
        crate::hex("ccae036a1282be23580fd14f3fe1e0a922754a2c3c6b7ffc92f71d66b8369d2b"),
    ),
    (
        37,
        crate::hex("d36ad105fc0b513f7db37194c70f0b22d009c145be77bb9cb6333a697cad99dd"),
    ),
    (
        38,
        crate::hex("2e18736886ae6e49353920d636151d8200cef19154470a32e5385d201e49fcd7"),
    ),
    (
        39,
        crate::hex("fe9b206702c5201d4c32602def784b8eb8ba483f527984fc07920960a45d4e96"),
    ),
    (
        40,
        crate::hex("fbe23ff6612b42d8f384ed3af18c03eeb1008342d2dbfd47b6e2513da2a5e08f"),
    ),
    (
        41,
        crate::hex("d898c69273b26fe1d3b27a45c7fcc439cea685420734e3a4d435294bcd1d3fe4"),
    ),
    (
        42,
        crate::hex("d77a6f58483fabddd533bb2f88a9d7fa186c763766854054e9abda3f3239d339"),
    ),
    (
        43,
        crate::hex("fbb5a622a6cd0c8bb4694770374ef3b60c3bd706d501c709a8e488cf7016ce9a"),
    ),
];
