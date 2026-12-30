//! `sunrise identity`: the account's identity chain, a new recovery code, and the choice
//! between several replacements (ADR-0089).

use sunrise_cli::i18n::strings;
use sunrise_core::queries::IdentitySide;
use sunrise_core::{Command, Core, Query, QueryResult};
use sunrise_id::{EntityKind, EntityRef};

use super::{hex16, CmdResult, Ctx};

/// `identity [status|sides|choose <id>|rotate [--keep-code]|new-code]`.
pub(super) async fn identity(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let core = ctx.core;
    let verb = rest.first().map_or("status", String::as_str);
    match verb {
        "status" => {
            let QueryResult::Identity(st) = core.query(Query::IdentityStatus).await? else {
                return Err(strings::general::expected_identity_status().into());
            };
            if ctx.json {
                sunrise_cli::json::print(&serde_json::json!({
                    "account": hex16(&st.genesis_identity_id),
                    "current": hex16(&st.current_identity_id),
                    "rotations": st.transitions,
                    "this_device_is_current": st.this_device_is_current,
                    "holds_recovery_key": st.holds_recovery_key,
                    "can_sponsor": st.can_sponsor,
                    "replaced_by": st.replaced_by.as_ref().map(hex16),
                    "sides": st.sides.iter().map(sunrise_cli::json::identity_side)
                        .collect::<Vec<_>>(),
                }));
                return Ok(());
            }
            // The genesis first and labelled "account": it is the value that
            // does not move, and the one two devices compare to decide they
            // belong together. The identity in force is a key, not a name.
            println!("account   {}", hex16(&st.genesis_identity_id));
            println!("current   {}", hex16(&st.current_identity_id));
            // i18n-exempt: a row label, which a script reads and i18n/en.toml leaves alone
            println!("rotations {}", st.transitions);
            if let Some(by) = &st.replaced_by {
                println!("made by   {}", hex16(by)); // i18n-exempt: a row label, as above
            }
            if !st.sides.is_empty() {
                println!("  {}", strings::identity::contested());
            }
            println!(
                "this device {}", // i18n-exempt: a row label, as above
                if st.this_device_is_current {
                    strings::identity::speaks()
                } else {
                    strings::identity::does_not_speak()
                }
            );
            println!(
                "recovery  {}",
                if st.holds_recovery_key {
                    strings::identity::can_seal()
                } else {
                    strings::identity::cannot_seal()
                }
            );
            // The line above and this one look alike and answer different
            // questions: that one is `ID_D_priv` and what this device can read
            // back, this is `ID_S_priv` and what it can say. A device added by
            // pairing is a full member that can admit nobody, and it should
            // not have to discover that from a failed `pair offer`.
            println!(
                "pairing   {}",
                if st.can_sponsor {
                    strings::identity::can_sponsor()
                } else {
                    strings::identity::cannot_sponsor()
                }
            );
            Ok(())
        }
        "sides" => sides(ctx).await,
        "choose" => choose(ctx, &rest[1..]).await,
        "rotate" => {
            // A new code is the default, because both reasons to rotate — the
            // code may be in someone else's hands, or `ID_S_priv` was taken
            // from the device that also holds `ID_D_priv` — are reasons the
            // old code's holder must not follow the account to the successor
            // (ADR-0070 §1). `--keep-code` is the deliberate exception, and
            // `--new-recovery-code` is the default's old explicit spelling.
            let keep = rest.iter().any(|a| a == "--keep-code");
            if !keep {
                // Checked before anything moves: a rotation that retires the
                // code and cannot issue the next one leaves the account with
                // no code at all.
                if !core.holds_identity_key() {
                    return Err(strings::identity::cannot_seal_code().into());
                }
                relay_transport(ctx).await?;
            }
            // If another device replaced the identity meanwhile, build on that.
            sync_first(core).await;
            core.submit(Command::RotateIdentity {
                keep_recovery_code: keep,
            })
            .await?;
            let QueryResult::Identity(st) = core.query(Query::IdentityStatus).await? else {
                return Err(strings::general::expected_identity_status().into());
            };
            println!(
                "{}",
                strings::identity::rotated(&hex16(&st.genesis_identity_id))
            );
            println!(
                "  {}",
                strings::identity::current_now(&hex16(&st.current_identity_id))
            );
            if keep {
                println!("  {}", strings::identity::code_kept());
                if std::env::var(sunrise_cli::livesync::ENV_SYNC_URL).is_ok() {
                    push_rotation(core).await?;
                }
                return Ok(());
            }
            // The rotation reaches the relay first, with the chain record and
            // the key bundle a session publishes before it is `Live`; only
            // then is the new code's blob worth replacing the old one with.
            if let Err(e) = push_rotation(core).await {
                return Err(strings::identity::reissue_failed(&e.to_string()).into());
            }
            issue_code(ctx).await
        }
        "new-code" => {
            if !core.holds_identity_key() {
                return Err(strings::identity::cannot_seal_code().into());
            }
            push_rotation(core).await?;
            issue_code(ctx).await
        }
        other => Err(strings::identity::unknown_subcommand(other).into()),
    }
}

