//! Attachments: list, attach, detach, download, cancel.

use std::collections::BTreeMap;
use sunrise_cli::i18n::strings;
use sunrise_core::{
    AttachError, AttachPreview, AttachmentFetchState, Command, Core, Query, QueryResult,
    TransferDirection, UploadHold,
};
use sunrise_id::{EntityKind, EntityRef};

use super::{flag_value, id_of, positionals, task_id, CmdResult, Ctx};

/// How long `attachment get` waits before handing the request back to the next
/// session, and `sync --once` for the attachments still on their way.
///
/// Ten times the deadline `sync --once` has for the outbox, because they are
/// waiting for different things: that is small ops, and this may be 100 MB. `Core::fetch_attachment` itself has no deadline — a GUI caller holds
/// a Cancel button and a person — so the CLI supplies its own, and supplies it
/// as a *report* rather than a failure: the request row is durable, so a
/// download that outlasts this is still a download, and the next
/// `sunrise sync --once` finishes it.
pub(super) const TRANSFER_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

/// How often a transfer's line is written again.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// Await `work`, and while it runs say on stderr how far each attachment on
/// its way is. Only on a terminal: the line is written over itself, which a
/// file or a pipe would keep every copy of.
pub(super) async fn showing_transfers<T>(
    core: &Core,
    work: impl std::future::Future<Output = T>,
) -> T {
    use std::io::{IsTerminal as _, Write as _};
    let mut work = std::pin::pin!(work);
    let mut err = std::io::stderr();
    if !err.is_terminal() {
        return work.await;
    }
    let mut shown = false;
    let done = loop {
        tokio::select! {
            biased;
            done = &mut work => break done,
            () = tokio::time::sleep(PROGRESS_EVERY) => {
                if let Some(line) = transfer_line(core).await {
                    // Back to the start, the line, and clear what the last
                    // one left past its end.
                    let _ = write!(err, "\r{line}\x1b[K");
                    let _ = err.flush();
                    shown = true;
                }
            }
        }
    };
    if shown {
        let _ = write!(err, "\r\x1b[K");
        let _ = err.flush();
    }
    done
}

/// Every running transfer on one line, or `None` when nothing moves.
async fn transfer_line(core: &Core) -> Option<String> {
    let mut parts = Vec::new();
    for t in core.attachment_transfers() {
        let name = match core.query(Query::EntityById(t.attachment)).await {
            Ok(QueryResult::Attachments(rows)) => rows.into_iter().next().map(|a| a.filename),
            _ => None,
        }
        .unwrap_or_else(|| t.attachment.to_str());
        let percent = (t.done_bytes * 100 / t.total_bytes.max(1)).to_string();
        parts.push(match t.direction {
            TransferDirection::Download => strings::attachments::downloading_part(&name, &percent),
            TransferDirection::Upload => strings::attachments::uploading_part(&name, &percent),
        });
    }
    parts.sort();
    (!parts.is_empty()).then(|| parts.join("  "))
}

/// How many files each task has: what a list marks its rows from, one read
/// for the whole list.
pub(super) async fn counts(ctx: &Ctx<'_>) -> CmdResult<BTreeMap<EntityRef, u32>> {
    match ctx.core.query(Query::AttachmentCounts).await? {
        QueryResult::AttachmentCounts(counts) => Ok(counts),
        _ => Err(strings::general::unexpected_result().into()),
    }
}

/// The end of a task's row when it has files, `  (2 attachments)`; empty when
/// it has none.
pub(super) fn mark(files: &BTreeMap<EntityRef, u32>, task: EntityRef) -> String {
    files.get(&task).map_or_else(String::new, |n| {
        format!("  ({})", strings::attachments::marker(i64::from(*n)))
    })
}

