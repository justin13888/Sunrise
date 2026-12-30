//! `sunrise identity`: the account's identity chain, a new recovery code, and the choice
//! between several replacements (ADR-0089).

use sunrise_cli::i18n::strings;
use sunrise_core::alerts::RemovedBy;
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
                    "sides_not_shown": st.sides_not_shown,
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
            if st.sides.iter().any(|side| !side.answered) {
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
    if let Some(cause) = not_caught_up(core).await {
        eprintln!("{}", strings::identity::not_synced_first(&cause));
    }
}

/// Send and take in what there is, for [`FIRST_MS`] at most. Why not, where it did not
/// work out.
async fn not_caught_up(core: &Core) -> Option<String> {
    if std::env::var(sunrise_cli::livesync::ENV_SYNC_URL).is_err() {
        return Some(strings::identity::no_relay_set());
    }
    match sunrise_client_core::sync::wait_until_caught_up(core, FIRST_MS, &mut |_| {}).await {
        Ok(Ok(())) => None,
        Ok(Err(last)) => Some(super::plumbing::not_caught_up(
            &last,
            core.sync_last_refusal(),
        )),
        Err(e) => Some(e.to_string()),
    }
}

async fn read_sides(core: &Core) -> CmdResult<(Vec<IdentitySide>, usize)> {
    match core.query(Query::IdentityStatus).await? {
        QueryResult::Identity(st) => Ok((st.sides, st.sides_not_shown)),
        _ => Err(strings::general::expected_identity_status().into()),
    }
}

/// The device behind `side`. Its name alone says nothing, since it writes that itself.
fn maker(side: &IdentitySide) -> String {
    match side.maker_name.as_deref() {
        Some(name) if !name.is_empty() => format!("{name} ({})", side.maker_short_id),
        _ => side.maker_short_id.clone(),
    }
}

fn made_at(ctx: &Ctx<'_>, side: &IdentitySide) -> String {
    super::share::local_time(ctx, side.made_at_ms)
}

/// What this device knows of the one behind `side`. When it first heard of it is said of
/// each, because no other date here is this device's own.
fn known(ctx: &Ctx<'_>, side: &IdentitySide) -> Vec<String> {
    use strings::identity as words;
    let mut lines = Vec::new();
    if side.maker_removed {
        lines.push(match &side.maker_removed_by {
            _ if side.maker_removed_here => words::side_removed_here(),
            Some(remover) => words::side_removed_by(remover),
            None => words::side_removed(),
        });
        if let (true, Some(remover)) = (side.remover_removed, &side.maker_removed_by) {
            lines.push(words::side_remover_removed(remover));
        }
    }
    if !side.maker_is_this_device {
        lines.push(match side.maker_first_heard_ms {
            Some(at) if side.maker_new_after_removal => {
                words::side_first_heard_after_removal(&super::share::local_time(ctx, at))
            }
            Some(at) => words::side_first_heard(&super::share::local_time(ctx, at)),
            None if side.maker_name.is_some() => words::side_known_before_update(),
            None => words::side_never_heard(),
        });
    }
    lines.extend(not_counted(&side.removals, side.removals_not_shown));
    lines
}

/// The removals of a list that do not count here, and which device made each.
fn not_counted(removals: &[RemovedBy], more: usize) -> Vec<String> {
    use strings::identity as words;
    let mut lines = Vec::new();
    for removed in removals {
        let devices = removed.devices.join(", ");
        lines.push(if removed.by_maker {
            words::side_removals_by_maker(&devices)
        } else {
            words::side_removals_by(&removed.by, &devices)
        });
    }
    if more > 0 {
        let count = i64::try_from(more).unwrap_or(i64::MAX);
        lines.push(words::side_removals_more(count));
    }
    if !removals.is_empty() {
        lines.push(words::side_removals_not_counted());
    }
    lines
}

/// What a person compares two sides by, one line each.
fn side_lines(ctx: &Ctx<'_>, side: &IdentitySide) -> Vec<String> {
    use strings::identity as words;
    let mut lines = vec![words::side_made(&made_at(ctx, side))];
    if side.followed {
        lines.push(words::side_followed());
    }
    lines.extend(known(ctx, side));
    if !side.names_this_device {
        lines.push(words::side_leaves_out());
    }
    if !side.devices.is_empty() {
        lines.push(words::side_keeps(&side.devices.join(", ")));
    }
    if side.unknown_devices > 0 {
        let count = i64::try_from(side.unknown_devices).unwrap_or(i64::MAX);
        lines.push(words::side_keeps_unknown(count));
    }
    lines.push(words::side_choose(&hex16(&side.identity_id)));
    lines
}

