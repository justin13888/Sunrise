# @sunrise/i18n

The string catalog generator: it reads `i18n/*.toml` (ICU MessageFormat, CLDR plural rules) and emits
TypeScript, Swift (with a String Catalog) and Rust bindings into `generated/`. The rules for the
catalog are in [`docs/10-cross-cutting/i18n.md`](../../docs/10-cross-cutting/i18n.md).

It also emits the pseudo-locale for development builds (`pseudo.ts`, `Pseudo.xcstrings`); how to
switch it on is in the same document, under Pseudo-locale.

```bash
mise run i18n                 # regenerate the bindings
mise run i18n-check           # fail if the committed bindings have drifted
mise run i18n-plurals <loc>   # plural coverage under en, pl and ar (or the locales named)
```

## Adding a translation

No other language is accepted until the infrastructure in [#1450](https://github.com/justin13888/Sunrise/issues/1450) is done. When it is:

Copy the keys you are translating from `i18n/en.toml` into `i18n/<locale>.toml` (`pl.toml`,
`pt-BR.toml`), then run `mise run i18n` and `mise run i18n-plurals <locale>`. A key you leave out
falls back to English. The plural check fails if a plural is missing one of the language's CLDR categories.
