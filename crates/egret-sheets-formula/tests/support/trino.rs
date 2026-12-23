//! Runs SQL on the demo Trino for parity harnesses (B4 loads the goldens through this).
//!
//! * `EGRET_TRINO_CONTAINER=egret-demo-trino-demo-1`: `docker exec <container> trino --execute …`
//!   (same convention as `tests/parity_tab_trino.rs`).
//! * `EGRET_TRINO_URL=http://localhost:8080`: the `trino` CLI on `PATH` with `--server <url>`.
//!
//! With neither set, [`Trino::from_env`] returns `Err(reason)`; callers print it and skip. A harness must
//! never treat a missing Trino as a pass: use [`skip`] so the reason is visible in the test output.
#![allow(dead_code)]

use std::process::Command;

pub enum Trino {
    Container(String),
    Url(String),
}

impl Trino {
    pub fn from_env() -> Result<Trino, String> {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        if let Some(c) = get("EGRET_TRINO_CONTAINER") {
            return Ok(Trino::Container(c));
        }
        if let Some(u) = get("EGRET_TRINO_URL") {
            return Ok(Trino::Url(u));
        }
        Err("neither EGRET_TRINO_CONTAINER nor EGRET_TRINO_URL is set".into())
    }

    /// Result rows split on commas, fields exactly as the CLI prints them in `CSV_UNQUOTED`.
    pub fn query(&self, sql: &str) -> Result<Vec<Vec<String>>, String> {
        let mut cmd = match self {
            Trino::Container(c) => {
                let mut cmd = Command::new("docker");
                cmd.args(["exec", c, "trino"]);
                cmd
            }
            Trino::Url(u) => {
                let mut cmd = Command::new("trino");
                cmd.args(["--server", u]);
                cmd
            }
        };
        let out = cmd
            .args(["--output-format", "CSV_UNQUOTED", "--execute", sql])
            .output()
            .map_err(|e| format!("cannot start trino client: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "trino failed: {}\n{sql}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.split(',').map(str::to_string).collect())
            .collect())
    }
}

/// Prints why a Trino-backed test did not run, in a form that shows up in `cargo test` output.
pub fn skip(test: &str, reason: &str) {
    eprintln!("SKIPPED {test}: {reason} (no Trino parity was checked)");
}