/// Wait until this vault's outbox is on the relay and the session is `Live`.
async fn push_rotation(core: &sunrise_core::Core) -> CmdResult {
    let waited = sunrise_client_core::sync::wait_until_caught_up(
        core,
        super::plumbing::DEADLINE_MS,
        &mut |_| {},
    )
    .await?;
    waited.map_err(|last| super::plumbing::not_caught_up(&last, core.sync_last_refusal()).into())
}

/// A transport to the relay bound to this device, for one account call
/// outside the sync driver.
async fn relay_transport(ctx: &Ctx<'_>) -> CmdResult<sunrise_core::BoxTransport> {
    let needs = || strings::identity::needs_relay(sunrise_cli::livesync::ENV_SYNC_URL);
    let url = std::env::var(sunrise_cli::livesync::ENV_SYNC_URL).map_err(|_| needs())?;
    let url = sunrise_cli::livesync::relay_origin(&url)?;
    let device = std::env::var(sunrise_cli::livesync::ENV_SYNC_DEVICE_ID)
        .ok()
        .or_else(|| sunrise_cli::livesync::load_relay_device_id(ctx.vault_dir))
        .ok_or_else(needs)?;
    let signer = ctx.shared.device_signer(device);
    let factory = sunrise_cli::livesync::sse_factory(&url, Some(signer));
    Ok(factory(ctx.core.sync_credential().read()).await?)
}

/// Seal a new recovery code, put its blob on the relay, and show the words.
async fn issue_code(ctx: &Ctx<'_>) -> CmdResult {
    let mut transport = relay_transport(ctx).await?;
    match sunrise_client_core::account::reissue_recovery_code(
        ctx.core,
        &sunrise_core::SystemRng,
        transport.as_mut(),
    )
    .await
    {
        Ok(code) => {
            eprintln!("  {}", strings::identity::code_retired());
            super::account::print_recovery_code(&code);
            Ok(())
        }
        Err(e) => Err(strings::identity::reissue_failed(&e.to_string()).into()),
    }
}

/// How long a command that replaces the identity waits for the relay first.
const FIRST_MS: u64 = 10_000;

/// Take in what the other devices did before the identity is replaced. Two that replace
/// it without hearing of each other leave the person a choice to make. A device with no
/// way to the relay is told so and goes on.
pub(super) async fn sync_first(core: &Core) {
    let cause = if std::env::var(sunrise_cli::livesync::ENV_SYNC_URL).is_err() {
        strings::identity::no_relay_set()
    } else {
        let waited =
            sunrise_client_core::sync::wait_until_caught_up(core, FIRST_MS, &mut |_| {}).await;
        match waited {
            Ok(Ok(())) => return,
            Ok(Err(last)) => super::plumbing::not_caught_up(&last, core.sync_last_refusal()),
            Err(e) => e.to_string(),
        }
    };
    eprintln!("{}", strings::identity::not_synced_first(&cause));
}