/// `attachments <task-id>` — one task's attachments and where their bytes are.
pub(super) async fn attachments(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let core = ctx.core;
    let raw = rest.first().ok_or_else(strings::attachments::list_usage)?;
    let task = task_id(raw)?;
    let QueryResult::Attachments(rows) = core.query(Query::TaskAttachments(task)).await? else {
        return Err(strings::general::unexpected_result().into());
    };
    if ctx.json {
        let mut out = Vec::with_capacity(rows.len());
        for att in &rows {
            out.push(serde_json::json!({
                "id": att.id.to_str(),
                "filename": att.filename,
                "mime_type": att.mime_type,
                "size_bytes": att.size_bytes,
                "state": state_code(core, att)?,
                "upload_pending": core.attachment_upload_pending(att)?,
                "upload_hold": core.attachment_upload_hold(att)?.map(|hold| match hold {
                    UploadHold::RelayLimit => "relay_limit",
                    UploadHold::Refused => "refused",
                }),
            }));
        }
        sunrise_cli::json::print(&serde_json::Value::Array(out));
        return Ok(());
    }
    for att in rows {
        println!(
            "{}  {:<32} {:>10}  {}",
            att.id.to_str(),
            att.filename,
            att.size_bytes,
            where_the_bytes_are(core, &att)?
        );
    }
    Ok(())
}

/// The state column of `sunrise attachments`, in the vocabulary the user acts
/// on rather than the vocabulary the schema uses.
///
/// "here" is the only one that needs no further action. "not uploaded yet"
/// says no other device can read the file so far, and the other three each
/// name the next step: `get` it, wait for it, or `get` it again.
pub(super) fn where_the_bytes_are(
    core: &Core,
    att: &sunrise_domain::Attachment,
) -> CmdResult<String> {
    if core.attachment_is_local(att)? {
        if core.attachment_upload_pending(att)? {
            return Ok(match core.attachment_upload_hold(att)? {
                None => strings::attachments::here_not_uploaded(),
                Some(UploadHold::RelayLimit) => strings::attachments::here_upload_limited(),
                Some(UploadHold::Refused) => strings::attachments::here_upload_refused(),
            });
        }
        return Ok(strings::attachments::here());
    }
    Ok(match core.attachment_fetch_state(att.id)? {
        AttachmentFetchState::Requested => strings::attachments::downloading(),
        AttachmentFetchState::Partial => strings::attachments::partial(),
        AttachmentFetchState::Idle if att.is_fetchable() => strings::attachments::fetchable(),
        // No `ciphertext_hash`, so this replica cannot name the blob on the
        // relay and no amount of asking will produce it. Said plainly rather
        // than offered as a button that cannot work.
        AttachmentFetchState::Idle => strings::attachments::never_uploaded(),
    })
}

/// The state column as a stable code for `--json`: `here`, `downloading`,
/// `partial`, `fetchable` or `never_uploaded`.
fn state_code(core: &Core, att: &sunrise_domain::Attachment) -> CmdResult<&'static str> {
    if core.attachment_is_local(att)? {
        return Ok("here");
    }
    Ok(match core.attachment_fetch_state(att.id)? {
        AttachmentFetchState::Requested => "downloading",
        AttachmentFetchState::Partial => "partial",
        AttachmentFetchState::Idle if att.is_fetchable() => "fetchable",
        AttachmentFetchState::Idle => "never_uploaded",
    })
}

/// `attachment get|cancel|add|remove …`.
pub(super) async fn attachment(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let args = rest.get(1..).unwrap_or_default();
    match rest.first().map(String::as_str) {
        Some("get") => attachment_get(ctx.core, args).await,
        Some("cancel") => attachment_cancel(ctx.core, args),
        Some("add") => attach(ctx, args).await,
        Some("remove") => detach(ctx, args).await,
        _ => Err(strings::attachments::usage().into()),
    }
}

/// A MIME type from a file's extension, for the few a task commonly carries.
/// Anything else is `application/octet-stream`, which every client can still
/// download.
fn mime_of(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        _ => "application/octet-stream",
    }
}

