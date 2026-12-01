# Workflow WorkingDirectory on Kubernetes + K8s refusal split — package #17b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a `WorkingDirectory` block's children run on the Kubernetes runner (snapshot copy-in before `ready`, copy-out before `ended`), and split the blanket Kubernetes runner-property refusal into an accurate "operator config, not author-settable" class (§3.1) and a genuinely-unknown class.

**Architecture:** `KubernetesRunner` gains `restore_snapshot` (object-store tar → `snapshot::admit` → `tar -x` exec stdin of the `files-in` init container, before the `ready` marker) and `carry_out_snapshot` (`tar -c` of `WORKING_DIR` from the `files-out` sidecar → `snapshot::admit` → `ObjectStore::put_stream`, after `main` ends and before `ended`), both keyed on `task.working_dir`, mirroring `DockerRunner::copy_in_snapshot` / `carry_out_snapshot`. `pod_spec::build` must also create `files-in` when the task has a `working_dir` (today it is created only when the task has input files). The `task.working_dir.is_some() && spec.kind != Docker` refusal in `handlers/script.rs` is removed. In `scripts::parse`, a `KUBERNETES_REFUSED` list gets a §3.1 kept-design message; every other non-implemented Kubernetes key gets a reworded "unknown" message.

**Tech Stack:** Rust (`kube`/`k8s-openapi` exec, tokio). **No Kestra oracle** — the Kubernetes runner is Enterprise-only (spec §2.1); this package is egret-original (a feature close + a refusal-accuracy change), not a parity port.

## Global Constraints

- Base: branches off fresh `main` (independent of 17a/17d — it touches `worker/k8s/*` + `worker/handlers/script.rs` + the Kubernetes arm of `scripts::parse`, not the Docker runner-prop parsing). Task 0 records the real BASE (`git rev-parse HEAD` after rebasing onto fresh `main`).
- **Migration-free.** Task 0 confirms.
- `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean before push.
- Scoped test runs include `--test worker --test routes --test execution_timestamps` AND **`--test scripts_gate --test publish`** — **MANDATORY** because Task 3 edits the Kubernetes runner-property refusal in `scripts/mod.rs`: those suites encode the old refusal contract and are invisible to diff-based reviews (the #17c PR #931 lesson: a suite not on the list is never run, and reds the full CI). Task 0 must `grep -rn` all of `crates/egret-workflow/tests/` AND `src/` for the old blanket Kubernetes message (`accepts only pullPolicy, resources and delete`) and the Kubernetes keys (`namespace`, `serviceAccountName`, `nodeSelector`, `tolerations`, `affinity`, `hostNetwork`, `hostPath`, `securityContext`, `privileged`, `priorityClassName`, `volumes`) and the old WorkingDirectory refusal text (`runs on the Docker runner only`) **before changing them**, naming every hit's test binary so each task runs it. WorkingDirectory DB tests live in `tests/working_dir_claims.rs` (no Docker; V3 pinned there) and `tests/working_dir_docker_live.rs` (needs a Docker daemon) — Task 2 adds `--test working_dir_claims` to the scoped bar.
- **Census moves ONLY in the reconcile task (Task 4).** Tasks 1–3 run SCOPED + unit tests but do NOT regenerate `spec/schema/property-treatment.json` / `README.md`. (Expected: no move at all — Task 0 confirms; Task 4 proves it by running the census goldens unchanged.)
- **Live Kubernetes is NOT available here.** K8s runtime tests are gated (`EGRET_TEST_KIND=1`, reported IGNORED otherwise — the hand-rolled `main` in `tests/k8s_runner_live.rs`); the shared `snapshot::admit` path is covered by the live Docker suite (`working_dir_docker_live.rs`) + `snapshot.rs` unit tests, and the K8s tar wiring by pure-helper unit tests + the gated live cases (the #17c precedent for the K8s `find` collector). Do not claim the K8s runtime path is verified; claim exactly what ran.
- **No author-settable Kubernetes identity/placement/security surface** (user decision 2026-12-01): `KUBERNETES_REFUSED` makes the refusal legible; it makes nothing settable.
- Read the real `test result:` line, never a `| tail`'d exit code. No `timeout` (not on macOS). Postgres for DB-gated tests: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret`.
- English code and commits; Conventional Commits. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **The controller does all git** (branch, commit, push, PR); implementers implement + test only. Steps below that show `git add` / `git commit` are the controller's.
- Docs: user-visible (it lifts a documented limitation); the bilingual `egret-data/docs` update is owed as the combined #17 follow-up docs PR (out of scope here; tracked). The in-repo roadmap (`docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`) IS updated in Task 3.

---

## File Structure

- `crates/egret-workflow/src/worker/k8s/pod_spec.rs` *(modify)* — `needs_files_in` predicate + its use at `build` (`:322` `has_inputs`, `:399` `init_containers`); unit tests.
- `crates/egret-workflow/src/worker/k8s/runner.rs` *(modify)* — `snapshot_store`, `restore_snapshot`, `carry_out_snapshot`, `snapshot_tar_create`; `drive` (`:376`) start loop + copy-out call; `upload`/`upload_once` (`:714`/`:728`) split; unit tests.
- `crates/egret-workflow/src/worker/k8s/mod.rs` *(modify)* — doc table row for the snapshot.
- `crates/egret-workflow/src/worker/handlers/script.rs` *(modify)* — remove the `!= Docker` refusal (`:751-762`); unit test beside `:1026-1090`.
- `crates/egret-workflow/src/scripts/mod.rs` *(modify)* — `KUBERNETES_REFUSED` (beside `KUBERNETES_IMPLEMENTED` `:260`); the refusal match in `parse` (`:760-775`); the unit test at `:1240-1247`.
- `crates/egret-workflow/tests/k8s_runner_live.rs` *(modify, gated)* — two WorkingDirectory cases.
- `crates/egret-workflow/tests/working_dir_claims.rs` *(modify)* — the K8s V3 / lifted-refusal DB test (stub runner, no cluster).
- `crates/egret-workflow/tests/scripts_gate.rs` *(modify)* — the Kubernetes closed-set test (`:439-500`): unknown-key case.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify)* — §3.1 bullet, `:438` row, note 9 (`:189`).
- `crates/egret-workflow/src/spec/schema/property-treatment.json` / `README.md` *(verify unchanged, Task 4)*.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record findings in the task report.

