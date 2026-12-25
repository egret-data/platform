// EGRET PATCH (build-git): never run git. Vendored inside Egret's repo, `git describe` would
// read Egret's commit, so every commit or dirty tree rebuilt this crate and its dependents.
// The crates.io build sees no repository and says "unknown"; keep that. INFO("release") is
// refused in Sheets anyway.
fn main() {
    println!("cargo:rustc-env=GIT_VERSION=unknown");
}