fn print_sides(ctx: &Ctx<'_>, sides: &[&IdentitySide], more: usize) {
    for side in sides {
        println!("{}", maker(side));
        for line in side_lines(ctx, side) {
            println!("    {line}");
        }
    }
    if more > 0 {
        let count = i64::try_from(more).unwrap_or(i64::MAX);
        println!("{}", strings::identity::sides_more(count));
    }
}

/// `identity sides`.
async fn sides(ctx: &Ctx<'_>) -> CmdResult {
    let (sides, more) = read_sides(ctx.core).await?;
    if ctx.json {
        let rows: Vec<_> = sides.iter().map(sunrise_cli::json::identity_side).collect();
        sunrise_cli::json::print(&rows.into());
        return Ok(());
    }
    if sides.is_empty() {
        println!("{}", strings::identity::no_sides());
        return Ok(());
    }
    if sides.iter().all(|side| side.answered) {
        println!("{}", strings::identity::sides_settled());
    } else {
        println!("{}", strings::identity::sides_question());
    }
    print_sides(ctx, &sides.iter().collect::<Vec<_>>(), more);
    println!("{}", strings::identity::sides_note());
    Ok(())
}

/// Says that the person was shown what is known of the device, with the mark of it.
const KNOWN: &str = "--i-know-this-device=";
/// After the mark of a question that was put again.
const AGAIN: &str = "-again";

/// What `args` say to the question about a side.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// Yes, to what is known of it now.
    AsShown,
    /// Yes, but what is known of it changed since. The question was put again once already:
    /// a removed device could go on changing it, and no choice could be made.
    ChangedAgain,
    /// The question is still to be put. `changed` where it was put before of something else.
    Ask { changed: bool },
}

/// Showing and confirming are two runs, so the question prints a mark of what it showed.
fn answer(side: &IdentitySide, args: &[String]) -> Answer {
    let seen = args.iter().find_map(|a| a.strip_prefix(KNOWN));
    let (mark, again) = seen.map_or((None, false), |seen| {
        let mark = seen.strip_suffix(AGAIN);
        (Some(mark.unwrap_or(seen)), mark.is_some())
    });
    let as_shown = !side.needs_care() || mark == Some(&side.mark);
    let is_mark = |m: &str| m.len() == side.mark.len() && m.bytes().all(|b| b.is_ascii_hexdigit());
    match (args.iter().any(|a| a == "--yes"), as_shown) {
        (true, true) => Answer::AsShown,
        (true, false) if again && mark.is_some_and(is_mark) => Answer::ChangedAgain,
        (_, true) => Answer::Ask { changed: false },
        (_, false) => Answer::Ask {
            changed: mark.is_some_and(is_mark),
        },
    }
}

/// What to say before `side` is followed or kept. It was `changed` since the person was
/// asked.
fn question(ctx: &Ctx<'_>, side: &IdentitySide, changed: bool) -> Vec<String> {
    use strings::identity as words;
    let (name, made) = (maker(side), made_at(ctx, side));
    let mut lines = Vec::new();
    if changed {
        lines.push(words::choose_changed(&name));
    }
    lines.push(if side.followed {
        words::choose_confirm_keep(&name, &made)
    } else {
        words::choose_confirm(&name, &made)
    });
    lines.push(if side.needs_care() {
        let seen = format!("{}{}", side.mark, if changed { AGAIN } else { "" });
        words::choose_care(&name, &known(ctx, side).join("; "), &seen)
    } else {
        words::choose_yes()
    });
    lines
}