- [ ] **BASE + migration verdict.** `git rev-parse HEAD` after rebasing onto fresh `main`; confirm no migration is needed (expect free: no schema, `working_dir`/`working_dir_snapshot` columns already exist).
- [ ] **files-in / files-out hooks and marker ordering (`worker/k8s/runner.rs`).** Record: `drive` (`:376`) start loop — `uploaded = !cmds.has_inputs()` (`:385`), `Phase::Running` of `FILES_IN` → `self.upload(name, cmds)` (`:415-427`), `Phase::Terminated { exit: 0 }` → already uploaded; `upload` (`:714`) retries `Error::Internal` up to `UPLOAD_ATTEMPTS`; `upload_once` (`:728`) = `tar -x` via `exec_within(.., Limit::Idle(UPLOAD_IDLE))` + `extract_verdict`, the `wc -c` verification, then `touch {MARKERS_DIR}/{READY_MARKER}` in `FILES_IN` (`:785-791`); `main` starts only after the init container exits on `ready`. After main ends: `eviction` check, then outputs (`download` `:810`, one `tar -c` per name through `exec_out` `:977` + `tar_create` `:1841`); the `ended` marker is uploaded by `release` → `signal_ended` (`:361`, `:1540`) after the outcome commits when `spec.delete` is false. So copy-out belongs between the `ended`-check block (`:532-536`) and `download` (`:539`), exactly where Docker's sits before `collect_output_files`.
- [ ] **The init-container gate (spec gap).** `pod_spec::build` creates `files-in` only when `cmds.has_inputs()` (`pod_spec.rs:322`, `:399-409`; `TaskCommands::has_inputs` `commands.rs:413` = inline or stored inputs or `output_directory`). A WorkingDirectory child with no inputs has **no `files-in`** today, so copy-in has nowhere to run. Confirm, and confirm `drive` marks `uploaded = true` up front in that case. Both sites must change (Task 1).
- [ ] **`snapshot::admit` signature** (`worker/snapshot.rs:64`): `pub(crate) async fn admit(src: &mut (dyn AsyncRead + Send + Unpin), dst: &mut (dyn AsyncWrite + Send + Unpin), cap: u64) -> Result<u64, SnapshotError>`; `SnapshotError` variants `TooLarge{cap,size}`, `Refused(String)`, `Archive(String)`, `Io(io::Error)` (`snapshot.rs:40-52`); drops the root `./` entry, strips `./`, rejects symlinks and escaping names. Record the `TarError::Write(io::Error)` shape used by `judge_write` (`runner.rs:1779`) — the restore maps `SnapshotError::Io` onto it.
- [ ] **DockerRunner invocation sites to mirror.** `copy_in_snapshot` (`worker/commands.rs:2035-2075`): `snapshot_store()?` → `files.store.get_stream(&wd.start_from)` → spawn the copy → `snapshot::admit(&mut stored, &mut stdin, wd.cap)` → on `Err` kill + `Error::Internal("…could not be restored: {e}")` → status → classify. Called at `commands.rs:2168-2169` **before** the container's own inputs (`:2170`, "may overwrite a file of it"). `carry_out_snapshot` (`:2090-2135`): `copy_out` → `tokio::io::duplex(256 * 1024)` → `put_stream(&wd.carry_to, &mut reader, None)` joined with `admit(&mut out.stdout, &mut writer, wd.cap)` → `Ok(None)` / `Ok(Some(problem))` for `TooLarge | Refused` (object deleted, the AUTHOR's failure) / `Err(Internal)` for anything else (object deleted). Called at `:2243-2244`, "whatever the exit code", setting `result.failure = Some(problem)`. `snapshot_store` (`:2143`) = `self.files.clone().ok_or_else(Internal "a WorkingDirectory needs internal storage …")`; `KubernetesRunner` has the same `files: Option<Arc<FileStore>>` (`runner.rs:174`, set by `with_files`; `runtime.rs:934-940` installs it).
- [ ] **The cap — a spec premise to measure (spec §3.1 / decision 4).** `WorkingDirCarry.cap` (`worker/mod.rs:239-251`, `max_task_bytes`) is what both Docker copy-in/out pass to `admit`; the emptyDir `sizeLimit` (`pod_spec.rs:423-428`, = `resources.limit.ephemeral_storage` after `effective_resources`, `None` when no limit configured) is a separate pod-level node-disk bound (exceeding it evicts the pod; `eviction` reports it). **Conclusion to record: K8s uses `wd.cap` like Docker; `sizeLimit` stays an independent ceiling, it is NOT the snapshot cap.** The spec's "snapshot cap = emptyDir sizeLimit" is corrected here (see Self-Review).
- [ ] **Helper image `tar` flavour.** `deploy/docker/task-helper.Dockerfile` is Alpine/BusyBox: confirm `tar -c -f - -C <dir> -- .` and `tar -x -f - -C <dir>` are the applets already used (`runner.rs:1802-1851`), so `.` as the member needs no new capability.
- [ ] **Census mechanism.** `property-treatment.json` lists `taskRunner` as one `"honoured"` cell per script row (e.g. `:1589`, `:1628`, `:1663`, `:1695`); confirm no nested `taskRunner.*` / Kubernetes property rows exist, so neither WorkingDirectory-on-K8s nor the message split can move a cell (spec §3.3). Record how `measure.rs` reads `KUBERNETES_IMPLEMENTED` / `DOCKER_REFUSED` (`grep -rn "DOCKER_REFUSED" src tests` shows only `scripts/mod.rs` + `tests/scripts_gate.rs:349-351`; there is no `KUBERNETES_REFUSED` consumer to mirror).
- [ ] **Grep-all-tests sweep (the #17c-lesson defence).** `grep -rn` across **all** of `crates/egret-workflow/tests/` and `src/` for the strings listed in Global Constraints. Known hits to confirm and extend: `src/scripts/mod.rs:760-775` (the blanket branch) and `:1240-1247` (unit test of the old message); `tests/scripts_gate.rs:439-500` (`the_kubernetes_runner_is_a_closed_set`: `namespace`, `serviceAccountName` → `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED`); `src/worker/handlers/script.rs:756-760` (the refusal; no test asserts its text — confirm); `tests/publish.rs` (confirm no Kubernetes taskRunner-key case). Record each hit's binary (`--lib` vs `scripts_gate` vs `publish` vs `worker`).
- [ ] **WorkingDirectory test inventory.** `tests/working_dir_claims.rs` (V3 pinned at `:1344-1387`, `HOOKED_BLOCK` `:1171`, helpers `registry`/`settle`/`block_row`/`child_row`), `tests/working_dir_docker_live.rs` (Docker `registry(pool)` `:56-79`, `child`/`block` YAML builders), `src/worker/handlers/script.rs` tests (`Spy` from `container::testing`, `input()` from `handlers/mod.rs:212`, `script()`/`allow()` `:893-935`). Confirm `TaskRunner` (`commands.rs`) has only `run` as a required method (the stub runner in Task 2 relies on it).
- [ ] **K8s live harness.** `tests/k8s_runner_live.rs`: hand-rolled `main` (`:2589`), the `cases()` list (`:2561`, `case!(name)`), helpers `runner()`, `task_for`, `shell`, `collecting`, `contents`, `suite_files()` (a `MemStore`), `wait_gone`. New cases register there.

---

## Task 1: K8s snapshot copy-in / copy-out

**Files:**
- Modify: `crates/egret-workflow/src/worker/k8s/pod_spec.rs`, `crates/egret-workflow/src/worker/k8s/runner.rs`, `crates/egret-workflow/src/worker/k8s/mod.rs`, `crates/egret-workflow/tests/k8s_runner_live.rs`
- Test: `pod_spec.rs` + `runner.rs` `#[cfg(test)]`; `tests/k8s_runner_live.rs` (gated)

**Interfaces:**
- Produces: `pod_spec::needs_files_in(task, cmds) -> bool`; `KubernetesRunner::restore_snapshot` / `carry_out_snapshot` (private); `runner::snapshot_tar_create() -> Vec<String>` (pure). Nothing is reachable from a handler until Task 2 lifts the refusal.

- [ ] **Step 1: Failing tests (pure).**

In `pod_spec.rs` `mod tests` (reuse `task()`, `cmds()`, `k8s()`, `cfg()`, `built`, `pod_spec`):

```rust
fn carry() -> crate::worker::WorkingDirCarry {
    crate::worker::WorkingDirCarry {
        start_from: "s3://b/p/start.tar".into(),
        carry_to: "s3://b/p/end.tar".into(),
        cap: 1 << 20,
        outputs: vec![],
    }
}

#[test]
fn a_working_directory_child_gets_files_in_even_with_no_input_files() {
    let mut t = task();
    t.working_dir = Some(carry());
    assert!(!cmds().has_inputs(), "premise: this task has no input files");
    assert!(needs_files_in(&t, &cmds()));
    let p = build(&t, &cmds(), &k8s(), &cfg()).expect("builds");
    let inits = pod_spec(&p).init_containers.as_ref().expect("files-in is created");
    assert!(inits.iter().any(|c| c.name == FILES_IN));
}

#[test]
fn a_task_with_neither_inputs_nor_a_working_directory_keeps_no_files_in() {
    assert!(!needs_files_in(&task(), &cmds()));
    assert!(pod_spec(&built(&cmds(), &k8s())).init_containers.is_none());
}
```

In `runner.rs` `mod tests`:

```rust
#[test]
fn the_snapshot_copy_out_archives_the_whole_working_dir_to_stdout() {
    assert_eq!(
        snapshot_tar_create(),
        vec!["tar", "-c", "-f", "-", "-C", WORKING_DIR, "--", "."],
        "`admit` drops the archive's own `./` root entry, so `.` is the member"
    );
}

#[test]
fn the_snapshot_copy_in_extracts_into_the_working_dir_root() {
    let cmd = extract_command();
    assert_eq!(cmd.last().map(String::as_str), Some(WORKING_DIR));
    assert!(cmd[2].contains("tar -x -f - -C \"$1\""), "{cmd:?}");
}
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib worker::k8s::` → compile errors (`needs_files_in`, `snapshot_tar_create` do not exist).

- [ ] **Step 3: Implement.**

`pod_spec.rs` — add next to `build`:

```rust
/// Whether the pod needs its `files-in` init container: the task has input
/// files to stage, OR it is a `WorkingDirectory` child, which starts from its
/// block's snapshot (spec §3.1) and so needs a place to restore it before
/// `main` starts even when it has no files of its own.
pub(crate) fn needs_files_in(task: &TaskInput, cmds: &TaskCommands) -> bool {
    cmds.has_inputs() || task.working_dir.is_some()
}
```

and in `build` replace `let has_inputs = cmds.has_inputs();` (`:322`) with `let has_inputs = needs_files_in(task, cmds);` (the one other use is `init_containers: has_inputs.then(...)` at `:399`; leave it).

`runner.rs` — module-level pure helper beside `tar_create` (`:1841`):

```rust
/// `tar -c` of the WHOLE working directory, to stdout: the
/// `WorkingDirectory` copy-out (spec §3.1). The `.` member's own root entry
/// is dropped by [`snapshot::admit`](crate::worker::snapshot::admit), which
/// also strips leading `./`, so what is stored is exactly what was admitted.
fn snapshot_tar_create() -> Vec<String> {
    tar_create(".")
}
```

`runner.rs` — the two operations, in `impl KubernetesRunner` after `download` (before `exec_out`). Shapes mirror `DockerRunner::copy_in_snapshot` (`commands.rs:2035-2075`) and `carry_out_snapshot` (`:2090-2135`):

```rust
/// Internal storage for the snapshots; the Docker runner's `snapshot_store`
/// (`commands.rs:2143`), same message.
fn snapshot_store(&self) -> Result<std::sync::Arc<crate::storage::FileStore>> {
    self.files.clone().ok_or_else(|| {
        Error::Internal(anyhow::anyhow!(
            "a WorkingDirectory needs internal storage for its snapshots, and none is installed"
        ))
    })
}

/// Restore the snapshot a `WorkingDirectory` child starts from into the
/// working-dir emptyDir (spec §3.1): the stored archive is read from the
/// store, admitted by [`snapshot::admit`] on the way (a link or a name that
/// climbs is refused before the pod sees it), and written to the stdin of a
/// `tar -x` exec in `files-in` -- the same command, drain and verdict as the
/// input files' ([`extract_command`], [`extract_verdict`]). Runs BEFORE the
/// child's own inputs, which may overwrite a file of it, and before `ready`.
///
/// A snapshot the store does not hold is the store's failure (`Err`), not an
/// empty directory: the caller has already checked the block's pointer.
async fn restore_snapshot(&self, name: &str, wd: &crate::worker::WorkingDirCarry) -> Result<()> {
    let files = self.snapshot_store()?;
    let mut stored = files.store.get_stream(&wd.start_from).await.map_err(|e| {
        Error::Internal(anyhow::anyhow!(
            "the working-directory snapshot {} could not be read: {e}",
            wd.start_from
        ))
    })?;
    let ap = AttachParams::default()
        .container(FILES_IN)
        .stdin(true)
        .stdout(true)
        .stderr(true)
        .max_stdin_buf_size(64 * 1024)
        .max_stdout_buf_size(64 * 1024)
        .max_stderr_buf_size(64 * 1024);
    let mut proc = match self.pods().exec(name, extract_command(), &ap).await {
        Ok(p) => p,
        Err(kube::Error::Api(ae)) if ae.code == 404 => return Err(deleted(name)),
        Err(e) if is_forbidden(&e) => return Err(self.exec_forbidden(FILES_IN, e)),
        Err(e) => return Err(internal(&format!("exec in {FILES_IN}"), e)),
    };
    let status = proc
        .take_status()
        .ok_or_else(|| internal("exec", "no status channel"))?;
    let stdout = proc.stdout();
    let writer = proc.stdin();
    let stderr = proc.stderr();
    let errs = tokio::spawn(async move { read_capped(stderr, 16 * 1024, true).await });
    let progress = Progress::new();
    let proc_ref = &proc;
    let run = async {
        let write = async {
            let Some(w) = writer else { return Ok(()) };
            let mut w = ProgressWriter {
                inner: w,
                progress: Some(progress.clone()),
            };
            let admitted = crate::worker::snapshot::admit(&mut stored, &mut w, wd.cap).await;
            let wrote = match admitted {
                Ok(_) => w.shutdown().await.map_err(TarError::Write),
                // Our side stopped part-way: `tar -x` would wait for the
                // rest of an archive that is never coming.
                Err(crate::worker::snapshot::SnapshotError::Io(e)) => Err(TarError::Write(e)),
                Err(e) => {
                    proc_ref.abort();
                    return Err(Error::Internal(anyhow::anyhow!(
                        "the working-directory snapshot {} could not be restored: {e}",
                        wd.start_from
                    )));
                }
            };
            progress.touch();
            match wrote {
                Ok(()) => Ok(()),
                Err(TarError::Write(e)) => {
                    Err(internal("writing the snapshot to the exec's stdin", e))
                }
                Err(other) => Err(staging_error(other)),
            }
        };
        let read = async {
            let (out, overflowed) = read_capped(stdout, 64 * 1024, false).await;
            if overflowed {
                proc_ref.abort();
            }
            (out, overflowed)
        };
        tokio::join!(write, read)
    };
    let Some((wrote, (_out, overflowed))) = until_idle(run, &progress, UPLOAD_IDLE).await else {
        proc.abort();
        return Err(internal(
            &format!("exec in {FILES_IN}"),
            format!("no byte moved for {UPLOAD_IDLE:?} (the snapshot restore stalled)"),
        ));
    };
    let stderr = errs.await.map(|(b, _)| b).unwrap_or_default();
    let status = if overflowed { None } else { status.await };
    let _ = proc.join().await;
    // The admission failure (egret's) outranks tar's own status.
    if let Err(e) = wrote {
        // A write that failed because `tar -x` EXITED non-zero is the pod's
        // failure, judged below from the status, exactly as `judge_write`
        // does for the input files.
        if status.as_ref().and_then(|s| s.reason.as_deref()) != Some(EXITED) {
            return Err(e);
        }
    }
    extract_verdict(&ExecOut {
        stdout: Vec::new(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        success: status.as_ref().and_then(|s| s.status.as_deref()) == Some("Success"),
        reason: status.as_ref().and_then(|s| s.reason.clone()),
    })
}
```

> **Two properties this code must keep** (pin them if a unit seam allows, else the gated live cases): (a) an over-cap / refused / corrupt snapshot aborts the exec and is `Error::Internal` (as Docker's, `commands.rs:2063-2070`); (b) a `tar -x` that EXITED non-zero is judged from its status by `extract_verdict` (`InvalidInput`, the task's), which is why a write error is only returned when the status `reason` is not `EXITED` (the same rule as `judge_write`, `runner.rs:1779`). The exec/status plumbing deliberately copies `exec_inner` (`runner.rs:1066-1155`) rather than extending its `write_tar`-only stdin parameter; compile errors on the exact `stored`/`writer` types (`get_stream`'s boxed reader, kube's stdin writer) are for Task 0's measurement to settle, not a reason to change `admit`'s signature.

```rust
/// Copy the working-dir emptyDir out as the snapshot a child leaves behind
/// (spec §3.1): `tar -c` in `files-out` (which mounts the same volume), the
/// stream admitted by [`snapshot::admit`] and written straight into the store
/// under `wd.carry_to` -- no copy on the worker's disk, no whole archive in
/// memory. Runs after `main` ended whatever its exit code (a failed child
/// still leaves the work it did) and before the outputs are collected.
///
/// `Ok(Some(problem))` is the AUTHOR's: an archive over the cap, or a
/// symbolic link in the directory. The object is removed and the child
/// fails with the problem; the block's pointer does not move. `Err` is
/// egret's: the store did not answer, or the stream broke off.
async fn carry_out_snapshot(
    &self,
    name: &str,
    wd: &crate::worker::WorkingDirCarry,
) -> Result<Option<String>> {
    use crate::worker::snapshot::{admit, SnapshotError};
    let files = self.snapshot_store()?;
    let mut out = self.exec_out(name, snapshot_tar_create()).await?;
    let (mut writer, mut reader) = tokio::io::duplex(256 * 1024);
    let store = files.store.clone();
    let uri = wd.carry_to.clone();
    let upload = async move { store.put_stream(&uri, &mut reader, None).await };
    let admission = async {
        let res = admit(&mut out.stdout, &mut writer, wd.cap).await;
        // Closing the write half is what ends the upload; an admission that
        // failed part-way leaves a short object, removed below.
        drop(writer);
        res
    };
    let both = async { tokio::join!(admission, upload) };
    let Some((admitted, stored)) = until_idle(both, &out.progress, EXEC_TIMEOUT).await else {
        out.abort().await;
        let _ = files.store.delete(&wd.carry_to).await;
        return Err(stalled("."));
    };
    match admitted {
        Ok(_) => {
            if let Err(e) = stored {
                out.abort().await;
                let _ = files.store.delete(&wd.carry_to).await;
                return Err(Error::Internal(anyhow::anyhow!(
                    "the working-directory snapshot {} could not be stored: {e}",
                    wd.carry_to
                )));
            }
            let exit = out.finish().await;
            if exit.success() {
                return Ok(None);
            }
            let _ = files.store.delete(&wd.carry_to).await;
            if exit.exited_non_zero() {
                // `tar -c` died part-way (a file that vanished or shrank):
                // the pod's failure, the task's, as `download` judges it.
                return Ok(Some(tar_died(".", "", &exit.stderr)));
            }
            Err(exit.lost("."))
        }
        Err(e @ (SnapshotError::TooLarge { .. } | SnapshotError::Refused(_))) => {
            out.abort().await;
            let _ = files.store.delete(&wd.carry_to).await;
            Ok(Some(e.to_string()))
        }
        Err(e) => {
            let exit = out.finish().await;
            let _ = files.store.delete(&wd.carry_to).await;
            if exit.exited_non_zero() {
                return Ok(Some(tar_died(".", &e.to_string(), &exit.stderr)));
            }
            Err(Error::Internal(anyhow::anyhow!(
                "the working directory of {name} could not be carried out: {e}"
            )))
        }
    }
}
```

`runner.rs` — wire into the lifecycle.

(a) `upload` takes the task (`:714`) and `upload_once` is split. Change the call in `drive` (`:384-427`) to:

```rust
let mut uploaded = !pod_spec::needs_files_in(task, cmds);
// …
Phase::Running => {
    self.upload(name, task, cmds).await?;
    uploaded = true;
}
```

`upload(&self, name, task: &TaskInput, cmds)` passes `task` through its retry loop to `upload_once`. `upload_once` becomes:

```rust
async fn upload_once(&self, name: &str, task: &TaskInput, cmds: &TaskCommands) -> Result<()> {
    // The block's snapshot first, then this child's own inputs, which may
    // overwrite a file of it: the Docker order (`commands.rs:2166-2170`).
    if let Some(wd) = &task.working_dir {
        self.restore_snapshot(name, wd).await?;
    }
    if cmds.has_inputs() {
        self.extract_and_verify_inputs(name, cmds).await?;
    }
    let marker = format!("{MARKERS_DIR}/{READY_MARKER}");
    let out = self
        .exec(name, FILES_IN, vec!["touch".into(), marker], None, 4096)
        .await?;
    if !out.success {
        return Err(internal("uploading the ready marker", out.stderr.trim()));
    }
    Ok(())
}
```

`extract_and_verify_inputs(&self, name: &str, cmds: &TaskCommands) -> Result<()>` is the **verbatim move** of the existing `upload_once` body from `let sources = cmds.tar_sources()?;` (`:729`) through the end of the size-verification `if !out.success || found != expected { return Err(...) }` block (`:783`), ending in `Ok(())`. No behaviour change for a task without a `working_dir` (it already skipped nothing: a task with `has_inputs()` false never reached `upload`).

(b) the copy-out in `drive`, between the `ended` check and the outputs (`:532-539`):

```rust
if let Some(e) = ended {
    return Err(e);
}

// ---- the snapshot the next child starts from (spec §3.1) -----------------
//
// Taken whatever the exit code: a child that failed still leaves the work it
// did, and the block's finish claim reads it. Before the outputs, as Docker's.
if let Some(wd) = &task.working_dir {
    if let Some(problem) = self.carry_out_snapshot(name, wd).await? {
        result.failure = Some(problem);
    }
}

// ---- outputs --------------------------------------------------------------
if cmds.has_outputs() && result.failure.is_none() {
```

`k8s/mod.rs` — add a row to the Kestra-mapping table (`:14-25`):

```text
//! | `WorkingDirectory` children (no Kestra counterpart: the EE runner is not in the OSS tree) | the block's snapshot is restored by `tar -x` into `files-in` before `ready` ([`runner`]'s `restore_snapshot`, through `snapshot::admit`) and carried out by `tar -c .` of the working dir from `files-out` before `ended`, as `DockerRunner`'s `docker cp` pair |
```

- [ ] **Step 4: Run — passes.** `cargo test -p egret-workflow --lib worker::k8s::` → PASS (the four new tests + every existing `pod_spec`/`runner` test; `the_files_out_sidecar_is_always_present` and the init-container count tests must stay green).

- [ ] **Step 5: Gated live cases** (`tests/k8s_runner_live.rs`; they are IGNORED without `EGRET_TEST_KIND=1` and are NOT run here — compile them with `cargo test -p egret-workflow --test k8s_runner_live --no-run`):

```rust
use egret_workflow::worker::WorkingDirCarry;

/// A `WorkingDirectory` snapshot moves between two pods (spec §3.1): child A
/// writes into the working dir and its copy-out stores the snapshot; child B
/// starts from it (copy-in before `ready`), sees A's files, and its OWN input
/// file overwrites one of the snapshot's (snapshot first, inputs second).
async fn a_working_directory_snapshot_round_trips_through_two_pods() {
    let c = client().await;
    let r = runner().await;
    let files = suite_files();
    let (ws, ex) = (Uuid::new_v4(), Uuid::new_v4());
    let uri = |leaf: &str| format!("s3://{}/{}wd/{ex}/{leaf}", files.bucket, files.prefix);
    // The first child's start: an empty ustar archive (two zero blocks).
    files.store.put(&uri("0.tar"), vec![0u8; 1024]).await.expect("seed");

    let (mut a, _rec) = task_for(ws, ex, Uuid::new_v4());
    a.working_dir = Some(WorkingDirCarry {
        start_from: uri("0.tar"),
        carry_to: uri("1.tar"),
        cap: 1 << 20,
        outputs: vec![],
    });
    let out = r
        .run(&a, &shell(&["mkdir sub && echo from-a > sub/a.txt && echo old > b.txt"]), &k8s_spec(), &NoObserver)
        .await
        .expect("no worker failure");
    assert_eq!((out.exit_code, &out.failure), (0, &None), "{out:?}");
    r.release(&a, &k8s_spec()).await.expect("release");
    assert!(wait_gone(&c, &name_of(&a), Duration::from_secs(20)).await);

    let (mut b, _rec) = task_for(ws, ex, Uuid::new_v4());
    b.working_dir = Some(WorkingDirCarry {
        start_from: uri("1.tar"),
        carry_to: uri("2.tar"),
        cap: 1 << 20,
        outputs: vec![],
    });
    let mut cmds = shell(&["cat sub/a.txt b.txt > seen.txt"]);
    cmds.input_files = BTreeMap::from([("b.txt".to_string(), "new".to_string())]);
    cmds.output_files = vec!["seen.txt".into()];
    let cmds = collecting(&b, cmds);
    let out = r.run(&b, &cmds, &k8s_spec(), &NoObserver).await.expect("no worker failure");
    assert_eq!((out.exit_code, &out.failure), (0, &None), "{out:?}");
    assert_eq!(
        contents(&files, &b, &out).await,
        BTreeMap::from([("seen.txt".to_string(), "from-a\nnew".to_string())]),
        "B saw A's file from the snapshot, and its own input won over the snapshot's b.txt"
    );
    r.release(&b, &k8s_spec()).await.expect("release");
    assert!(wait_gone(&c, &name_of(&b), Duration::from_secs(20)).await);
    assert!(files.store.get(&uri("2.tar")).await.is_ok(), "B's copy-out was stored");
}

/// A symbolic link in the directory fails the child by name and stores
/// nothing (the Docker suite's `a_symbolic_link_in_the_directory_fails_the_child_by_name`).
async fn a_symbolic_link_in_a_working_directory_fails_the_child_and_stores_no_snapshot() {
    let c = client().await;
    let r = runner().await;
    let files = suite_files();
    let (ws, ex) = (Uuid::new_v4(), Uuid::new_v4());
    let uri = |leaf: &str| format!("s3://{}/{}wd/{ex}/{leaf}", files.bucket, files.prefix);
    files.store.put(&uri("0.tar"), vec![0u8; 1024]).await.expect("seed");
    let (mut a, _rec) = task_for(ws, ex, Uuid::new_v4());
    a.working_dir = Some(WorkingDirCarry {
        start_from: uri("0.tar"),
        carry_to: uri("1.tar"),
        cap: 1 << 20,
        outputs: vec![],
    });
    let out = r
        .run(&a, &shell(&["ln -s /etc/passwd link"]), &k8s_spec(), &NoObserver)
        .await
        .expect("no worker failure");
    let failure = out.failure.expect("the symbolic link fails the child");
    assert!(failure.contains("symbolic link") && failure.contains("link"), "{failure}");
    assert!(files.store.get(&uri("1.tar")).await.is_err(), "no snapshot object is left");
    r.release(&a, &k8s_spec()).await.expect("release");
    assert!(wait_gone(&c, &name_of(&a), Duration::from_secs(20)).await);
}
```

Register both in `cases()` (`:2561`): `case!(a_working_directory_snapshot_round_trips_through_two_pods),` and `case!(a_symbolic_link_in_a_working_directory_fails_the_child_and_stores_no_snapshot),`.

- [ ] **Step 6: Scoped + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo test -p egret-workflow --test k8s_runner_live --no-run
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/k8s/pod_spec.rs crates/egret-workflow/src/worker/k8s/runner.rs crates/egret-workflow/src/worker/k8s/mod.rs crates/egret-workflow/tests/k8s_runner_live.rs
git commit -m "feat(workflow): snapshot copy-in/out on the Kubernetes runner (WorkingDirectory, not yet reachable)"
```

---

## Task 2: Lift the `!= Docker` refusal

**Files:**
- Modify: `crates/egret-workflow/src/worker/handlers/script.rs`, `crates/egret-workflow/tests/working_dir_claims.rs`
- Test: `script.rs` `#[cfg(test)]`; `tests/working_dir_claims.rs` (DB; needs `DATABASE_URL`, no cluster, no Docker)

**Interfaces:**
- Consumes: Task 1's runner (not exercised here: the stub runner copies the snapshot forward, which is all the block's claims need).
- Produces: a `WorkingDirectory` child on `taskRunner: …Kubernetes` reaches the runner instead of failing.

