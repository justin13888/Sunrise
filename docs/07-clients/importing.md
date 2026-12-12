---
status: living
---

# Importing tasks

`sunrise import tasks` creates one task per row of a JSONL or CSV file, and is
safe to run again: a second run of the same file updates the tasks the first
one made instead of making them twice. It is how a script moves a task list
out of another app: export from the app, convert to this page's schema, import.

```
sunrise import tasks <path|-> [--format jsonl|csv] [--source <name>]
    [--create-missing] [--dry-run] [--json]
```

## Why the CLI, and not the REST API

The relay's REST API ([`schemas/generated/openapi.v1.json`](../../schemas/generated/openapi.v1.json))
never sees a task. Every task travels as an op sealed on the device that wrote
it, under a key the relay does not hold
([`../03-crypto/`](../03-crypto/)): the API carries ciphertext, devices and
blobs, and has no route that takes a title. A plaintext import therefore has
to run where the vault's keys are, which is a paired device. The CLI is one,
with the core linked in, so `sunrise import tasks` writes the same ops the
apps write and they sync like any other edit.

## Pairing the CLI as a device

The CLI opens its own vault, `SUNRISE_VAULT` (see [`overview.md`](./overview.md#cli)).
To import into the account the apps already use, pair it into that account
once, then import and sync:

```bash
export SUNRISE_VAULT=~/.sunrise-import
export SUNRISE_SYNC_URL=https://sunrise.example.com
sunrise login                    # when the relay has an OIDC issuer
sunrise pair join                # shows a pairing code and six digits;
                                 # add the device from the app (or with
                                 # `sunrise pair add <code>` on another CLI)
sunrise import tasks tasks.jsonl --source todoist --create-missing
sunrise sync --once              # send the new tasks to the relay
```

[`overview.md` §Pairing](./overview.md#pairing) is the whole pairing flow. A
vault that has never been paired works too: the tasks land in it and stay
there.

## The schema

Version 1. Each row is one task. In JSONL a row is one JSON object per line
(blank lines are skipped); in CSV it is one record under a header row naming
the columns, RFC 4180 quoting, `contexts` separated by `;`.

| Field | Type | |
|---|---|---|
| `external_id` | string (a number is read as its digits) | **Required.** The row's id in the app it came from. With `--source` it decides which task the row is. |
| `title` | string | **Required.** Taken verbatim: `#`, `@`, `!` and `^` in it are text, never capture tokens. At most 512 characters. |
| `note` | string | Plain text; a blank line starts a paragraph. |
| `stream` | string | A stream's name, or its `str_…` id. `none`, `-` or `inbox` files the task in no stream. |
| `contexts` | list of strings | Context names (a leading `@` is ignored), or `ctx_…` ids. |
| `priority` | 1 to 5 | 1 is the highest. |
| `estimate` | duration | Minutes as a number (`30`), or `45m`, `2h`, `1h30m`, `1d`. |
| `planned_at` | time | When you mean to do it. |
| `target_at` | time | The soft deadline. |
| `due_at` | time | The hard deadline. |
| `done` | boolean | `true` completes the task, `false` reopens a done one. A task cancelled in the app stays cancelled. CSV also reads `yes`/`no`, `1`/`0` and `x`. |
| `schema` | `1` | Optional. A row that names another version is refused. |

A **time** keeps the kind its spelling says
([ADR-0066](../11-adr/0066-times-survive-travel.md)):

| Written | Means |
|---|---|
| `2026-05-01` | that whole day, wherever you are |
| `2026-05-01T09:00` | 09:00 wherever you are (floating) |
| `2026-05-01T09:00:00Z`, `2026-05-01T09:00:00-04:00` | that instant |
| `2026-05-01T09:00-04:00[America/New_York]` | 09:00 in New York, wherever you are |

A field that is left out, `null`, an empty string or an empty list is **not
stated**. A new task does not have it, and a re-import leaves what the task
holds, so a plan you set in the app survives re-importing a file that has
none. A field the schema does not have refuses the row, so a typo such as
`due` for `due_at` is caught instead of dropped.

Streams and contexts are matched by exact name, case aside, among the live
ones; `Work` never matches `Workout`. A name nothing has refuses the row,
unless `--create-missing` creates it.

## Idempotence

A row's task id is derived from `(source, external_id)`:
`BLAKE3("sunrise.import_task.v1" || u64_be(len(source)) || source ||
external_id)`, first 16 bytes (`sunrise_domain::imported_task_id`). Calendar
imports have used the same rule for blocks since the start
(`crates/sunrise-domain/src/import.rs`). So:

- **Re-running a file updates rather than duplicates.** A row whose task
  exists writes only the stated fields that differ, as an ordinary edit; a
  row that matches is `unchanged` and writes nothing.
- **Two devices converge.** Importing the same file on two paired devices
  derives the same ids, so the writes merge into one task per row.
- **`--source` is part of the id.** The default is `import`. Name the app the
  file came from (`--source todoist`), so two apps whose ids are both `1`
  stay two tasks, and keep the name the same between runs.

A task the user deleted after importing it is refused, not brought back:
`sunrise restore <id>` brings it back, and the next import then updates it.

## Validation, dry runs and refusals

The whole file is read, checked and compared with the vault before anything
is written. If any row is refused, nothing is written and the command exits
non-zero, with every refused row and its reason in the report.
`--dry-run` does everything except the writes, so it shows what a real run
would create, update, leave and refuse.

A row is refused for a missing `external_id` or `title`, a field of the wrong
type or not in the schema, a priority outside 1 to 5, an unreadable estimate,
time or `done`, a title over the limit, an `external_id` an earlier row
already used, an unknown or ambiguous stream or context, or a task that was
deleted. A CSV file with no header, a header missing `external_id` or `title`,
an unknown column or an unclosed quote is refused as a whole, at line 1.

Imports are not recorded in `sunrise undo`'s history: undoing one row of
hundreds is not what "undo the import" means. Re-import a corrected file
instead.

## The report

Without `--json`, stdout has one tab-separated record per row, in file order:

```
created	1	tsk_…	t-1	Pay rent
updated	2	tsk_…	t-2	title,due_at
unchanged	3	tsk_…	t-3
refused	4	-	t-4	`priority` "9" is not 1-5
```

and stderr a summary (`1 created, 1 updated, 1 unchanged, 1 refused`). With
`--json`, stdout is one document:

```json
{
  "schema": 1,
  "source": "todoist",
  "dry_run": false,
  "applied": true,
  "created_streams": ["Home"],
  "created_contexts": [],
  "created": [{"line": 1, "external_id": "t-1", "id": "tsk_…"}],
  "updated": [{"line": 2, "external_id": "t-2", "id": "tsk_…", "changed": ["title", "due_at"]}],
  "unchanged": [{"line": 3, "external_id": "t-3", "id": "tsk_…"}],
  "refused": []
}
```

`applied` is `false` on a dry run and whenever a row was refused. `changed`
names schema fields. A refused row carries `reason`, and `id` is `null` when
the row could not be read.

`sunrise capture --json` prints `{"id": …, "title": …}`, for a script that
adds tasks one at a time through the capture grammar instead.

## Examples

JSONL:

```json
{"external_id": "t-1", "title": "Pay rent", "stream": "Home", "contexts": ["computer"], "priority": 1, "due_at": "2026-06-01"}
{"external_id": "t-2", "title": "Renew passport", "estimate": "45m", "planned_at": "2026-05-20T09:00"}
{"external_id": "t-3", "title": "Return library books", "note": "Two of them.\n\nThe third is lost.", "done": true}
```

CSV:

```csv
external_id,title,stream,contexts,priority,due_at,done
t-1,Pay rent,Home,computer,1,2026-06-01,
t-2,"Call Sam, then Ana",Home,phone;errands,,,
t-3,Return library books,,,,,yes
```

## A conversion script

Most apps export JSON or CSV with their own field names. A short script maps
them onto the schema; this one reads a Todoist-style CSV export
(`id,content,description,priority,due_date,completed`) and prints JSONL:

```python
#!/usr/bin/env python3
"""Convert an app's CSV export to `sunrise import tasks` JSONL."""
import csv
import json
import sys

for row in csv.DictReader(sys.stdin):
    task = {
        "external_id": row["id"],
        "title": row["content"],
        "note": row.get("description") or None,
        "stream": "Imported",
        "done": row.get("completed", "").lower() == "true",
    }
    if row.get("priority"):
        # Todoist's 4 is the highest; Sunrise's 1 is.
        task["priority"] = 5 - int(row["priority"])
    if row.get("due_date"):
        task["due_at"] = row["due_date"]  # YYYY-MM-DD: an all-day deadline
    print(json.dumps(task))
```

```bash
python3 convert.py < export.csv > tasks.jsonl
sunrise import tasks tasks.jsonl --source todoist --create-missing --dry-run
sunrise import tasks tasks.jsonl --source todoist --create-missing
```

Run the last line again after the next export: what changed is updated, and
nothing is duplicated.
