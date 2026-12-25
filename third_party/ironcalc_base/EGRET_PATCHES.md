# Egret patches to ironcalc_base 0.9.1

Upstream: crates.io `ironcalc_base` 0.9.1 (git `eb9ca75bd`, path `base/`). The first commit that
added this directory is the registry source unchanged; every later change is listed here and
marked in code with a `EGRET PATCH (<id>)` comment. Wired in by `[patch.crates-io]` in the root
`Cargo.toml`.

`examples/` is kept: `src/lib.rs` includes both files into its crate docs, so the crate does not
compile without them. `src/test` is kept too: it is upstream's own suite (cfg(test) only, nothing in Egret compiles against
it) and is the check that a patch did not move other functions. Run it from a copy outside the
workspace, e.g. `cp -a third_party/ironcalc_base /tmp/ic && cd /tmp/ic && cargo test --lib`.

| Id | File | Change | Why | Pinned by |
| --- | --- | --- | --- | --- |
| build-git | `build.rs` | Emit `GIT_VERSION=unknown`, never run git | Inside Egret's repo `git describe` read Egret's commit, so each commit or dirty tree rebuilt the crate and everything above it. Same value as the registry build | `INFO` is refused in Sheets (`egret-sheets-formula` registry) |