/// `identity choose <id> [--yes] [--i-know-this-device=<mark>]`.
///
/// What it lists at the end is what counts as shown. One that arrived after the person
/// ran `identity sides` is listed there too, or asked about.
async fn choose(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let raw = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .ok_or_else(strings::identity::choose_usage)?;
    let wanted = raw.to_ascii_lowercase();
    let named = |sides: &[IdentitySide]| {
        let mut named = sides
            .iter()
            .filter(|s| !wanted.is_empty() && hex16(&s.identity_id).starts_with(&wanted));
        match (named.next(), named.next()) {
            (Some(side), None) => Ok(side.clone()),
            _ => Err(strings::identity::no_such_side(raw)),
        }
    };
    let (mut sides, mut more) = read_sides(ctx.core).await?;
    let mut side = named(&sides)?;
    let mut unsent = Vec::new();
    if !side.followed && !side.names_this_device {
        unsent.push(strings::identity::choose_unsent());
        if let Some(cause) = not_caught_up(ctx.core).await {
            unsent.push(strings::identity::choose_unsent_now(&cause));
        }
        // What arrived meanwhile can be a removal of the very device.
        (sides, more) = read_sides(ctx.core).await?;
        side = named(&sides)?;
    }
    let side = &side;
    let name = maker(side);
    let answer = answer(side, args);
    if let Answer::Ask { changed } = answer {
        unsent.extend(question(ctx, side, changed));
        return Err(unsent.join("\n").into());
    }
    for line in unsent {
        eprintln!("{line}");
    }
    let id = |side: &IdentitySide| EntityRef::new(EntityKind::Identity, side.identity_id);
    let done = ctx
        .core
        .submit(Command::FollowIdentity {
            identity: id(side),
            // What changed again is told later, as it was not shown.
            shown: sides
                .iter()
                .filter(|shown| answer == Answer::AsShown || *shown != side)
                .map(id)
                .collect(),
        })
        .await?;
    if side.followed {
        println!("{}", strings::identity::kept(&name));
    } else {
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
    }
    let others: Vec<_> = sides.iter().filter(|other| *other != side).collect();
    if !others.is_empty() {
        println!("{}", strings::identity::sides_left());
        print_sides(ctx, &others, more);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mark of something older puts the question again, and once: the mark of that one
    /// lets the choice through.
    #[test]
    fn a_question_is_put_again_once() {
        let side = IdentitySide {
            replaced_identity_id: [1; 16],
            identity_id: [2; 16],
            maker: [3; 16],
            maker_name: None,
            maker_short_id: "0303030303030303".into(),
            maker_removed: false,
            maker_removed_by: None,
            maker_removed_here: false,
            remover_removed: false,
            maker_is_this_device: false,
            maker_first_heard_ms: None,
            maker_new_after_removal: false,
            made_at_ms: 4,
            devices: vec!["Phone".into()],
            unknown_devices: 1,
            removals: Vec::new(),
            removals_not_shown: 0,
            removals_answered: 0,
            mark: "00112233445566aa".into(),
            names_this_device: true,
            followed: false,
            answered: false,
        };
        let says = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            answer(&side, &args)
        };
        let asks = |changed| Answer::Ask { changed };
        assert_eq!(says(&[]), asks(false));
        assert_eq!(says(&["--yes"]), asks(false));
        assert_eq!(says(&["--yes", "--i-know-this-device"]), asks(false));
        let now = "--i-know-this-device=00112233445566aa";
        assert_eq!(says(&[now]), asks(false));
        assert_eq!(says(&["--yes", now]), Answer::AsShown);
        assert_eq!(says(&["--yes", &format!("{now}-again")]), Answer::AsShown);
        let old = "--i-know-this-device=00112233445566bb";
        assert_eq!(says(&["--yes", old]), asks(true));
        let again = format!("{old}-again");
        assert_eq!(says(&["--yes", &again]), Answer::ChangedAgain);
        assert_eq!(says(&[&again]), asks(true));
        let no_mark = "--i-know-this-device=-again";
        assert_eq!(says(&["--yes", no_mark]), asks(false));
        let own = IdentitySide {
            maker_is_this_device: true,
            ..side.clone()
        };
        assert_eq!(answer(&own, &["--yes".to_owned()]), Answer::AsShown);
    }

    /// A list that a removed device made up can name an honest one, so what the maker did
    /// and what another device on its list did are said in different words.
    #[test]
    fn a_removal_names_the_device_that_made_it() {
        let removed = |by_maker| RemovedBy {
            by: "Phone (0102)".into(),
            by_maker,
            devices: vec!["Laptop (0304)".into(), "Tablet (0506)".into()],
        };
        assert!(not_counted(&[], 0).is_empty());
        let own = not_counted(&[removed(true)], 0);
        let other = not_counted(&[removed(false)], 2);
        assert_eq!((own.len(), other.len()), (2, 3));
        assert!(own[0].contains("Laptop (0304), Tablet (0506)") && !own[0].contains("Phone"));
        assert!(other[0].contains("Phone (0102)") && other[0].contains("Laptop (0304)"));
        assert!(other[1].contains('2'));
    }
}
