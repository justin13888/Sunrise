# @sunrise/ui-tokens

The design tokens: TOML sources in `tokens/`, compiled into CSS, TypeScript, Swift and Rust, so a
colour is decided in one place for every client.

`mise run tokens` writes `generated/`, and `mise run tokens-check` fails if the committed output has drifted.