- [ ] **Step 1: Failing tests.**

(a) `script.rs` tests, beside `:1026-1090` (reuse `Spy`, `allow`, `FixedFeatureState`, `input`):

```rust
/// **A `WorkingDirectory` child runs on the Kubernetes runner** (#17b): the
/// "Docker runner only" refusal is gone and the runner is called, once, with
/// the Kubernetes spec and the task's snapshot (the runner reads
/// `task.working_dir`).
#[tokio::test]
async fn a_working_directory_child_on_the_kubernetes_runner_reaches_the_runner() {
    let spy = Spy::ok(CommandsResult::default());
    let h = Script::new(
        ScriptKind::ShellCommands,
        Arc::new(ScriptRuntime {
            runner_kind: RunnerKind::Kubernetes,
            runner: spy.clone(),
            plugin_configurations: allow(RunnerKind::Kubernetes, &["*", "*/*", "*/*/*"]),
            features: Arc::new(FixedFeatureState(true)),
            files: None,
            pool: None,
        }),
    );
    let mut t = input(scripts::SHELL_COMMANDS, serde_json::json!({
        "commands": ["true"],
        "taskRunner": {"type": scripts::KUBERNETES_RUNNER},
    }));
    t.working_dir = Some(crate::worker::WorkingDirCarry {
        start_from: "s3://b/p/start.tar".into(),
        carry_to: "s3://b/p/end.tar".into(),
        cap: 1 << 20,
        outputs: vec![],
    });
    let out = h.run(&t).await.expect("no worker error");
    assert_ne!(out.state, RunState::Failed, "{:?}", out.message);
    assert_eq!(spy.specs.lock().unwrap().len(), 1, "the runner was called");
    assert_eq!(spy.specs.lock().unwrap()[0].kind, RunnerKind::Kubernetes);
}
```

