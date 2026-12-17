# sunrise-build-stamp

Stamps a crate with the git commit it was built from, so a bug report or a log names the exact commit behind it.

A build-dependency, not a dependency. A shipping crate calls it from its `build.rs`:

```rust
fn main() {
    sunrise_build_stamp::emit();
}
```

and reads three compile-time variables:

| Variable | Value |
|---|---|
| `SUNRISE_GIT_SHA` | The full commit hash, or `unknown` with no git checkout (a source tarball) |
| `SUNRISE_GIT_DIRTY` | `true` when tracked files differ from that commit, else `false` |
| `SUNRISE_GIT_DESCRIBE` | The hash with `-dirty` appended when it is dirty |

`SUNRISE_BUILD_COMMIT` set in the build's environment replaces the hash and skips git entirely, as it does for `sunrise-server`; `SUNRISE_BUILD_DIRTY=1` then marks it dirty. The script reruns when `HEAD`, the branch it points at or the index moves, so an incremental build does not keep an old commit. An edit that has not touched the index yet (no `git status`, `git add` or commit since) can leave the dirty flag a step behind.

Only the leaf crates call it (`sunrise-core-bindings` and `sunrise-cli`). A crate deeper in the graph that read the stamp would be rebuilt, with everything above it, on every commit.
