# sunrise-cli

The `sunrise` command-line client: capture, triage, focus, review, export and sync from a shell, a cron job or over SSH. It drives a real encrypted vault, with no GUI and no daemon.

## Dev and release builds

A debug build (`cargo run`, `cargo test`) keeps its data apart from a release build, so trying
something out never touches the vault a release `sunrise` is used with:

| | Release (`--release`) | Debug |
|---|---|---|
| Vault | `~/.sunrise/vault` | `~/.sunrise-dev/vault` |
| Keystore | `${XDG_DATA_HOME:-~/.local/share}/sunrise/keys` | `…/sunrise-dev/keys` |
| Saved views | `${XDG_CONFIG_HOME:-~/.config}/sunrise/views.toml` | `…/sunrise-dev/views.toml` |

`SUNRISE_VAULT` and `SUNRISE_KEYSTORE` override both.

## Try it

```bash
export SUNRISE_VAULT=$(mktemp -d)
cargo run -q -p sunrise-cli -- capture 'Renew passport #inbox ^+6h !1 ~1h'
cargo run -q -p sunrise-cli -- capture 'Email Sara about Q3'
cargo run -q -p sunrise-cli -- today
cargo run -q -p sunrise-cli -- inbox
cargo run -q -p sunrise-cli -- next               # the planner's ranked picks
cargo run -q -p sunrise-cli -- search passport
cargo run -q -p sunrise-cli -- review             # this week, folded
cargo run -q -p sunrise-cli -- export trends json # to stdout, for jq

# triage what is already captured:
cargo run -q -p sunrise-cli -- edit <id> '!1 @home ~45m'   # re-facet a task
cargo run -q -p sunrise-cli -- defer <id> tomorrow         # bumps deferred_count
cargo run -q -p sunrise-cli -- drop <id>                   # cancel: it will not be done
cargo run -q -p sunrise-cli -- delete <id>                 # delete: gone from every list
cargo run -q -p sunrise-cli -- stream errands              # the tasks in one stream
cargo run -q -p sunrise-cli -- context home                # …and in one context
cargo run -q -p sunrise-cli -- streams move errands last   # syncs; writes sort_order
cargo run -q -p sunrise-cli -- vaults                      # accounts on this machine
cargo run -q -p sunrise-cli -- vault info                  # which vault this is, without its key
cargo run -q -p sunrise-cli -- vault reset --yes           # set it aside and start empty
cargo run -q -p sunrise-cli -- vault restore <directory>   # put one back

# calendar interchange (RFC 5545), both directions:
cargo run -q -p sunrise-cli -- ical import meetings.ics   # or `-` for stdin
cargo run -q -p sunrise-cli -- ical export week out.ics   # or omit the path for stdout
```

## Capture syntax

Capture syntax is `#stream @context ^when !priority ~duration *due:when*`.
Anything the parser cannot resolve is reported on stderr and left in the title,
so no input is ever silently dropped. `^when` takes `today`, `tonight`,
`tomorrow`, weekday names (optionally `next friday`), `YYYY-MM-DD`, `+3d` /
`+2w` / `+6h` / `+90m`, and an optional trailing time (`9am`, `14:30`).

Every surface parses that line with the same function
(`sunrise_domain::capture::parse`), so a task captured from a script and one
captured from the app are the same task.

`edit` takes the same grammar applied to a task that already exists, with one
deliberate difference: a bare word is refused rather than read as a new title,
and **one bad token rejects the whole line**. A script that mistyped one token
is better served by a non-zero exit than by four of its five changes landing. A
new title goes through `sunrise retitle <id> <text>` instead.

`ical import` is idempotent: a block's id is derived from `(source, uid)`, so
re-importing the same file updates the blocks it already made instead of
minting duplicates. Anything the RFC 5545 subset does not model (`VTODO`,
`VALARM`, `VTIMEZONE`, `RRULE` and the rest) is **reported on stderr**, never
dropped silently.

## More

Pairing two vaults and syncing them through a local relay is in
[`docs/07-clients/overview.md`](../../docs/07-clients/overview.md#two-devices-on-one-machine).
`mise run e2e-cli` runs the CLI's end-to-end tests.