(b) `tests/working_dir_claims.rs` — the V3 rule on the Kubernetes path (roadmap note 9, "revisit with the Kubernetes runner"). The claims are runner-agnostic, so a stub `TaskRunner` that copies the snapshot forward (what a real runner's copy-out does) stands in for the cluster; the child names the Kubernetes runner, so before this task the child FAILS with the Docker-only message. Add after `a_blocks_failed_finish_claim_runs_neither_errors_nor_finally` (`:1350`):

```rust
use std::sync::Arc;

use egret_core::{Error, Result};
use egret_workflow::scripts::RunnerSpec;
use egret_workflow::worker::commands::{CommandsResult, LineObserver, TaskCommands, TaskRunner};
use egret_workflow::worker::handlers::script::{register, FixedFeatureState, ScriptRuntime};
use egret_workflow::worker::TaskInput;

/// Stands in for the cluster: what the Kubernetes runner's copy-out leaves in
/// the store (the child's directory), without a pod. The block's prepare and
/// finish claims never see which runner produced the object.
struct CopyForward(Arc<egret_workflow::storage::FileStore>);

#[async_trait::async_trait]
impl TaskRunner for CopyForward {
    async fn run(
        &self,
        task: &TaskInput,
        _commands: &TaskCommands,
        _spec: &RunnerSpec,
        _observer: &dyn LineObserver,
    ) -> Result<CommandsResult> {
        if let Some(wd) = &task.working_dir {
            let bytes = self.0.store.get(&wd.start_from).await
                .map_err(|e| Error::Internal(anyhow::anyhow!("{e}")))?;
            self.0.store.put(&wd.carry_to, bytes).await
                .map_err(|e| Error::Internal(anyhow::anyhow!("{e}")))?;
        }
        Ok(CommandsResult::default())
    }
}

fn kubernetes_registry() -> Handlers {
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    let files = egret_workflow::storage::install_mem_for_tests();
    let mut reg = Handlers::with_core_tasks(Some(files.clone()));
    register(
        &mut reg,
        Arc::new(ScriptRuntime {
            runner_kind: egret_workflow::scripts::RunnerKind::Kubernetes,
            runner: Arc::new(CopyForward(files.clone())),
            plugin_configurations: PluginConfigurations(vec![PluginConfiguration {
                r#type: egret_workflow::scripts::KUBERNETES_RUNNER.to_string(),
                values: PluginConfigurationValues {
                    allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                    allowed_types: None,
                },
            }]),
            features: Arc::new(FixedFeatureState(true)),
            files: Some(files),
            pool: None,
        }),
    );
    reg
}

/// The Kubernetes child runs (the refusal is lifted), and when the block's
/// FINISH claim then fails (`outputFiles` names a directory) the block ends
/// `FAILED` and its `errors:`/`finally:` never run -- V3 holds on the
/// Kubernetes path because the claims are runner-agnostic.
#[sqlx::test(migrations = "../../migrations")]
async fn a_kubernetes_child_runs_and_a_failed_finish_claim_still_skips_errors_and_finally(pool: PgPool) {
    egret_test_db::assert_database_url_is_exported();
    let db = egret_metastore::Db { pool: pool.clone() };
    let (ws, _user) = common::seed_workspace(&db).await;
    let reg = kubernetes_registry();
    let src = HOOKED_BLOCK
        .replace(
            "      - id: a\n        type: io.kestra.plugin.core.execution.Fail\n",
            "      - id: a\n        type: io.kestra.plugin.scripts.shell.Commands\n        taskRunner:\n          type: io.kestra.plugin.ee.kubernetes.runner.Kubernetes\n        containerImage: alpine:3.20\n        commands:\n          - 'true'\n",
        )
        .replace(
            "      a.txt: one\n",
            "      a.txt: one\n      sub/x.txt: x\n    outputFiles:\n      - sub\n",
        );
    let ex = egret_workflow::worker::start_execution(&pool, ws, None, &src, serde_json::json!({}))
        .await
        .expect("start");
    settle(&pool, &reg, ex, 40).await;

    let (state, message) = child_row(&pool, ex, "a").await;
    assert_eq!(
        state, "SUCCESS",
        "a Kubernetes child of a WorkingDirectory runs now: {message:?}"
    );
    assert_eq!(block_row(&pool, ex).await.0, "FAILED", "the finish failed");
    let (_, message) = child_row(&pool, ex, "block").await;
    let message = message.unwrap_or_default();
    assert!(
        message.contains("DIRECTORY") && message.contains("outputFiles"),
        "V3 on Kubernetes must fail for the directory copy-out, not for another reason: {message:?}"
    );
    let hooks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workflow.task_runs WHERE execution_id = $1 AND task_id IN ('e', 'z')",
    )
    .bind(ex)
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(hooks, 0, "V3: no `e`/`z` run after a failed finish claim");
}
```

(The `use` lines go with the file's existing imports; `FixedFeatureState` must be reachable from the test crate — if it is `pub(crate)` only, build the feature state with `PgFeatureState::new(pool.clone())` as `working_dir_docker_live.rs:73` does, and enable the feature the way that suite does. Task 0 records which.)

- [ ] **Step 2: Run — fails.**
`cargo test -p egret-workflow --lib worker::handlers::script::` → the new unit test FAILS (`Failed`, message `a child of a WorkingDirectory runs on the Docker runner only`).
`DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test working_dir_claims a_kubernetes_child` → FAILS at `assert_eq!(state, "SUCCESS", …)`.

- [ ] **Step 3: Implement.** In `handlers/script.rs`, delete the guard and its comment (`:751-762`) entirely:

```rust
        // **Spec §4.1, §8: no silent drop.** A child of a WorkingDirectory
        // starts on its block's snapshot, and only the Docker runner copies
        // one in and out (Kubernetes is deferred). …
        if task.working_dir.is_some() && spec.kind != RunnerKind::Docker {
            return Ok(Outcome::failed_with(format!(…)));
        }
```

and put in its place (so the no-silent-drop invariant stays recorded where it was enforced):

```rust
        // **Spec §4.1, §8: no silent drop.** A child of a WorkingDirectory
        // starts on its block's snapshot. BOTH runners copy it in and out
        // (Docker: `docker cp`; Kubernetes: `tar` through `files-in` /
        // `files-out`, #17b), keyed on `task.working_dir`, so no runner is
        // refused here and none can run a child on an empty directory.
```

If `RunnerKind` becomes unused in a way clippy flags in this file (it is still used by `ScriptRuntime::runner_kind` at `:199`), leave the import. Also update the module doc if it mentions the Docker-only limit (`grep -n "Docker runner only\|Kubernetes is deferred" src/worker/handlers/script.rs src/worker/working_dir.rs` — Task 0's sweep).

- [ ] **Step 4: Run — passes.** The two commands from Step 2 → PASS. Also `cargo test -p egret-workflow --lib worker::handlers::` (no other handler test asserted the old text — Task 0 confirmed).

- [ ] **Step 5: Scoped + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish --test working_dir_claims
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/script.rs crates/egret-workflow/tests/working_dir_claims.rs
git commit -m "feat(workflow): run WorkingDirectory children on the Kubernetes runner (lift the Docker-only refusal)"
```

---

## Task 3: Split the Kubernetes runner-property refusal

**Files:**
- Modify: `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/tests/scripts_gate.rs`, `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`
- Test: `scripts/mod.rs` `#[cfg(test)]`; `tests/scripts_gate.rs`

**Interfaces:**
- Produces: `pub const KUBERNETES_REFUSED: &[&str]`; a §3.1 message for each, code `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` (unchanged for these keys, so `scripts_gate`'s existing `namespace`/`serviceAccountName` cases keep their code); every other non-implemented Kubernetes key → `CODE_RUNNER_PROPERTY_UNKNOWN` (the code Docker already uses for its unknown keys) with a reworded message.

- [ ] **Step 1: Failing tests.** In `scripts/mod.rs` tests (reuse the `parse(ty, &json!({...}))` helper and `refusal` conventions the neighbouring tests use). First **update the existing assertion** at `:1240-1247` (the old blanket `namespace` message) to the new message below, then add:

```rust
#[test]
fn every_kubernetes_refused_key_names_operator_config_and_section_3_1() {
    for key in KUBERNETES_REFUSED {
        let errs = parse(
            SHELL_COMMANDS,
            &json!({"commands": ["x"], "taskRunner": {"type": KUBERNETES_RUNNER, *key: "v"}}),
        )
        .expect_err(key);
        assert_eq!(errs.len(), 1, "{key}: {errs:?}");
        assert_eq!(errs[0].code, CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED, "{key}");
        assert_eq!(errs[0].path, format!("taskRunner.{key}"));
        assert_eq!(
            errs[0].message,
            format!(
                "task runner property '{key}' on {SHELL_COMMANDS} is set by the egret operator \
                 (`workflow.kubernetes.*`), not by the task (roadmap §3.1)"
            ),
            "{key}"
        );
    }
}

#[test]
fn an_unknown_kubernetes_key_keeps_the_generic_message_and_the_unknown_code() {
    let errs = parse(
        SHELL_COMMANDS,
        &json!({"commands": ["x"], "taskRunner": {"type": KUBERNETES_RUNNER, "notAThing": 1}}),
    )
    .expect_err("unknown");
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code, CODE_RUNNER_PROPERTY_UNKNOWN);
    assert_eq!(
        errs[0].message,
        format!(
            "task runner property 'notAThing' on {SHELL_COMMANDS} is not a property egret's \
             Kubernetes runner knows; it accepts only pullPolicy, resources and delete"
        )
    );
    assert!(!errs[0].message.contains("§3.1"), "{}", errs[0].message);
}

#[test]
fn the_kubernetes_refused_list_is_sorted_unique_and_disjoint_from_implemented() {
    let mut sorted = KUBERNETES_REFUSED.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted, KUBERNETES_REFUSED, "sorted and duplicate-free");
    assert_eq!(KUBERNETES_REFUSED.len(), 11);
    for key in KUBERNETES_REFUSED {
        assert!(!KUBERNETES_IMPLEMENTED.contains(key), "{key} is both");
    }
}

#[test]
fn the_docker_refusal_message_is_unchanged() {
    // The Docker arm is #17a's: this package must not touch its wording.
    let errs = parse(
        SHELL_COMMANDS,
        &json!({"commands": ["x"], "taskRunner": {"type": DOCKER_RUNNER, "volumes": []}}),
    )
    .expect_err("refused");
    assert!(errs[0].message.contains("(roadmap package #17)"), "{}", errs[0].message);
}
```

The updated old assertion (`:1240-1247`) becomes:

```rust
let errs = run(json!({"type": KUBERNETES_RUNNER, "namespace": "x"}));
assert_eq!(
    errs[0].message,
    format!(
        "task runner property 'namespace' on {KUBERNETES_RUNNER} is set by the egret operator \
         (`workflow.kubernetes.*`), not by the task (roadmap §3.1)"
    )
);
```

(Keep the `{KUBERNETES_RUNNER}`/`{SHELL_COMMANDS}` in the message exactly as the existing format string does: the existing test names the runner FQCN where `{ty}` is — copy whichever symbol the current `refusal(…)` builds from `ty`. Task 0 pins it.)

In `tests/scripts_gate.rs` `the_kubernetes_runner_is_a_closed_set` (`:439-500`): the existing `(namespace, serviceAccountName, resources.requests, resources.limit.nvidia.com/gpu)` loop stays green (codes unchanged). **Add**, after the loop:

```rust
    // An unknown key is not the operator's: its own code and message.
    let mut r = serde_json::Map::new();
    r.insert("type".into(), json!(scripts::KUBERNETES_RUNNER));
    r.insert("notAThing".into(), json!(1));
    let errs = refusals(scripts::PYTHON_SCRIPT, &runner(k, Value::Object(r)));
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(errs[0].code, scripts::CODE_RUNNER_PROPERTY_UNKNOWN);
    assert_eq!(errs[0].path, "taskRunner.notAThing");
    // Every operator-config key is refused by name with the §3.1 message.
    for key in scripts::KUBERNETES_REFUSED {
        let mut r = serde_json::Map::new();
        r.insert("type".into(), json!(scripts::KUBERNETES_RUNNER));
        r.insert((*key).into(), json!("v"));
        let errs = refusals(scripts::PYTHON_SCRIPT, &runner(k, Value::Object(r)));
        assert_eq!(errs.len(), 1, "{key}: {errs:?}");
        assert_eq!(errs[0].code, scripts::CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED, "{key}");
        assert!(errs[0].message.contains("roadmap §3.1"), "{key}: {}", errs[0].message);
    }
```

Also fix any `tests/publish.rs` / other hit Task 0 recorded for the old message.

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → compile error (`KUBERNETES_REFUSED`), then the updated assertions FAIL against the old blanket message.

- [ ] **Step 3: Implement.** `scripts/mod.rs`, beside `KUBERNETES_IMPLEMENTED` (`:260`):

```rust
/// Kubernetes runner: the well-known identity, placement and security
/// PodSpec keys an author coming from Kestra EE might reach for. egret sets
/// every one from operator config (`workflow.kubernetes.*`, `PodConfig`),
/// never from the task, so each is refused BY NAME with a §3.1 message
/// instead of the generic "unknown" one. This is egret's deliberate security
/// posture made legible, NOT an oracle-backed parity claim (the Kubernetes
/// runner is Enterprise-only and has no OSS oracle, #17b spec §2.1): it
/// makes none of these author-settable. Sorted.
pub const KUBERNETES_REFUSED: &[&str] = &[
    "affinity",
    "hostNetwork",
    "hostPath",
    "namespace",
    "nodeSelector",
    "priorityClassName",
    "privileged",
    "securityContext",
    "serviceAccountName",
    "tolerations",
    "volumes",
];
```

and in `parse`'s `if !known { let (code, why) = match kind { … } }` (`:760-775`) replace the `RunnerKind::Kubernetes` arm with two arms (keep the Docker arms byte-identical):

```rust
                RunnerKind::Kubernetes if KUBERNETES_REFUSED.contains(&key) => (
                    CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED,
                    "is set by the egret operator (`workflow.kubernetes.*`), not by the task \
                     (roadmap §3.1)",
                ),
                RunnerKind::Kubernetes => (
                    CODE_RUNNER_PROPERTY_UNKNOWN,
                    "is not a property egret's Kubernetes runner knows; it accepts only \
                     pullPolicy, resources and delete",
                ),
```

The nested `resources.*` refusals (`parse_resources`, `:860-920`, "(roadmap package #17); resources accepts exactly …") are out of this package's scope and are NOT touched (their `scripts_gate` cases and `:1250-1265` unit assertions stay as they are).

Roadmap (`docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`):
- §3.1 "Runners" bullet (`:197-198`): replace `` `WorkingDirectory` gets Kubernetes in #17 instead.`` with ``…; `WorkingDirectory` runs on both (#17b). The Kubernetes runner's identity, placement and security PodSpec keys (`namespace`, `serviceAccountName`, `nodeSelector`, `tolerations`, `affinity`, `hostNetwork`, `hostPath`, `securityContext`, `privileged`, `priorityClassName`, `volumes`) are **operator config, not author-settable**: they are refused by name at parse (`scripts::KUBERNETES_REFUSED`), because an author-set ServiceAccount, host mount, privileged container or placement would break a multi-tenant cluster's isolation. The Kubernetes runner is Enterprise-only in Kestra, so this is egret's posture, not a measured divergence.``
- `:438` row: change the `flow.WorkingDirectory` status from "partial: **Docker runner only, refused on Kubernetes**, and the chart refuses Docker in production" to "implemented on Docker and Kubernetes (#17b); the chart refuses Docker in production".
- Note 9 (`:189`): append ` *Closed 2026-12-01 (#17b): the Kubernetes runner copies the snapshot in and out; the rule holds there (`tests/working_dir_claims.rs`, `a_kubernetes_child_runs_and_a_failed_finish_claim_still_skips_errors_and_finally`).*`

- [ ] **Step 4: Run — passes.** `cargo test -p egret-workflow --lib scripts::` → PASS (do NOT run `spec::schema` — census is Task 4). `cargo test -p egret-workflow --test scripts_gate` → PASS.

- [ ] **Step 5: Scoped + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish --test working_dir_claims
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/tests/scripts_gate.rs docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md
git commit -m "feat(workflow): refuse Kubernetes identity/placement/security taskRunner keys by name (operator config, §3.1)"
```

(Add any other test file Task 0's sweep found, by explicit path.)

---

## Task 4: Census reconcile + full gates

**Files:** `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md` — **expected unchanged**.

- [ ] **Step 1: Confirm no census move.** Run the census goldens against the untouched JSON:

```bash
cargo test -p egret-workflow --lib spec::schema
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow measure
```

Expected: PASS with **no** diff to `property-treatment.json` / `README.md` (`taskRunner` is one `"honoured"` cell per script row; WorkingDirectory is honoured already; the split changes messages, not cells). If a golden is red, STOP and report: it means a cell moved that this plan did not predict — do not bless it without reading why (the #16 census lesson), and re-measure before regenerating.

- [ ] **Step 2: Byte-identical check.** `git diff --stat -- crates/egret-workflow/src/spec/schema/` (controller) → empty.

- [ ] **Step 3: Full gate set.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish --test working_dir_claims
cargo test -p egret-workflow --lib
cargo test -p egret-workflow --test k8s_runner_live
```

The last command, with `EGRET_TEST_KIND` unset, must report the two new cases (and all others) as `ignored` — read the real `test result:` line (`… 0 failed; N ignored`), and **report them as IGNORED, not passed**. Also run `cargo check -p egret-workflow` (no `--tests`) so a test-gated import cannot hide a release-build break (the #17c / cfg(test) lesson).

- [ ] **Step 4: Owed, not done here.** Live Kubernetes verification (`EGRET_TEST_KIND=1`, two new cases) and the Docker live suite (`working_dir_docker_live.rs`, unaffected) are run by the controller where a cluster/daemon exist; the bilingual `egret-data/docs` update rides the combined #17 docs PR.

- [ ] **Step 5: Commit** — nothing to stage if Step 1/2 are clean (no empty commit). If the controller adds a verification note, it goes in the PR description, not a commit.

---

## Self-Review

**Spec coverage:** §3.1 copy-in (before `ready`, via `files-in`, through `admit`) → Task 1 (`restore_snapshot`, `upload_once`); copy-out (before `ended`/outputs, `tar -c` from `files-out`, `admit`, `put_stream`) → Task 1 (`carry_out_snapshot`, `drive`); lift the refusal at `script.rs:756` → Task 2; V3 rule revisit + K8s test → Task 2 (DB test with a stub runner) + roadmap note 9 (Task 3); §3.2 `KUBERNETES_REFUSED` (all 11 keys) + §3.1 message + reworded generic message + roadmap §3.1 + tests per class + the grep-all-tests sweep → Tasks 0/3; §3.3 census confirm → Tasks 0/4; §5 limits (no live K8s; docs owed) → Global Constraints + Task 4 Step 4. §6 outline T0–T4 maps 1:1.

**Spec gaps / ambiguities resolved here:**
1. **`files-in` does not exist for a no-input child.** The spec assumes the existing `files-in` path can host the restore; `pod_spec::build` creates it only when `cmds.has_inputs()`. Added `needs_files_in(task, cmds)` and its two call sites (`pod_spec.rs:322/399`, `drive` `:385`).
2. **Snapshot cap.** Spec §3.1/decision 4 says the cap is the emptyDir `sizeLimit` (= ephemeral-storage limit). The measured code passes `WorkingDirCarry.cap` (`max_task_bytes`) to `admit` on Docker; K8s does the same, and `sizeLimit` stays a separate node-disk bound (eviction). Recorded in Task 0.
3. **"unknown to both Kestra EE and egret"** (spec §3.2) would be a claim wider than measured: the EE runner is not in the OSS tree, so "Kestra EE doesn't accept it" is unverifiable. The generic message names only egret's accepted set ("not a property egret's Kubernetes runner knows; it accepts only …").
4. **Error codes.** Refused keys keep `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` (existing `scripts_gate` cases pin it); other keys move to `CODE_RUNNER_PROPERTY_UNKNOWN`, matching Docker's unknown arm (no existing test asserts the old code for an unknown K8s key — Task 0 confirms).
5. **"Pure relative-path helper … like `find_output_to_relative`".** No path relativising is needed: `snapshot::admit` normalises names. The pure, unit-tested helpers are `needs_files_in`, `snapshot_tar_create` (argv) and the reused `extract_command`.
6. **V3 test without a cluster.** The claims are runner-agnostic, so the V3 test uses a `CopyForward` stub `TaskRunner` named as the Kubernetes runner; the K8s tar wiring itself is judged by the gated live cases, not by it.
7. **Nested `resources.*` messages** ("roadmap package #17") are left as is; they are not the blanket-branch defect and not in the spec's list.
8. **`working_dir_claims` is not in the standing scoped bar**; Tasks 2–4 add it explicitly.

**Placeholder scan:** no TBD/TODO. Two spots defer a name to Task 0 on purpose, each with the fallback stated: whether `FixedFeatureState` is test-reachable (fallback: `PgFeatureState`, shown in `working_dir_docker_live.rs:73`) and the exact `{ty}` symbol in the refusal format string. The `restore_snapshot` write-future carries an explicit implementer note to write the plumbing plainly rather than copy the illustrative chain.

**Type consistency:** `WorkingDirCarry { start_from, carry_to, cap, outputs }` (`worker/mod.rs:239`); `snapshot::admit(&mut dyn AsyncRead+Send+Unpin, &mut dyn AsyncWrite+Send+Unpin, u64) -> Result<u64, SnapshotError>`; `ExecOut { stdout: Vec<u8>, stderr: String, success: bool, reason: Option<String> }` (`runner.rs:1359`); `OutExec`/`OutExit` (`success()`, `exited_non_zero()`, `lost()`); `until_idle`, `Progress`, `ProgressWriter`, `UPLOAD_IDLE`, `EXEC_TIMEOUT`, `EXITED`, `extract_command`, `extract_verdict`, `tar_create`, `tar_died`, `stalled`, `deleted`, `internal`, `is_forbidden` all exist in `runner.rs` as measured; `KUBERNETES_REFUSED` defined (Task 3) and used only in Task 3. Tasks 1→2 order is forced (Task 2's lift is only safe once Task 1's runner exists); Task 3 is independent of 1–2 and could run in parallel, but is sequenced after to keep one scoped bar per commit.