/// `attachment add <task-id> <path> [--name <filename>] [--mime <type>]` —
/// attach a file.
///
/// The bytes are sealed and stored in this vault first, then the metadata op
/// is written with them ([`sunrise_core::Core::attach_from`]); the upload to
/// the relay is the sync driver's, so this works offline and the next `sync --once`
/// sends it.
async fn attach(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let words = positionals(args, &["--name", "--mime"], &[]);
    let [task, path] = words.as_slice() else {
        return Err(strings::attachments::add_usage().into());
    };
    let task = task_id(task)?;
    let p = std::path::Path::new(path);
    let name = flag_value(args, "--name").unwrap_or_else(|| {
        p.file_name()
            .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned())
    });
    let mime = flag_value(args, "--mime").unwrap_or_else(|| mime_of(p).to_owned());
    let att = sunrise_client_core::attachment_files::attach_path(
        ctx.core,
        task,
        p,
        Some(name.clone()),
        mime,
        AttachPreview::default(),
    )
    .await
    .map_err(|e| named(path, e))?;
    println!("{}  {name}", att.id.to_str());
    Ok(())
}

/// `attachment remove <attachment-id>` — tombstone the attachment.
async fn detach(ctx: &Ctx<'_>, args: &[String]) -> CmdResult {
    let [raw] = args else {
        return Err(strings::attachments::remove_usage().into());
    };
    let id = id_of(raw, EntityKind::Attachment)?;
    ctx.submit(Command::DetachFile(id), strings::undo::delete(raw))
        .await?;
    println!("removed  {raw}");
    eprintln!("{}", strings::attachments::erased_later());
    Ok(())
}

/// `attachment get <attachment-id> [path]` — the CLI's Download button.
///
/// The bytes go to `path`, or to stdout when none is given, so
/// `sunrise attachment get att_… > scan.png` works the way `ical export`
/// already does. Written rather than printed: this is the one output in the CLI
/// that is not text. To stdout a chunk goes out as soon as it is checked, so a
/// file whose last check fails has been written by then, and the exit code is
/// what says it is not to be used.
async fn attachment_get(core: &Core, rest: &[String]) -> CmdResult {
    let raw = rest.first().ok_or_else(strings::attachments::get_usage)?;
    let id = sunrise_id::EntityRef::parse(raw, EntityKind::Attachment)
        .map_err(|e| strings::general::not_an_attachment_id(raw, &e.to_string()))?;

    let fetch = tokio::time::timeout(TRANSFER_DEADLINE, core.fetch_attachment(id));
    match showing_transfers(core, fetch).await {
        Ok(r) => r?,
        // Not an error. The row is durable and still says what this device
        // wants, so the honest report is that the work outlived the command.
        Err(_) => {
            return Err(strings::attachments::deadline(
                i64::try_from(TRANSFER_DEADLINE.as_secs()).unwrap_or(i64::MAX),
            )
            .into())
        }
    }

    match rest.get(1) {
        Some(path) => {
            let n = sunrise_client_core::attachment_files::save_to_path(
                core,
                id,
                std::path::Path::new(path),
            )
            .await
            .map_err(|e| named(path, e))?;
            // stdout carries the bytes when there is no path, so the note
            // about them always goes to stderr.
            eprintln!(
                "{}",
                strings::attachments::written(i64::try_from(n).unwrap_or(i64::MAX), path)
            );
        }
        None => {
            core.write_attachment_to(id, &mut std::io::stdout()).await?;
        }
    }
    Ok(())
}

/// `e`, naming the file when it is about one.
fn named(path: &str, e: AttachError) -> Box<dyn std::error::Error> {
    match e {
        AttachError::File(io) => format!("{path}: {io}").into(),
        e => e.into(),
    }
}

/// `attachment cancel <attachment-id>` — stop a download this vault has
/// outstanding.
///
/// Useful across processes rather than within one: a `get` interrupted at the
/// terminal leaves its request standing, which is deliberate — the next session
/// finishes it — and this is how to say that was not what you wanted.
fn attachment_cancel(core: &Core, rest: &[String]) -> CmdResult {
    let raw = rest
        .first()
        .ok_or_else(strings::attachments::cancel_usage)?;
    let id = sunrise_id::EntityRef::parse(raw, EntityKind::Attachment)
        .map_err(|e| strings::general::not_an_attachment_id(raw, &e.to_string()))?;
    core.cancel_attachment_fetch(id)?;
    // A confirmation, not data: nothing should be piping this.
    eprintln!("{}  {}", id.to_str(), strings::attachments::cancelled());
    Ok(())
}