async fn read_sides(core: &Core) -> CmdResult<Vec<IdentitySide>> {
    match core.query(Query::IdentityStatus).await? {
        QueryResult::Identity(st) => Ok(st.sides),
        _ => Err(strings::general::expected_identity_status().into()),
    }
}

fn maker(side: &IdentitySide) -> String {
    side.maker_name
        .clone()
        .unwrap_or_else(|| hex16(&side.maker))
}

fn made_at(ctx: &Ctx<'_>, side: &IdentitySide) -> String {
    super::share::local_time(ctx, side.made_at_ms)
}

/// What a person compares two sides by, one line each.
fn side_lines(side: &IdentitySide) -> Vec<String> {
    let mut lines = Vec::new();
    if side.followed {
        lines.push(strings::identity::side_followed());
    }
    if side.maker_removed {
        lines.push(strings::identity::side_removed());
    }
    if !side.names_this_device {
        lines.push(strings::identity::side_leaves_out());
    }
    if !side.devices.is_empty() {
        lines.push(strings::identity::side_keeps(&side.devices.join(", ")));
    }
    if side.unknown_devices > 0 {
        let count = i64::try_from(side.unknown_devices).unwrap_or(i64::MAX);
        lines.push(strings::identity::side_keeps_unknown(count));
    }
    lines
}

/// `identity sides`.
async fn sides(ctx: &Ctx<'_>) -> CmdResult {
    let sides = read_sides(ctx.core).await?;
    if ctx.json {
        let rows: Vec<_> = sides.iter().map(sunrise_cli::json::identity_side).collect();
        sunrise_cli::json::print(&rows.into());
        return Ok(());
    }
    if sides.is_empty() {
        println!("{}", strings::identity::no_sides());
        return Ok(());
    }
    for side in &sides {
        println!(
            "{}  {}  {}",
            hex16(&side.identity_id),
            made_at(ctx, side),
            maker(side)
        );
        for line in side_lines(side) {
            println!("    {line}");
        }
    }
    println!("{}", strings::identity::sides_note());
    Ok(())
}

/// `identity choose <id> [--yes] [--made-by-removed-device]`.
async fn choose(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let raw = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .ok_or_else(strings::identity::choose_usage)?;
    let wanted = raw.to_ascii_lowercase();
    let sides = read_sides(ctx.core).await?;
    let mut named = sides
        .iter()
        .filter(|s| !wanted.is_empty() && hex16(&s.identity_id).starts_with(&wanted));
    let (Some(side), None) = (named.next(), named.next()) else {
        return Err(strings::identity::no_such_side(raw).into());
    };
    let said = |flag: &str| args.iter().any(|a| a == flag);
    let name = maker(side);
    if !side.followed {
        if side.maker_removed && !(said("--yes") && said("--made-by-removed-device")) {
            return Err(strings::identity::choose_removed(&name).into());
        }
        if !said("--yes") {
            return Err(strings::identity::choose_confirm(&name, &made_at(ctx, side)).into());
        }
    }
    let identity = EntityRef::new(EntityKind::Identity, side.identity_id);
    let done = ctx
        .core
        .submit(Command::FollowIdentity { identity })
        .await?;
    if side.followed {
        println!("{}", strings::identity::kept(&name));
        return Ok(());
    }
    println!("{}", strings::identity::chosen(&name));
    let QueryResult::Identity(st) = ctx.core.query(Query::IdentityStatus).await? else {
        return Err(strings::general::expected_identity_status().into());
    };
    if !st.this_device_is_current {
        println!("  {}", strings::identity::chosen_pair_again());
    }
    if done.recovery_code_retired {
        println!("  {}", strings::identity::chosen_code());
    }
    Ok(())
}
