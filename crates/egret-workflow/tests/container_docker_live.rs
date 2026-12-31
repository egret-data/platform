//! **`egret.container` and `egret.script.python` against a real Docker daemon —
//! the only instrument either handler has that judges the outside world.**
//!
//! # Why this file is not optional
//!
//! `tests/executor.rs` compares execution traces against Kestra's own corpus.
//! That corpus holds **351** flows and **zero** of them declare a script,
//! container, shell or command task type — measured, not assumed:
//!
//! ```bash
//! cd crates/egret-workflow/oracle-exec
//! find corpus -name '*.yaml' -o -name '*.yml' | wc -l          # 351
//! grep -rhoE 'type:\s*\S+' corpus | sed 's/.*type:[[:space:]]*//' | sort -u \
//!   | grep -icE 'script|container|shell|command|docker|bash|python|node'   # 0
//! ```
//!
//! So the execution ratchet cannot move for these handlers in either direction.
//! The unit tests in `worker::commands`, `worker::handlers::container` and
//! `worker::handlers::python` judge everything that can be decided without a
//! daemon — fix round 1 moved two pure seams (`ingest_line`,
//! `ingest_output_file`) out of `DockerRunner::run_created` precisely so that
//! set is as large as it can be. What is left here is what genuinely needs a
//! daemon: *was a process actually started*, and *does the daemon agree about
//! which container this worker owns*.
//!
//! # It FAILS without Docker, and the skip has to be typed
//!
//! `sql_starrocks_live.rs`'s own history is the argument: it self-skipped, and
//! the two runs were indistinguishable except by the clock — `7 passed; 0
//! failed; 0 ignored` in `0.00s` against the same line in `0.88s`.
//!
//! # This file runs WITHOUT libtest, and that is the second half of the same rule
//!
//! libtest has no stable way for a test to report itself **ignored** at run
//! time, so every self-skipping suite in this workspace reports its skipped
//! tests as **passed**. A test that did not run must not be counted as passed:
//! that alone would have made the `sql_starrocks_live` defect unmisreadable the
//! day it shipped. So this target is `harness = false` (see `Cargo.toml`) and
//! [`main`] prints libtest's own line format with the counts telling the truth:
//!
//! | invocation | what it prints |
//! |---|---|
//! | daemon + images | `N passed; 0 failed; 0 ignored` |
//! | no daemon, no opt-out | `1 passed; N-1 failed; 0 ignored` and exit 101 |
//! | no daemon, `EGRET_ALLOW_DOCKER_SKIP=1` | `1 passed; 0 failed; N-1 ignored` |
//! | daemon, image missing, opt-out typed | the same, naming the `docker pull` |
//!
//! What the hand-rolled runner does **not** implement, stated rather than
//! discovered: parallelism (it is sequential, and the whole suite is ~5s),
//! `--exact`, `--list`, `--format json`, and `#[should_panic]`. A bare
//! positional argument filters by substring, which is what `cargo test -p
//! egret-workflow --test container_docker_live <name>` needs.
//!
//! # The namespace-file case needs the test database
//!
//! `namespace_files_are_staged_into_the_container_as_the_artifact_does` (W9b
//! Task 5) lists namespace files from Postgres, so it needs `DATABASE_URL`
//! (the dedicated test database) and fails naming it when it is unset; it is
//! not skipped, as the daemon is not.
//!
//! # Two axes, and the image axis is one of them
//!
//! Fix round 1's Important 3: the opt-out used to cover the daemon and not the
//! images, so a machine with Docker running and nothing pulled hard-failed 12
//! tests through `just check`. Both are now the same verdict function, driven
//! in both directions by a test that needs neither.
//!
//! # Every assertion here is written so it could not pass against a fake
//!
//! The numbers are computed **inside the container** by a program this file
//! sends it — `4950` is `sum(range(100))` and appears nowhere else in this
//! crate — and the container-identity property is asserted by asking the daemon
//! what is running, not by asking egret what it did.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

mod common;

use egret_workflow::logs::{LogLevel, LogLimits, LogLine, RunIdentity, RunLog};
use egret_workflow::scripts::{RunnerKind, RunnerSpec};
use egret_workflow::storage::FileStore;
use egret_workflow::worker::commands::{
    container_name, DockerRunner, NoObserver, OrphanSweep, TaskCommands, TaskRunner,
};
use egret_workflow::worker::handlers::script::{FixedFeatureState, Script, ScriptRuntime};
use egret_workflow::worker::handlers::{container, python, LogSink};
use egret_workflow::worker::{Outcome, TaskHandler, TaskInput};
use uuid::Uuid;

/// The one script handler (W5a Task 5) for `type_id`, over a real
/// [`DockerRunner`], with the gate open: the feature on and every image
/// allowed. The gate itself is judged in `tests/scripts_gate.rs`; this file
/// judges the daemon.
fn handler(type_id: &str) -> Script {
    handler_over(type_id, suite_files())
}

/// [`handler`] over internal storage `files` (W9a Task 6: output files are
/// streamed there and come back as URIs).
fn handler_over(type_id: &str, files: Arc<FileStore>) -> Script {
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    Script::new(
        egret_workflow::scripts::kind_of(type_id).expect("a script type"),
        Arc::new(ScriptRuntime {
            python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),
            runner_kind: RunnerKind::Docker,
            runner: Arc::new(DockerRunner::new().with_files(files.clone())),
            plugin_configurations: PluginConfigurations(vec![PluginConfiguration {
                r#type: RunnerKind::Docker.fqcn().to_string(),
                values: PluginConfigurationValues {
                    allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                    allowed_types: None,
                },
            }]),
            features: Arc::new(FixedFeatureState(true)),
            files: Some(files),
            pool: None,
        }),
    )
}

/// This process's internal storage: a `MemStore` (the transfer is what is
/// judged here; RustFS is driven by
/// `output_files_are_uris_streamed_out_and_read_back_byte_identical` when
/// `EGRET_TEST_S3_ENDPOINT` is set).
fn suite_files() -> Arc<FileStore> {
    static FILES: std::sync::OnceLock<Arc<FileStore>> = std::sync::OnceLock::new();
    FILES
        .get_or_init(|| {
            Arc::new(FileStore {
                store: Arc::new(egret_storage::MemStore::new()),
                bucket: "egret-test".into(),
                prefix: "workflow/".into(),
                caps: egret_workflow::storage::Caps::default(),
                retention_days: 30,
            })
        })
        .clone()
}

/// The namespace and flow every task here runs in.
const NS: &str = "w9a.t6.docker";
const FLOW: &str = "live";

/// `task`'s own prefix, as the claim builds it.
fn prefix_of(task: &TaskInput) -> String {
    egret_workflow::storage::uri::task_prefix(
        NS,
        FLOW,
        task.execution_id,
        &task.task_id,
        task.run_id,
    )
    .unwrap()
}

/// The bytes `out`'s `outputFiles[rel]` URI holds in `files`.
async fn read_back(files: &FileStore, out: &Outcome, rel: &str) -> Vec<u8> {
    let uri = outputs(out)["outputFiles"][rel]
        .as_str()
        .unwrap_or_else(|| panic!("{rel} is a URI in {out:?}"))
        .to_string();
    files
        .store
        .get(&files.object_uri(suite_workspace(), &uri).unwrap())
        .await
        .unwrap_or_else(|e| panic!("{uri} is in the store: {e}"))
}

/// `egret.container`, W4's spelling, now an alias of `shell.Commands`.
fn shell() -> Script {
    handler(container::TYPE_ID)
}

/// `egret.script.python`, now an alias of `python.Script`.
fn py() -> Script {
    handler(python::TYPE_ID)
}

/// The image the container tests run in. Small, has `/bin/sh`, and is not
/// Python — so an `egret.script.python` assertion cannot pass by accident here.
const SHELL_IMAGE: &str = "alpine:3.20";

/// `python::DEFAULT_IMAGE`, named again so the pre-flight check can tell the
/// reader which pull is missing.
const PYTHON_IMAGE: &str = python::DEFAULT_IMAGE;

/// `sum(range(100))`. It exists only if a real CPython computed it: this file
/// never writes it, and neither does any fixture in this crate.
const SUM_TO_100: &str = "4950";

/// The opt-out, and it has to be **typed into the invocation**.
pub const ALLOW_DOCKER_SKIP: &str = "EGRET_ALLOW_DOCKER_SKIP";

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// What a run should do, as a pure function of the three facts that decide it.
///
/// Pure for `egret_test_db::skip_verdict`'s reason: `std::env::set_var` is
/// `unsafe` and racy beside other threads' reads, so a test that flipped the
/// real variable would be a worse test than no test. This one is driven
/// directly, in every direction, by
/// [`the_docker_gate_fails_rather_than_skipping_and_the_opt_out_must_be_typed`].
///
/// `Ok(true)` run, `Ok(false)` skip quietly because the operator asked,
/// `Err(msg)` fail with `msg`.
fn docker_verdict(
    has_daemon: bool,
    missing_images: &[&str],
    allow_skip: bool,
) -> Result<bool, String> {
    if has_daemon && missing_images.is_empty() {
        return Ok(true);
    }
    if allow_skip {
        return Ok(false);
    }
    let what = if !has_daemon {
        "No Docker daemon answered, so there is nothing to run `egret.container` \
         or `egret.script.python` in."
            .to_string()
    } else {
        format!(
            "The Docker daemon answered, but {} {} not on this machine. Pulling \
             inside a test would make its duration a measurement of the network, \
             so this suite refuses instead.",
            missing_images.join(" and "),
            if missing_images.len() == 1 {
                "is"
            } else {
                "are"
            }
        )
    };
    Err(format!(
        "{what}\n\
         \n\
         This suite does NOT skip on its own. `tests/sql_starrocks_live.rs` used \
         to, and the whole-branch review measured what that looked like from \
         outside: `7 passed; 0 failed; 0 ignored` in 0.00s against the identical \
         line in 0.88s. These two handlers reach ZERO of the 345 corpus flows — \
         measured — so the differential oracle can never judge them and an empty \
         green here would be most of their evidence about the daemon.\n\
         \n\
         Pick one:\n\
         \n\
         \x20 1. Start a daemon and pull the two images this suite uses:\n\
         \x20      # macOS: Docker Desktop, or `brew install colima && colima start`\n\
         \x20      # Linux: `sudo systemctl start docker`, and be in the `docker` group\n\
         \x20      docker pull {SHELL_IMAGE}\n\
         \x20      docker pull {PYTHON_IMAGE}\n\
         \x20      just test-workflow-docker      # does both, and refuses the opt-out\n\
         \n\
         \x20 2. Deliberately skip it, visibly, in the invocation:\n\
         \x20      {ALLOW_DOCKER_SKIP}=1 cargo test -p egret-workflow --test container_docker_live\n\
         \n\
         A skipped run reports `0 failed; N ignored`, never `N passed`: a test \
         that did not run is not a test that passed."
    ))
}

/// Does a daemon answer?
///
/// `docker version` and not `docker --version`: the second prints the CLI's own
/// version without talking to anything, so it is green on a machine with a
/// client and no daemon — which is precisely the machine this gate is for.
/// `--format {{.Server.Version}}` fails unless the **server** answered.
fn daemon_answers() -> bool {
    std::process::Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn image_present(image: &str) -> bool {
    std::process::Command::new("docker")
        .args(["image", "inspect", image])
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// **The gate is a real gate, in every direction.**
///
/// The one case that needs neither a daemon nor an image, so it runs on every
/// machine: it drives the pure verdict rather than the environment.
fn the_docker_gate_fails_rather_than_skipping_and_the_opt_out_must_be_typed() {
    assert_eq!(
        docker_verdict(true, &[], false),
        Ok(true),
        "a daemon and the images is enough"
    );
    assert_eq!(
        docker_verdict(true, &[], true),
        Ok(true),
        "the opt-out does not turn a working daemon off"
    );
    assert_eq!(
        docker_verdict(false, &[], true),
        Ok(false),
        "a typed opt-out skips quietly, which is the operator's own choice"
    );
    assert_eq!(
        docker_verdict(true, &[SHELL_IMAGE], true),
        Ok(false),
        "the IMAGE axis is under the same opt-out as the daemon axis -- fix \
         round 1's Important 3 was that it was not, so a machine with Docker \
         running and nothing pulled hard-failed through `just check`"
    );

    let msg = docker_verdict(false, &[], false)
        .expect_err("no daemon and no typed opt-out must FAIL, not skip");
    assert!(
        msg.contains(ALLOW_DOCKER_SKIP),
        "the failure has to say what to type: {msg}"
    );
    assert!(
        msg.contains("docker pull alpine:3.20") && msg.contains("colima"),
        "more machines lack a daemon than lack a database, so the message says \
         what to install and what to pull: {msg}"
    );

    let msg = docker_verdict(true, &[PYTHON_IMAGE], false)
        .expect_err("a missing image with no typed opt-out must FAIL too");
    assert!(
        msg.contains(PYTHON_IMAGE),
        "the failure has to name the image that is missing: {msg}"
    );
    assert!(
        msg.contains("measurement of the network"),
        "and why it will not just pull it: {msg}"
    );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A recording [`LogSink`]. `handlers::testing::Recorder` is `pub(crate)`, so
/// an integration test cannot reach it.
#[derive(Debug, Default)]
struct Recorder {
    lines: Mutex<Vec<LogLine>>,
}

impl Recorder {
    fn lines(&self) -> Vec<(LogLevel, String)> {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .map(|l| (l.level, l.message.clone()))
            .collect()
    }
    fn texts(&self) -> Vec<String> {
        self.lines().into_iter().map(|(_, t)| t).collect()
    }
}

#[async_trait::async_trait]
impl LogSink for Recorder {
    async fn write(&self, line: LogLine) {
        self.lines.lock().unwrap().push(line);
    }
}

/// [`task`], with its `log` recording into the returned [`Recorder`].
fn recorded(type_id: &str, spec: serde_json::Value) -> (TaskInput, Arc<Recorder>) {
    let rec = Arc::new(Recorder::default());
    let mut t = task(type_id, spec);
    t.log = RunLog::new(
        RunIdentity {
            workspace_id: t.workspace_id,
            execution_id: t.execution_id,
            task_run_id: t.run_id,
            task_id: t.task_id.clone(),
            attempt: RunIdentity::stored_attempt(t.attempt),
        },
        rec.clone(),
        LogLimits::default(),
    );
    (t, rec)
}

/// This process's workspace id, on every task it runs: the label the suite's
/// cleanup removes by. Since final review I3 a handler's `run` leaves its
/// container for the post-commit `release`, which a test calling `run`
/// directly does not reach.
fn suite_workspace() -> Uuid {
    static WS: std::sync::OnceLock<Uuid> = std::sync::OnceLock::new();
    *WS.get_or_init(Uuid::new_v4)
}

/// Remove every container this process created (its workspace label), and
/// nothing else on the daemon.
fn remove_this_suites_containers() {
    let out = std::process::Command::new("docker")
        .args([
            "ps",
            "-aq",
            "--filter",
            &format!("label=egret.io/workspace-id={}", suite_workspace()),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker ps");
    for id in String::from_utf8_lossy(&out.stdout).split_whitespace() {
        force_remove(id);
    }
}

/// A [`TaskInput`] with a **fresh** run id, so two tests can never address
/// the same container.
fn task(type_id: &str, spec: serde_json::Value) -> TaskInput {
    task_over(type_id, spec, suite_files())
}

/// [`task`], its render scope over `files` and carrying the run's own task
/// prefix -- as `claim::input_for` builds it (W9a Task 4).
fn task_over(type_id: &str, spec: serde_json::Value, files: Arc<FileStore>) -> TaskInput {
    let mut t = TaskInput {
        workspace_id: suite_workspace(),
        execution_id: Uuid::new_v4(),
        run_id: Uuid::new_v4(),
        task_id: "t".to_string(),
        type_id: type_id.to_string(),
        value: None,
        attempt: 1,
        spec,
        render: egret_workflow::runners::RenderContext::new(),
        timeout: None,
        working_dir: None,
        principal: None,
        claimed_at: chrono::DateTime::UNIX_EPOCH,
        log: RunLog::discard(),
    };
    let snapshot = egret_workflow::storage::scope::Snapshot::from_parts(
        BTreeMap::new(),
        files,
        suite_workspace(),
        Some(prefix_of(&t)),
    );
    let mut cx = egret_workflow::runners::RenderContext::new().with_files(snapshot.into_scope());
    cx.insert("flow", serde_json::json!({"id": FLOW, "namespace": NS}));
    t.render = cx;
    t
}

/// Ask the daemon, not egret, whether a container is there.
fn container_exists(name: &str) -> bool {
    std::process::Command::new("docker")
        .args(["inspect", "--type", "container", name])
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn container_running(name: &str) -> bool {
    let out = std::process::Command::new("docker")
        .args(["inspect", "--format", "{{.State.Running}}", name])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker inspect");
    out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true"
}

fn container_id(name: &str) -> String {
    let out = std::process::Command::new("docker")
        .args(["inspect", "--format", "{{.Id}}", name])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker inspect");
    assert!(out.status.success(), "{name} must exist");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Every container, running or not, labelled with `run`'s task-run id.
fn containers_of(run: Uuid) -> Vec<String> {
    let out = std::process::Command::new("docker")
        .args([
            "ps",
            "--all",
            "--filter",
            &format!("label=egret.io/taskrun-id={run}"),
            "--format",
            "{{.Names}}",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn force_remove(name: &str) {
    let _ = std::process::Command::new("docker")
        .args(["rm", "--force", name])
        .stdin(std::process::Stdio::null())
        .output();
}

/// The `taskRunner:` a flow with none gets on this runner.
fn docker_spec() -> RunnerSpec {
    RunnerSpec::defaults(RunnerKind::Docker)
}

fn outputs(out: &Outcome) -> serde_json::Value {
    out.outputs.clone().expect("this task produces outputs")
}

fn failed(out: &Outcome) -> String {
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Failed,
        "expected a FAILED task, got {out:?}"
    );
    out.message
        .clone()
        .expect("a failed task carries a message")
}

// ---------------------------------------------------------------------------
// The assertions
// ---------------------------------------------------------------------------

/// **A container runs, and every line it printed reached the sink, on the
/// stream it was printed to.**
///
/// The level itself is `worker::commands`'s unit business now; what only a
/// daemon can say is that a **process** ran and that its two pipes were both
/// read.
async fn a_container_runs_and_both_of_its_streams_reach_the_sink() {
    let h = shell();
    let (t, rec) = recorded(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["echo out-one", "echo out-two", "echo err-one 1>&2"],
        }),
    );

    let out = h
        .run(&t)
        .await
        .expect("a real daemon is not a worker failure");
    assert_eq!(out.state, egret_workflow::executor::RunState::Success);

    let o = outputs(&out);
    assert_eq!(o["exitCode"], serde_json::json!(0));
    assert_eq!(o["stdOutLineCount"], serde_json::json!(2));
    assert_eq!(o["stdErrLineCount"], serde_json::json!(1));

    let texts = rec.texts();
    assert!(
        texts.contains(&"out-one".to_string())
            && texts.contains(&"out-two".to_string())
            && texts.contains(&"err-one".to_string()),
        "every line the container printed must reach the sink: {texts:?}"
    );
    assert_eq!(
        rec.lines()
            .into_iter()
            .find(|(_, t)| t == "err-one")
            .map(|(l, _)| l),
        Some(LogLevel::Error),
        "and the stream it came from must survive the trip: stderr is ERROR (W11 Task 1)"
    );
    // Final review I3: `run` removes nothing; the worker's post-commit
    // `release` does, and only then.
    assert!(
        container_exists(&container_name(&t)),
        "the container outlives `run`, so a failed commit can re-attach to it"
    );
    h.release(&t).await.expect("released");
    assert!(
        !container_exists(&container_name(&t)),
        "release removes the container -- `$default$delete` is true"
    );
}

/// **The `::{…}::` marker becomes task outputs**, and an ordinary line does
/// not.
async fn an_output_marker_printed_by_the_container_becomes_task_outputs() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            // The value is computed by the shell, so it exists only if the
            // container ran: 6 * 7.
            "commands": [
                "echo not-a-marker",
                "echo \"::{\\\"outputs\\\":{\\\"answer\\\":$((6*7))}}::\"",
            ],
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(out.state, egret_workflow::executor::RunState::Success);
    assert_eq!(
        outputs(&out)["vars"],
        serde_json::json!({"answer": 42}),
        "the ordinary line beside it must contribute nothing"
    );
}

/// **An output file comes back with its contents; a declared file the command
/// did not produce is IGNORED; a non-recursive glob keys what it matches** --
/// Kestra's `outputFiles`, case for case (`w5a-scripts.json`
/// `egret_expected.output_files`, W5a Task 5 fix round 1, the user's decision).
async fn output_files_follow_kestra_literal_missing_and_glob() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": [
                "seq 1 5 | tr '\\n' ',' > counted.csv",
                "mkdir -p sub && echo deep > sub/inner.txt",
            ],
            "outputFiles": ["counted.csv", "sub/inner.txt"],
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );
    let files = &outputs(&out)["outputFiles"];
    let counted = files["counted.csv"]
        .as_str()
        .expect("a URI, never the contents");
    assert!(
        counted.starts_with(&prefix_of(&t)) && counted.ends_with("-counted.csv"),
        "Kestra's name under the run's own prefix: {counted}"
    );
    assert_eq!(
        read_back(&suite_files(), &out, "counted.csv").await,
        b"1,2,3,4,5,",
        "the contents, computed by `seq` inside the container, are in the store"
    );
    assert_eq!(
        read_back(&suite_files(), &out, "sub/inner.txt").await,
        b"deep\n"
    );

    // The fixture's glob case: `*.csv` over a.csv, b.csv, sub/c.csv, x.txt
    // keys a.csv and b.csv; plus its missing case, ignored.
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": [
                "echo a > a.csv", "echo b > b.csv", "echo x > x.txt",
                "mkdir -p sub dir.csv && echo c > sub/c.csv",
                "echo '::{\"outputs\":{\"printed\":1}}::'",
            ],
            "outputFiles": ["*.csv", "never.txt"],
        }),
    );
    let out = h
        .run(&t)
        .await
        .expect("a missing output is never a worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "a declared file the command did not write is ignored: {out:?}"
    );
    let o = outputs(&out);
    let keys: Vec<&String> = o["outputFiles"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["a.csv", "b.csv"], "non-recursive, files only");
    assert_eq!(read_back(&suite_files(), &out, "a.csv").await, b"a\n");
    assert_eq!(read_back(&suite_files(), &out, "b.csv").await, b"b\n");
    assert_eq!(o["vars"], serde_json::json!({"printed": 1}));
}

/// **`**` collects recursively** (#17c): `out/**/*.csv` reaches files at any
/// depth below `out/`, keyed by their nested relative path.
async fn a_recursive_glob_collects_nested_output_files() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": [
                "mkdir -p out/deep",
                "echo a > out/a.csv",
                "echo b > out/deep/b.csv",
                "echo n > out/note.txt",
            ],
            // Java `glob:` semantics: `out/**/*.csv` needs a `/` after the `**`,
            // so it does NOT match `out/a.csv`; `out/*.csv` adds that one.
            "outputFiles": ["out/**/*.csv", "out/*.csv"],
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );
    let files = outputs(&out)["outputFiles"].as_object().unwrap().clone();
    let keys: Vec<&String> = files.keys().collect();
    assert_eq!(keys, ["out/a.csv", "out/deep/b.csv"], "nested keys");
    for uri in files.values() {
        assert!(uri.as_str().unwrap().starts_with("kestra://"), "{uri}");
    }
    assert_eq!(read_back(&suite_files(), &out, "out/a.csv").await, b"a\n");
    assert_eq!(
        read_back(&suite_files(), &out, "out/deep/b.csv").await,
        b"b\n"
    );
}

/// **A DIRECTORY named as an output file fails the task, not the worker.**
///
/// Fix round 1's Critical 1, driven where it was measured: `fs::read` on a
/// directory used to give an `Error::Internal`, which the handler correctly
/// reads as egret's own outage — so one typo'd flow aborted the tick every time
/// it was claimed, for ever, blaming egret. `expect` on the `Result` is the
/// assertion: an `Err` here IS the bug.
async fn a_directory_named_as_an_output_file_does_not_wedge_the_worker() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["mkdir -p results && echo x > results/inner"],
            "outputFiles": ["results"],
        }),
    );
    let out = h
        .run(&t)
        .await
        .expect("a typo'd `outputFiles` must not wedge the run -- see Critical 1");
    let msg = failed(&out);
    assert!(msg.contains("DIRECTORY"), "{msg}");
    assert!(msg.contains("results"), "{msg}");
}

/// **A non-zero exit fails the task on a real daemon**, and `set -e` is what
/// makes the first failing line the one that decides it.
async fn a_non_zero_exit_fails_the_task_and_set_e_stops_at_the_first_failure() {
    let (t, rec) = recorded(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["echo before", "exit 7", "echo after"],
        }),
    );
    let out = shell()
        .run(&t)
        .await
        .expect("a command that failed is the author's flow");
    assert_eq!(
        failed(&out),
        "egret.container: Command failed with exit code 7"
    );
    assert_eq!(outputs(&out)["exitCode"], serde_json::json!(7));
    let texts = rec.texts();
    assert!(texts.contains(&"before".to_string()), "{texts:?}");
    assert!(
        !texts.contains(&"after".to_string()),
        "`set -e` ends the script at the first failing line: {texts:?}"
    );
    shell().release(&t).await.expect("released");
    assert!(!container_exists(&container_name(&t)));
}

/// **`egret.script.python` runs the author's program in the artifact's own
/// default image**, streams it, and its outputs are computed by CPython.
async fn python_runs_the_authors_script_and_its_numbers_come_from_cpython() {
    let h = py();
    let (t, rec) = recorded(
        python::TYPE_ID,
        serde_json::json!({
            "script": "import json, sys\n\
                       total = sum(range(100))\n\
                       print('python', sys.version_info[0], flush=True)\n\
                       print('::' + json.dumps({'outputs': {'total': total}}) + '::')\n\
                       open('total.txt', 'w').write(str(total))\n",
            "outputFiles": ["total.txt"],
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );

    let o = outputs(&out);
    assert_eq!(
        o["vars"]["total"],
        serde_json::json!(4950),
        "the marker's payload was serialised by `json.dumps` inside the container"
    );
    assert_eq!(
        read_back(&suite_files(), &out, "total.txt").await,
        SUM_TO_100.as_bytes()
    );
    assert!(
        rec.texts().iter().any(|l| l.starts_with("python 3")),
        "the interpreter that answered is the image's own: {:?}",
        rec.texts()
    );
}

/// **A dropped future does NOT stop a container, and `cancel` is what does.**
///
/// The one property no unit test can see: a future dropped -- by a lost fence
/// (W5a Task 3) or anything else -- leaves the container to the daemon, which
/// is what lets the next holder re-attach to it; `cancel` (a kill, or the live
/// holder's own expired budget, through `cancel::guarded`) is what stops it.
async fn a_dropped_future_leaves_the_container_running_and_cancel_is_what_stops_it() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({"image": SHELL_IMAGE, "commands": ["sleep 120"]}),
    );
    let name = container_name(&t);

    let dropped = tokio::time::timeout(std::time::Duration::from_millis(2500), h.run(&t)).await;
    assert!(dropped.is_err(), "the handler must still have been running");

    assert!(
        container_running(&name),
        "dropping the future is exactly as forceful as dropping a future: the \
         container is the daemon's, and this is the over-acceptance that `cancel` \
         exists to close"
    );

    h.cancel(&t).await.expect("a container CAN be stopped");
    assert!(
        !container_exists(&name),
        "`cancel` is `docker rm --force`, which is `killContainerCmd` + delete — \
         Kestra's two shipped defaults ($default$killGracePeriod = ZERO, \
         $default$delete = true)"
    );

    h.cancel(&t)
        .await
        .expect("a container that is not there is nothing to stop, not a refusal");
}

/// A command whose PID 1 (`/bin/sh -c`, W4's argv) runs `on_term` when it is
/// sent SIGTERM, prints `ready` once the trap is set, then idles. The trap is
/// in PID 1 itself, not a child, so `docker stop`'s signal reaches it --
/// the shape of the plugin host's `exec java …` (W5b spec §7.1).
fn trapping(on_term: &str) -> TaskCommands {
    TaskCommands {
        container_image: SHELL_IMAGE.to_string(),
        commands: vec![
            format!("trap '{on_term}' TERM"),
            "echo ready".into(),
            "while :; do sleep 1; done".into(),
        ],
        ..TaskCommands::default()
    }
}

type Running =
    tokio::task::JoinHandle<egret_core::Result<egret_workflow::worker::commands::CommandsResult>>;

/// Start `cmds` on a real [`DockerRunner`] in the background and wait until
/// the container printed `ready`.
async fn start_running(
    runner: &Arc<DockerRunner>,
    cmds: TaskCommands,
) -> (TaskInput, Arc<Recorder>, Running) {
    let (t, rec) = recorded(container::TYPE_ID, serde_json::json!({}));
    let (r2, t2) = (runner.clone(), t.clone());
    let running =
        tokio::spawn(async move { r2.run(&t2, &cmds, &docker_spec(), &NoObserver).await });
    for _ in 0..300 {
        if rec.texts().iter().any(|l| l == "ready") {
            return (t, rec, running);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the container never printed `ready`: {:?}", rec.lines());
}

/// Wait for the `run` in flight to return, so every line it read is stored.
async fn finished(running: Running) {
    tokio::time::timeout(std::time::Duration::from_secs(30), running)
        .await
        .expect("the run in flight returns once its container stopped")
        .expect("join")
        .ok();
}

/// **W5b Task 5: a grace lets the container's SIGTERM handler run; grace 0
/// does not** -- `docker stop -t <grace>` then `rm --force`, against W5a's
/// `rm --force` alone. The line is printed by the trap inside the container,
/// so no fake could produce it.
async fn docker_cancel_with_grace_lets_a_sigterm_trap_run() {
    let r = Arc::new(DockerRunner::new());

    let (t, rec, running) = start_running(&r, trapping("echo got-term; exit 0")).await;
    let name = container_name(&t);
    r.cancel(&t, std::time::Duration::from_secs(10), &docker_spec())
        .await
        .expect("cancel with a grace");
    assert!(
        !container_exists(&name),
        "the container is removed after it stopped"
    );
    finished(running).await;
    assert!(
        rec.texts().iter().any(|l| l == "got-term"),
        "SIGTERM reached PID 1's trap within the grace: {:?}",
        rec.lines()
    );
    r.cancel(&t, std::time::Duration::from_secs(10), &docker_spec())
        .await
        .expect("stopping a container that is not there is Ok, as `rm` is");

    let (t, rec, running) = start_running(&r, trapping("echo got-term; exit 0")).await;
    r.cancel(&t, std::time::Duration::ZERO, &docker_spec())
        .await
        .expect("cancel with grace 0");
    assert!(!container_exists(&container_name(&t)));
    finished(running).await;
    assert!(
        !rec.texts().iter().any(|l| l == "got-term"),
        "grace 0 is W5a's `rm --force`: SIGKILL, no trap: {:?}",
        rec.lines()
    );
}

/// **W5b Task 5: `cancel` returns only once the container has stopped, and
/// no later than the grace plus the margin.** A trap that takes 3 s holds
/// `cancel` for those 3 s; a container that ignores SIGTERM is killed at the
/// grace and `cancel` returns then.
async fn docker_cancel_returns_only_after_the_container_stopped() {
    let r = Arc::new(DockerRunner::new());

    let (t, rec, running) = start_running(&r, trapping("sleep 3; echo slow-term; exit 0")).await;
    let started = std::time::Instant::now();
    r.cancel(&t, std::time::Duration::from_secs(20), &docker_spec())
        .await
        .expect("cancel");
    let took = started.elapsed();
    eprintln!("graceful cancel returned in {took:?}");
    assert!(
        took >= std::time::Duration::from_millis(2900),
        "cancel returned before the 3 s trap had finished: {took:?}"
    );
    assert!(
        took < std::time::Duration::from_secs(20),
        "the container stopped at ~3 s; cancel must not sit out the whole grace: {took:?}"
    );
    assert!(!container_exists(&container_name(&t)));
    finished(running).await;
    assert!(
        rec.texts().iter().any(|l| l == "slow-term"),
        "{:?}",
        rec.lines()
    );

    // SIGTERM ignored: the daemon kills it at the grace, and cancel is back
    // then -- within grace + CANCEL_WAIT_MARGIN.
    let (t, _rec, running) = start_running(&r, trapping("")).await;
    let started = std::time::Instant::now();
    r.cancel(&t, std::time::Duration::from_secs(2), &docker_spec())
        .await
        .expect("cancel");
    let took = started.elapsed();
    eprintln!("graceful cancel returned in {took:?}");
    assert!(
        took >= std::time::Duration::from_millis(1900)
            && took
                < std::time::Duration::from_secs(2)
                    + egret_workflow::worker::commands::CANCEL_WAIT_MARGIN,
        "{took:?}"
    );
    assert!(!container_exists(&container_name(&t)));
    finished(running).await;
}

/// **A new holder of the attempt RE-ATTACHES to the old holder's container
/// instead of starting a second one** (W5a Task 5, spec §5), and the old
/// holder's dropped future removed nothing.
///
/// Worker A's handler future is dropped mid-run -- what a lost fence does
/// (W5a Task 3) -- so the container keeps running. Worker B holds the same
/// attempt under a NEW lease and runs the same task: it must find A's
/// container by name, follow its log to the end and report the outcome A's
/// container produced. `delete: false` keeps the container afterwards so the
/// daemon can be asked how many there ever were: one, with A's id.
///
/// Before W5a the name carried the lease, so B created a second container
/// while A's ran on (Task 3's measured orphan); that mutant fails the id
/// assertion here.
async fn a_new_holder_re_attaches_to_the_attempts_container_instead_of_starting_another() {
    let h = shell();
    let spec = serde_json::json!({
        "image": SHELL_IMAGE,
        "commands": [
            "echo first",
            "sleep 4",
            "echo second",
            "echo \"::{\\\"outputs\\\":{\\\"n\\\":$((6*7))}}::\"",
        ],
        "taskRunner": {
            "type": egret_workflow::scripts::DOCKER_RUNNER,
            "delete": false,
        },
    });
    let a = task(container::TYPE_ID, spec);
    let name = container_name(&a);

    let dropped = tokio::time::timeout(std::time::Duration::from_millis(2000), h.run(&a)).await;
    assert!(
        dropped.is_err(),
        "A must still have been inside its handler"
    );
    assert!(
        container_running(&name),
        "dropping A's future must not remove the container: the new holder re-attaches to it"
    );
    let a_id = container_id(&name);

    let (b, rec) = {
        let (t, rec) = recorded(container::TYPE_ID, serde_json::json!({}));
        (
            TaskInput {
                spec: a.spec.clone(),
                log: t.log,
                ..a.clone()
            },
            rec,
        )
    };
    // B is a different holder (its own log), and `TaskInput` carries no
    // lease at all: the name can only be the (run, attempt) re-attach key.
    assert_eq!(a.attempt, b.attempt, "of the same attempt");

    let out = h
        .run(&b)
        .await
        .expect("re-attaching is not a worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );
    assert_eq!(
        outputs(&out)["vars"],
        serde_json::json!({"n": 42}),
        "B reports what A's container computed"
    );
    assert!(
        rec.texts().contains(&"second".to_string()),
        "B follows the container's log to its end: {:?}",
        rec.texts()
    );
    assert_eq!(
        containers_of(b.run_id),
        vec![name.clone()],
        "one container for the attempt, ever"
    );
    assert_eq!(container_id(&name), a_id, "and it is A's, not a new one");
    assert!(
        !container_running(&name),
        "`delete: false` keeps the container, exited -- the artifact's measured behaviour"
    );
    force_remove(&name);
}

/// **An image that does not exist fails the task, and does not abort the
/// tick.**
async fn an_image_that_does_not_exist_fails_the_task_rather_than_the_worker() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": "egret.invalid/there-is-no-such-image:0",
            "commands": ["true"],
        }),
    );
    let out = h
        .run(&t)
        .await
        .expect("an image that does not exist is the author's flow, not egret's outage");
    assert!(
        failed(&out).contains("egret.container:"),
        "{:?}",
        out.message
    );
    assert!(
        !container_exists(&container_name(&t)),
        "a create that failed leaves nothing behind"
    );
}

/// **The runner refuses an empty image with the artifact's own sentence**, and
/// refuses it before it creates anything.
async fn the_runner_refuses_an_empty_image_with_the_artifacts_own_message() {
    let runner = DockerRunner::new();
    let t = task(container::TYPE_ID, serde_json::json!({}));
    let err = runner
        .run(
            &t,
            &TaskCommands {
                container_image: String::new(),
                commands: vec!["true".into()],
                ..TaskCommands::default()
            },
            &docker_spec(),
            &NoObserver,
        )
        .await
        .expect_err("no image is a refusal");
    assert_eq!(
        err.to_string(),
        "invalid input: This task runner needs the `containerImage` property to be set",
        "`Docker.run`'s own first act and its own string"
    );
    assert!(!container_exists(&container_name(&t)));
}

/// **A path that escapes the working directory is refused on both channels** —
/// the one a handler writes and the one it reads back — and neither refusal is
/// a worker failure.
async fn a_path_that_escapes_the_working_directory_is_refused_by_the_runner() {
    let runner = DockerRunner::new();

    // **Before `docker create`** since W5a Task 5: `inputFiles` keys are the
    // author's now, so `check_relative` runs at the top of `run`, before a
    // container exists. The refusal is an `Err` because nothing has RUN yet
    // and there is no exit code or var to preserve. The assertion at the end
    // of this test checks nothing was left behind.
    let t = task(container::TYPE_ID, serde_json::json!({}));
    let err = runner
        .run(
            &t,
            &TaskCommands {
                container_image: SHELL_IMAGE.to_string(),
                commands: vec!["true".into()],
                input_files: BTreeMap::from([("../escaped.txt".to_string(), "x".to_string())]),
                ..TaskCommands::default()
            },
            &docker_spec(),
            &NoObserver,
        )
        .await
        .expect_err("`..` must be refused");
    assert!(err.to_string().contains("climbs out"), "got {err}");

    // Output files are refused AFTER it ran, so the refusal rides on the
    // result and the exit code survives.
    let t2 = task(container::TYPE_ID, serde_json::json!({}));
    let out = runner
        .run(
            &t2,
            &TaskCommands {
                container_image: SHELL_IMAGE.to_string(),
                commands: vec!["true".into()],
                output_files: vec!["/etc/passwd".to_string()],
                ..TaskCommands::default()
            },
            &docker_spec(),
            &NoObserver,
        )
        .await
        .expect("an absolute output path is the author's flow, not egret's outage");
    assert!(
        out.failure
            .as_deref()
            .expect("the task must fail")
            .contains("absolute path"),
        "got {:?}",
        out.failure
    );
    assert_eq!(out.exit_code, 0, "the exit code survives the refusal");

    // The input refusal came before `docker create`: nothing exists.
    assert!(
        !container_exists(&container_name(&t)),
        "a run refused before `create` leaves nothing"
    );
    // The output refusal came after the command ran: the container stays for
    // the post-commit `release` (final review I3), which removes it.
    assert!(container_exists(&container_name(&t2)));
    runner.release(&t2, &docker_spec()).await.expect("release");
    assert!(
        !container_exists(&container_name(&t2)),
        "release removes what the refused run created"
    );
}

/// **A symlinked output file cannot read the worker host's files.**
///
/// Fix round 2's Critical, driven exactly where the reviewer found it. The
/// boundary that matters is the **worker host**: the task already owns its
/// container and can `cat` anything in it, so the defect was never "a file
/// outside the working directory" — it was *the worker's* file arriving as a
/// successful task output. Both legs are driven, and they now end differently,
/// which is the finding this test records:
///
/// * **leaf** — `ln -s /etc/passwd leaked.txt`. `docker cp` recreates the link
///   on the host, so this is the escape, and it is **refused**.
/// * **intermediate** — `ln -s /etc etcdir`, declared as `etcdir/passwd`. With
///   the per-file copy restored, `docker cp` resolves `etcdir` **inside the
///   container**, so what arrives is a regular file holding *alpine's*
///   `/etc/passwd` — the container's own, which the task could have printed
///   anyway. No host file, no link on the host, nothing for the guard to see.
///
/// So the second leg **succeeds**, and the assertion that matters for it is
/// that the content is the container's and not the worker's. The two are
/// distinguishable byte for byte: alpine writes `root:x:0:0`, macOS writes
/// `root:*:0:0`, and the sizes differed 702 against 9344 on the machine this
/// was found on.
///
/// The residual is stated rather than hidden: a declared name can still reach
/// outside the working directory *within the container*, and egret returns the
/// container's file. Kestra's answer differs **per leg** — an empty file for the
/// leaf (the link's tar entry has no content for `Files.copy` to materialise),
/// and **no entry at all** for the intermediate one (`FilesService.outputFiles`
/// matches declared names with `Files.walkFileTree`, so an unmatched name
/// yields nothing). Both are inside the sandbox; neither is the host.
async fn a_symlinked_output_file_cannot_read_the_worker_hosts_files() {
    let h = shell();

    // Whatever the worker host's own passwd file says, no task output may
    // contain it. Read here so the control is the real file and not a guess
    // about which OS this is.
    let host_passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let host_marker = host_passwd
        .lines()
        .find(|l| l.starts_with("root:"))
        .unwrap_or("root:*:0:0")
        .to_string();

    // ---- leaf: the escape, refused ----
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["ln -s /etc/passwd leaked.txt", "echo '::{\"outputs\":{\"ran\":1}}::'"],
            "outputFiles": ["leaked.txt"],
        }),
    );
    let out = h
        .run(&t)
        .await
        .expect("a symlink is the author's flow, never a worker failure");
    let msg = failed(&out);
    assert!(
        msg.contains("SYMLINK") && msg.contains("leaked.txt"),
        "a declared output that is a symlink must be refused, naming it: {msg}"
    );
    let o = outputs(&out);
    assert_eq!(
        o["outputFiles"],
        serde_json::json!({}),
        "nothing may be read through a link: {o}"
    );
    assert_eq!(
        o["vars"],
        serde_json::json!({"ran": 1}),
        "the guard must fire on a run that otherwise succeeded: {o}"
    );
    assert!(
        !o.to_string().contains(&host_marker),
        "the WORKER HOST's passwd file reached the task outputs -- this is the \
         sandbox escape fix round 2 exists to close"
    );

    // ---- intermediate: resolved container-side, so it is the container's ----
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["ln -s /etc etcdir", "echo '::{\"outputs\":{\"ran\":1}}::'"],
            "outputFiles": ["etcdir/passwd"],
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    let o = outputs(&out);
    let got = String::from_utf8(read_back(&suite_files(), &out, "etcdir/passwd").await).unwrap();
    assert!(
        !got.is_empty(),
        "the per-file copy resolves the component inside the container, so this \
         leg returns the CONTAINER's file: {o}"
    );
    assert!(
        got.contains("root:x:0:0"),
        "and it must be alpine's, which writes `root:x:0:0`: {got}"
    );
    assert!(
        !got.contains(&host_marker) && !o.to_string().contains(&host_marker),
        "the worker host's passwd file must not appear on this leg either -- \
         that is what the whole-directory copy did, and what restoring the \
         per-file copy undoes"
    );
}

/// **A parent and a child declared together never wedges the run.**
///
/// The whole-branch review's Critical, against a real daemon. The container
/// writes a **regular file** `a`; the author declares `["a", "a/b.txt"]`. Before
/// the fix, staging `a` left a regular file where `a/b.txt`'s parent had to go,
/// `create_dir_all` gave `AlreadyExists`, and it surfaced as
/// `egret.container: the container runner failed for a reason that is not the
/// author's flow: File exists (os error 17)` — a **worker** failure, so no outcome
/// was applied: the run stayed `RUNNING` and leased and every later claim
/// repeated it for ever. (`tick` itself carries on with the rest of the batch —
/// the phrase "aborts the tick" overstates it.)
///
/// `expect` on the `Result` **is** the assertion: an `Err` here is the bug, and
/// it is the same shape as `a_directory_named_as_an_output_file_does_not_wedge_
/// the_worker` because it is the same class — an author's `outputFiles` must
/// never become an engine failure.
async fn a_parent_and_a_child_declared_together_never_wedges_the_run() {
    let h = shell();
    let t = task(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["echo regular-file > a", "echo '::{\"outputs\":{\"ran\":1}}::'"],
            "outputFiles": ["a", "a/b.txt"],
        }),
    );
    let out = h.run(&t).await.expect(
        "an author declaring a parent and a child must never wedge the run -- a worker \
         failure applies no outcome, so it stays RUNNING and leased for an hour",
    );

    // The child cannot exist (its parent is a file), so it is a declared file
    // the command did not leave: IGNORED since W5a Task 5 fix round 1
    // (Kestra's `missing_declared_file`), and never egret's staging collision.
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );
    let o = outputs(&out);
    let keys: Vec<&String> = o["outputFiles"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        ["a"],
        "the parent came back; the impossible child is simply absent: {o}"
    );
    assert_eq!(
        read_back(&suite_files(), &out, "a").await,
        b"regular-file\n"
    );
    assert_eq!(o["vars"], serde_json::json!({"ran": 1}), "{o}");
}

/// **An output file over the cap fails the task rather than being truncated**,
/// end to end. The per-file and total caps themselves are
/// `worker::commands`'s unit business; what this adds is that a real
/// `docker cp` of a real file goes through the same seam.
async fn an_output_file_over_the_cap_fails_the_task_rather_than_being_truncated() {
    let capped = |max_file_bytes: u64| {
        Arc::new(FileStore {
            store: Arc::new(egret_storage::MemStore::new()),
            bucket: "egret-test".into(),
            prefix: "workflow/".into(),
            caps: egret_workflow::storage::Caps {
                max_file_bytes,
                ..egret_workflow::storage::Caps::default()
            },
            retention_days: 30,
        })
    };
    let files = capped(64);
    let runner = DockerRunner::new().with_files(files.clone());
    let t = task(container::TYPE_ID, serde_json::json!({}));
    let cmds = TaskCommands {
        container_image: SHELL_IMAGE.to_string(),
        commands: vec!["printf 'x%.0s' $(seq 1 100) > big.txt".into()],
        output_files: vec!["big.txt".into()],
        collect_to: Some(egret_workflow::worker::commands::CollectTo {
            workspace: suite_workspace(),
            task_prefix: prefix_of(&t),
            naming: egret_workflow::worker::commands::Naming::KestraOutputName,
        }),
        ..TaskCommands::default()
    };
    let out = runner
        .run(&t, &cmds, &docker_spec(), &NoObserver)
        .await
        .expect("a file over the cap is the author's flow");
    let why = out.failure.clone().expect("the cap must fail the task");
    assert!(why.contains("100 bytes"), "the SIZE must be named: {why}");
    assert!(
        why.contains("over the 64") && why.contains("workflow.storage.max_file_bytes"),
        "the CAP must be named: {why}"
    );
    assert!(out.output_files.is_empty(), "and nothing was stored");
    assert!(
        files.store.list("", None).await.unwrap().objects.is_empty(),
        "not even a truncated object"
    );
    runner.release(&t, &docker_spec()).await.expect("release");

    // The same file under the cap comes back whole, so the refusal above is
    // the cap and not the copy failing.
    let files = capped(1024);
    let runner = DockerRunner::new().with_files(files.clone());
    let t = task(container::TYPE_ID, serde_json::json!({}));
    let cmds = TaskCommands {
        collect_to: Some(egret_workflow::worker::commands::CollectTo {
            workspace: suite_workspace(),
            task_prefix: prefix_of(&t),
            naming: egret_workflow::worker::commands::Naming::KestraOutputName,
        }),
        ..cmds
    };
    let out = runner
        .run(&t, &cmds, &docker_spec(), &NoObserver)
        .await
        .expect("100 bytes is under a 1024-byte cap");
    assert_eq!(out.failure, None, "{out:?}");
    assert_eq!(out.output_files["big.txt"].size, 100);
    runner.release(&t, &docker_spec()).await.expect("release");
}

/// **A container that floods the marker channel is refused rather than
/// stored**, and the run still finishes.
async fn a_flood_of_output_markers_is_refused_rather_than_stored() {
    let runner = DockerRunner::new().with_vars_cap(32);
    let t = task(container::TYPE_ID, serde_json::json!({}));
    let out = runner
        .run(
            &t,
            &TaskCommands {
                container_image: SHELL_IMAGE.to_string(),
                commands: vec![
                    "echo \"::{\\\"outputs\\\":{\\\"a\\\":\\\"$(printf 'y%.0s' $(seq 1 200))\\\"}}::\"".into(),
                    "echo after-the-flood".into(),
                ],
                ..TaskCommands::default()
            },
            &docker_spec(),
            &NoObserver,
        )
        .await
        .expect("a flooding container is the author's flow");
    let why = out.failure.clone().expect("the cap must fail the task");
    assert!(why.contains("markers"), "the channel must be named: {why}");
    assert!(out.vars.is_empty(), "and none of it was kept");
    assert_eq!(
        out.stdout_line_count, 2,
        "the stream keeps being read after the cap fires, so the container is \
         never left blocked on a full pipe"
    );
}

// ---------------------------------------------------------------------------
// The runner
// ---------------------------------------------------------------------------

/// **W9a Task 5: a 12 MiB file in internal storage streams into the
/// container** under its `inputFiles` name -- `docker cp -` fed by
/// `write_tar` -- and the command counts it there. `12582912` is computed by
/// `wc -c` inside the container; the object lives in a `MemStore`, so this
/// judges the transfer, not S3.
async fn a_stored_input_file_streams_into_the_container() {
    const SIZE: usize = 12 << 20;
    let files = Arc::new(egret_workflow::storage::FileStore {
        store: Arc::new(egret_storage::MemStore::new()),
        bucket: "egret-test".into(),
        prefix: "workflow/".into(),
        caps: egret_workflow::storage::Caps::default(),
        retention_days: 30,
    });
    let uri = format!(
        "kestra:///w9a/t5/in-files/executions/{}/tasks/w/{}/big.bin",
        Uuid::new_v4(),
        Uuid::new_v4()
    );
    let body = "0123456789abcdef".repeat(SIZE / 16);
    assert_eq!(body.len(), SIZE);
    files
        .store
        .put(
            &files.object_uri(suite_workspace(), &uri).unwrap(),
            body.into_bytes(),
        )
        .await
        .unwrap();
    let snapshot = egret_workflow::storage::scope::Snapshot::from_parts(
        BTreeMap::from([(
            uri.clone(),
            Ok(egret_workflow::storage::IndexedFile {
                uri: uri.clone(),
                execution_id: Uuid::new_v4(),
                task_run_id: None,
                size: SIZE as u64,
            }),
        )]),
        files.clone(),
        suite_workspace(),
        None,
    );
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    let h = Script::new(
        egret_workflow::scripts::kind_of(container::TYPE_ID).expect("a script type"),
        Arc::new(ScriptRuntime {
            python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),
            runner_kind: RunnerKind::Docker,
            runner: Arc::new(DockerRunner::new().with_files(files.clone())),
            plugin_configurations: PluginConfigurations(vec![PluginConfiguration {
                r#type: RunnerKind::Docker.fqcn().to_string(),
                values: PluginConfigurationValues {
                    allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                    allowed_types: None,
                },
            }]),
            features: Arc::new(FixedFeatureState(true)),
            files: Some(files.clone()),
            pool: None,
        }),
    );
    let (mut t, rec) = recorded(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "inputFiles": {
                "d/big.bin": "{{ outputs.w.uri }}",
                "literal.txt": "just contents",
            },
            "commands": [
                "echo \"SIZE=$(wc -c < d/big.bin | tr -d ' ')\"",
                "echo \"FOREIGN=$(tr -d '0-9a-f' < d/big.bin | wc -c | tr -d ' ')\"",
                "echo \"HEAD=$(head -c 16 d/big.bin)\"",
                "echo \"LITERAL=$(cat literal.txt)\"",
                // Fix round 1, I1: real mtimes, 1980 or later (zipfile's floor).
                "for f in d/big.bin d literal.txt; do [ \"$(stat -c %Y $f)\" -ge 315532800 ] && echo \"MTIME_OK $f\"; done",
            ],
        }),
    );
    t.render = egret_workflow::runners::RenderContext::from_json_object(
        &serde_json::json!({"outputs": {"w": {"uri": uri}}}),
    )
    .expect("an object")
    .with_files(snapshot.into_scope());

    let out = h
        .run(&t)
        .await
        .expect("a real daemon is not a worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{:?} {:?}",
        out.message,
        rec.texts()
    );
    let texts = rec.texts();
    for want in [
        "SIZE=12582912",
        "FOREIGN=0",
        "HEAD=0123456789abcdef",
        "LITERAL=just contents",
        "MTIME_OK d/big.bin",
        "MTIME_OK d",
        "MTIME_OK literal.txt",
    ] {
        assert!(
            texts.contains(&want.to_string()),
            "the container printed {want:?}: {texts:?}"
        );
    }
    assert!(
        !texts.iter().any(|t| t.contains("kestra://")),
        "the task never sees the URI: {texts:?}"
    );
    h.release(&t).await.expect("released");
}

/// **Fix round 1, I1, as the author meets it**: Python's `zipfile` refuses a
/// file dated before 1980, so a staged input with mtime 0 could not be zipped
/// (`ValueError: ZIP does not support timestamps before 1980`).
async fn a_staged_input_file_can_be_zipped_by_python() {
    let h = py();
    let (t, rec) = recorded(
        python::TYPE_ID,
        serde_json::json!({
            "inputFiles": {"data.txt": "staged"},
            "script": "import os, zipfile\n\
                       print('MTIME', int(os.stat('data.txt').st_mtime), flush=True)\n\
                       with zipfile.ZipFile('out.zip', 'w') as z:\n\
                       \x20   z.write('data.txt')\n\
                       print('ZIP_OK', flush=True)\n",
        }),
    );
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?} {:?}",
        rec.texts()
    );
    assert!(
        rec.texts().contains(&"ZIP_OK".to_string()),
        "{:?}",
        rec.texts()
    );
    h.release(&t).await.expect("released");
}

/// **Fix round 1, M2: an object missing behind its index row fails the task
/// naming the URI, and the container never starts**: the copy is refused
/// before `start`, and `release` removes the created container.
async fn a_missing_stored_object_fails_the_task_and_the_container_never_starts() {
    let files = Arc::new(egret_workflow::storage::FileStore {
        store: Arc::new(egret_storage::MemStore::new()),
        bucket: "egret-test".into(),
        prefix: "workflow/".into(),
        caps: egret_workflow::storage::Caps::default(),
        retention_days: 30,
    });
    let uri = format!(
        "kestra:///w9a/t5/in-files/executions/{}/tasks/w/{}/gone.bin",
        Uuid::new_v4(),
        Uuid::new_v4()
    );
    // Indexed (in the snapshot) but never put in the store.
    let snapshot = egret_workflow::storage::scope::Snapshot::from_parts(
        BTreeMap::from([(
            uri.clone(),
            Ok(egret_workflow::storage::IndexedFile {
                uri: uri.clone(),
                execution_id: Uuid::new_v4(),
                task_run_id: None,
                size: 9,
            }),
        )]),
        files.clone(),
        suite_workspace(),
        None,
    );
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    let h = Script::new(
        egret_workflow::scripts::kind_of(container::TYPE_ID).expect("a script type"),
        Arc::new(ScriptRuntime {
            python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),
            runner_kind: RunnerKind::Docker,
            runner: Arc::new(DockerRunner::new().with_files(files.clone())),
            plugin_configurations: PluginConfigurations(vec![PluginConfiguration {
                r#type: RunnerKind::Docker.fqcn().to_string(),
                values: PluginConfigurationValues {
                    allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                    allowed_types: None,
                },
            }]),
            features: Arc::new(FixedFeatureState(true)),
            files: Some(files.clone()),
            pool: None,
        }),
    );
    let (mut t, rec) = recorded(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "inputFiles": {"gone.bin": uri},
            "commands": ["echo STARTED"],
        }),
    );
    t.render = egret_workflow::runners::RenderContext::new().with_files(snapshot.into_scope());
    let out = h
        .run(&t)
        .await
        .expect("a missing object is the task's failure, not the worker's");
    assert_eq!(out.state, egret_workflow::executor::RunState::Failed);
    let message = out.message.clone().expect("a message");
    assert!(
        message.contains(&uri) && message.contains("missing"),
        "{message}"
    );
    assert!(
        !rec.texts().contains(&"STARTED".to_string()),
        "{:?}",
        rec.texts()
    );
    let name = container_name(&t);
    let state = std::process::Command::new("docker")
        .args(["inspect", "--format", "{{.State.Status}}", &name])
        .output()
        .expect("docker inspect");
    assert_eq!(
        String::from_utf8_lossy(&state.stdout).trim(),
        "created",
        "the container exists and never started"
    );
    h.release(&t).await.expect("released");
    assert!(!container_exists(&name), "release removed it");
}

// ---------------------------------------------------------------------------
// W9a Task 6: output files are streamed into internal storage
// ---------------------------------------------------------------------------

/// RustFS when `EGRET_TEST_S3_ENDPOINT` is set (all four `EGRET_TEST_S3_*`),
/// under a throwaway prefix `w9a-t6-test/<uuid>/`; else a `MemStore`.
async fn live_files() -> (Arc<FileStore>, &'static str) {
    let Ok(endpoint) = std::env::var("EGRET_TEST_S3_ENDPOINT") else {
        return (suite_files(), "MemStore");
    };
    let cfg = egret_storage::StorageConfig {
        endpoint: Some(endpoint),
        region: "us-east-1".into(),
        bucket: std::env::var("EGRET_TEST_S3_BUCKET").expect("EGRET_TEST_S3_BUCKET"),
        access_key: std::env::var("EGRET_TEST_S3_KEY").expect("EGRET_TEST_S3_KEY"),
        secret_key: std::env::var("EGRET_TEST_S3_SECRET").expect("EGRET_TEST_S3_SECRET"),
        path_style: true,
    };
    let store = egret_storage::S3Store::new(&cfg)
        .await
        .expect("an S3 store");
    (
        Arc::new(FileStore {
            store: Arc::new(store),
            bucket: cfg.bucket,
            prefix: format!("w9a-t6-test/{}/", Uuid::new_v4()),
            caps: egret_workflow::storage::Caps::default(),
            retention_days: 30,
        }),
        "RustFS",
    )
}

/// Delete, by exact key, every object under `files`' throwaway prefix --
/// never a prefix delete, and never outside `w9a-t6-test/`.
async fn forget(files: &FileStore) -> usize {
    if !files.prefix.starts_with("w9a-t6-test/") {
        return 0;
    }
    let listed = files.store.list(&files.prefix, None).await.expect("list");
    for o in &listed.objects {
        assert!(o.key.starts_with(&files.prefix), "{}", o.key);
        files
            .store
            .delete(&format!("s3://{}/{}", files.bucket, o.key))
            .await
            .expect("delete by exact key");
    }
    listed.objects.len()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// **`outputFiles` are `kestra://` URIs, streamed out of the container**
/// (W9a spec §6.2): a `*.csv` glob, `sub/x.csv`, a 12 MiB file (more than
/// one 8 MiB part) and `outputDirectory: true`, each read back from the store
/// byte-identical -- the 12 MiB one by a SHA-256 computed INSIDE the
/// container. Keys and URIs as Kestra's (`w9a-storage.json`
/// `script_output_files_map`): declared names hashed, the output directory's
/// verbatim.
async fn output_files_are_uris_streamed_out_and_read_back_byte_identical() {
    let (files, which) = live_files().await;
    eprintln!("    (store: {which}, prefix {})", files.prefix);
    let h = handler_over(container::TYPE_ID, files.clone());
    let (t, rec) = {
        let (r, rec) = recorded(container::TYPE_ID, serde_json::json!({}));
        let mut t = task_over(
            container::TYPE_ID,
            serde_json::json!({
                "image": SHELL_IMAGE,
                "commands": [
                    "echo a > a.csv", "echo b > b.csv", "echo x > x.txt",
                    "mkdir -p sub && printf 'x,y\\n1,2\\n' > sub/x.csv",
                    "head -c 12582912 /dev/urandom > big.bin",
                    "echo \"OUTPUT_DIR=$OUTPUT_DIR\"",
                    "printf 'in outdir' > \"$OUTPUT_DIR/od.txt\"",
                    "mkdir -p '{{ outputDir }}/deep' && printf 'deep' > '{{ outputDir }}/deep/d.txt'",
                    "echo \"::{\\\"outputs\\\":{\\\"sha\\\":\\\"$(sha256sum big.bin | cut -d' ' -f1)\\\"}}::\"",
                ],
                "outputFiles": ["*.csv", "sub/x.csv", "big.bin"],
                "outputDirectory": true,
            }),
            files.clone(),
        );
        t.log = r.log;
        (t, rec)
    };
    let out = h.run(&t).await.expect("no worker failure");
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?} {:?}",
        rec.texts()
    );
    assert!(
        rec.texts()
            .contains(&"OUTPUT_DIR=/egret/working-dir/.egret/out".to_string()),
        "Kestra's env var: {:?}",
        rec.texts()
    );
    let o = outputs(&out);
    let map = o["outputFiles"].as_object().unwrap();
    let keys: Vec<&String> = map.keys().collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        [
            "a.csv",
            "b.csv",
            "big.bin",
            "deep/d.txt",
            "od.txt",
            "sub/x.csv"
        ],
        "{o}"
    );
    let p = prefix_of(&t);
    // `w9a-storage.json` `id_utils_from`: /egret/working-dir/sub/x.csv.
    assert_eq!(
        map["sub/x.csv"],
        serde_json::json!(format!("{p}10ehIGUrkxwg9tBZYZJQ9K-x.csv"))
    );
    assert_eq!(map["od.txt"], serde_json::json!(format!("{p}od.txt")));
    assert_eq!(
        map["deep/d.txt"],
        serde_json::json!(format!("{p}deep/d.txt"))
    );
    assert_eq!(read_back(&files, &out, "a.csv").await, b"a\n");
    assert_eq!(read_back(&files, &out, "sub/x.csv").await, b"x,y\n1,2\n");
    assert_eq!(read_back(&files, &out, "od.txt").await, b"in outdir");
    assert_eq!(read_back(&files, &out, "deep/d.txt").await, b"deep");
    let big = read_back(&files, &out, "big.bin").await;
    assert_eq!(big.len(), 12 << 20);
    assert_eq!(
        serde_json::json!(sha256_hex(&big)),
        o["vars"]["sha"],
        "byte-identical to what the container wrote"
    );
    // Every file rides with the outcome, to be indexed at its commit.
    let mut uris: Vec<String> = out.files.iter().map(|f| f.uri.clone()).collect();
    uris.sort();
    let mut want: Vec<String> = map
        .values()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    want.sort();
    assert_eq!(uris, want);
    h.release(&t).await.expect("released");
    let removed = forget(&files).await;
    eprintln!("    ({removed} objects deleted by exact key)");
}

/// **A re-attached container is collected under the same URIs** (W5a's
/// adopt path, same (run, attempt); spec §5 "Re-attach"): holder A is
/// dropped while the command runs, B re-attaches and collects, C re-attaches
/// to the exited container and collects again -- the same names, the same
/// object count. Nothing is indexed by a runner; `apply_outcome`'s upsert
/// (`tests/worker.rs`) turns the same URIs into one row each.
async fn a_reattached_container_is_collected_under_the_same_uris() {
    let files = Arc::new(FileStore {
        store: Arc::new(egret_storage::MemStore::new()),
        bucket: "egret-test".into(),
        prefix: "workflow/".into(),
        caps: egret_workflow::storage::Caps::default(),
        retention_days: 30,
    });
    let h = handler_over(container::TYPE_ID, files.clone());
    let a = task_over(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "commands": ["sleep 3", "echo one > one.txt", "printf two > \"$OUTPUT_DIR/two.txt\""],
            "outputFiles": ["one.txt"],
            "outputDirectory": true,
            "taskRunner": {"type": egret_workflow::scripts::DOCKER_RUNNER, "delete": false},
        }),
        files.clone(),
    );
    let name = container_name(&a);
    let dropped = tokio::time::timeout(std::time::Duration::from_millis(1500), h.run(&a)).await;
    assert!(dropped.is_err(), "A was still inside its handler");
    assert!(container_running(&name));
    let b = h.run(&a).await.expect("B re-attaches");
    assert_eq!(
        b.state,
        egret_workflow::executor::RunState::Success,
        "{b:?}"
    );
    let c = h
        .run(&a)
        .await
        .expect("C re-attaches to the exited container");
    assert_eq!(
        c.state,
        egret_workflow::executor::RunState::Success,
        "{c:?}"
    );
    assert_eq!(
        containers_of(a.run_id),
        vec![name.clone()],
        "one container, ever"
    );
    assert_eq!(b.files, c.files, "the same names, sizes and all");
    assert_eq!(b.files.len(), 2);
    assert_eq!(
        files.store.list("", None).await.unwrap().objects.len(),
        2,
        "C overwrote B's objects rather than adding beside them"
    );
    assert_eq!(read_back(&files, &c, "two.txt").await, b"two");
    force_remove(&name);
}

// ---- W9b Task 5: namespace files staged into the container -----------------

/// The namespace files of w9b `staging.setup` (the two shared namespaces) in
/// this suite's workspace, which is made a real workspace row first (the
/// table's FK). The database is required: a case that cannot reach it FAILS.
async fn namespace_files_setup() -> sqlx::PgPool {
    use egret_workflow::storage::nsfiles::access::{authorize, Access, Actor, Resource};
    use egret_workflow::storage::nsfiles::path::NsPath;
    use egret_workflow::storage::nsfiles::store::{put, Conflict};
    let pool = common::db()
        .await
        .expect("the namespace-file cases need DATABASE_URL")
        .pool;
    let user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, provider, status, password_hash) \
         VALUES ($1, 't', 'local', 'active', 'x') RETURNING id",
    )
    .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .expect("seed user");
    sqlx::query(
        "INSERT INTO workspaces (id, slug, name, created_by) VALUES ($1, $2, 't', $3) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(suite_workspace())
    .bind(suite_workspace().to_string())
    .bind(user)
    .execute(&pool)
    .await
    .expect("seed workspace");
    let files = suite_files();
    for (ns, path, body) in [
        ("w9b.s1", "/x.txt", "from-s1"),
        ("w9b.s1", "/only1.txt", "only1"),
        ("w9b.s2", "/x.txt", "from-s2"),
        ("w9b.s2", "/sub/y.txt", "y2"),
        // W9b Task 5 fix round 1, I2: glob characters in a stored name.
        ("w9b.s3", "/reports/q[1].csv", "q,1"),
    ] {
        let grant = authorize(
            suite_workspace(),
            Actor::Api,
            ns,
            Resource::NamespaceFiles,
            Access::Write,
        )
        .unwrap();
        let path = NsPath::parse_file(path).unwrap();
        let has = egret_workflow::storage::nsfiles::store::resolve(
            &mut pool.acquire().await.unwrap(),
            &grant,
            &path,
            egret_workflow::storage::nsfiles::store::Want::Latest,
        )
        .await
        .is_ok();
        if !has {
            put(
                &pool,
                &files,
                &grant,
                &path,
                &mut body.as_bytes(),
                Conflict::Overwrite,
                egret_workflow::storage::nsfiles::CreatedBy::User(user),
            )
            .await
            .expect("written");
        }
    }
    pool
}

/// One shell task with `namespaceFiles: block` and `inputFiles`, run in a
/// real container that prints what it was given; its lines.
async fn run_with_namespace_files(
    pool: &sqlx::PgPool,
    block: serde_json::Value,
    input_files: serde_json::Value,
) -> (Outcome, Vec<String>) {
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    let files = suite_files();
    let h = Script::new(
        egret_workflow::scripts::kind_of(container::TYPE_ID).expect("a script type"),
        Arc::new(ScriptRuntime {
            python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),
            runner_kind: RunnerKind::Docker,
            runner: Arc::new(DockerRunner::new().with_files(files.clone())),
            plugin_configurations: PluginConfigurations(vec![PluginConfiguration {
                r#type: RunnerKind::Docker.fqcn().to_string(),
                values: PluginConfigurationValues {
                    allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                    allowed_types: None,
                },
            }]),
            features: Arc::new(FixedFeatureState(true)),
            files: Some(files.clone()),
            pool: Some(pool.clone()),
        }),
    );
    let (mut t, rec) = recorded(
        container::TYPE_ID,
        serde_json::json!({
            "image": SHELL_IMAGE,
            "namespaceFiles": block,
            "inputFiles": input_files,
            "commands": [
                "find . -type f ! -path './.egret/*' | sort | while read f; do echo \"FILE $f=$(cat \"$f\")\"; done",
            ],
        }),
    );
    let snapshot = egret_workflow::storage::scope::Snapshot::from_parts(
        BTreeMap::new(),
        files,
        suite_workspace(),
        Some(prefix_of(&t)),
    )
    .with_namespace_files(Some("w9b.stage".to_string()), None);
    t.render = egret_workflow::runners::RenderContext::new().with_files(snapshot.into_scope());
    let out = h
        .run(&t)
        .await
        .expect("a real daemon is not a worker failure");
    h.release(&t).await.expect("released");
    let lines = rec
        .texts()
        .into_iter()
        .filter(|l| l.starts_with("FILE "))
        .collect();
    (out, lines)
}

fn file_lines(pairs: &[(&str, &str)]) -> Vec<String> {
    pairs
        .iter()
        .map(|(f, c)| format!("FILE ./{f}={c}"))
        .collect()
}

/// **W9b spec §7, §13 (live): two namespaces, `folderPerNamespace`, each
/// `ifExists`, and an `inputFiles` entry overwriting a namespace file under
/// EVERY `ifExists`** -- `cat` in the container prints the bytes.
async fn namespace_files_are_staged_into_the_container_as_the_artifact_does() {
    let pool = namespace_files_setup().await;
    let both = serde_json::json!(["w9b.s1", "w9b.s2"]);
    for (mode, x) in [
        ("OVERWRITE", "from-s2"),
        ("WARN", "from-s1"),
        ("IGNORE", "from-s1"),
    ] {
        let (out, lines) = run_with_namespace_files(
            &pool,
            serde_json::json!({"namespaces": both, "ifExists": mode}),
            serde_json::json!({}),
        )
        .await;
        assert_eq!(
            out.state,
            egret_workflow::executor::RunState::Success,
            "{mode}: {out:?}"
        );
        assert_eq!(
            lines,
            file_lines(&[("only1.txt", "only1"), ("sub/y.txt", "y2"), ("x.txt", x)]),
            "{mode}"
        );
    }
    let (out, lines) = run_with_namespace_files(
        &pool,
        serde_json::json!({"namespaces": both, "ifExists": "FAIL"}),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(out.state, egret_workflow::executor::RunState::Failed);
    let m = out.message.unwrap_or_default();
    assert!(
        m.contains("'x.txt'") && m.contains("'w9b.s1'") && m.contains("'w9b.s2'"),
        "{m}"
    );
    assert!(lines.is_empty(), "the container never ran: {lines:?}");

    let (out, lines) = run_with_namespace_files(
        &pool,
        serde_json::json!({"namespaces": both, "folderPerNamespace": true}),
        serde_json::json!({}),
    )
    .await;
    assert_eq!(
        out.state,
        egret_workflow::executor::RunState::Success,
        "{out:?}"
    );
    assert_eq!(
        lines,
        file_lines(&[
            ("w9b.s1/only1.txt", "only1"),
            ("w9b.s1/x.txt", "from-s1"),
            ("w9b.s2/sub/y.txt", "y2"),
            ("w9b.s2/x.txt", "from-s2"),
        ])
    );

    for mode in ["OVERWRITE", "FAIL", "WARN", "IGNORE"] {
        let (out, lines) = run_with_namespace_files(
            &pool,
            serde_json::json!({"namespaces": ["w9b.s1"], "ifExists": mode}),
            serde_json::json!({"x.txt": "from-input", "y.txt": "nsfile://w9b.s2/sub/y.txt"}),
        )
        .await;
        assert_eq!(
            out.state,
            egret_workflow::executor::RunState::Success,
            "{mode}: {out:?}"
        );
        assert_eq!(
            lines,
            file_lines(&[
                ("only1.txt", "only1"),
                ("x.txt", "from-input"),
                ("y.txt", "y2")
            ]),
            "{mode}"
        );
    }

    // Fix round 1, I2 (the user's ruling of 2026-10-06): a namespace file
    // named with glob characters stages as in Kestra, with no include and
    // with an include that matches it, and `cat` prints its bytes.
    for block in [
        serde_json::json!({"namespaces": ["w9b.s3"]}),
        serde_json::json!({"namespaces": ["w9b.s3"], "include": ["reports/*.csv"]}),
    ] {
        let (out, lines) =
            run_with_namespace_files(&pool, block.clone(), serde_json::json!({})).await;
        assert_eq!(
            out.state,
            egret_workflow::executor::RunState::Success,
            "{block}: {out:?}"
        );
        assert_eq!(lines, file_lines(&[("reports/q[1].csv", "q,1")]), "{block}");
    }
}

// ---------------------------------------------------------------------------
// Workflow kill Task 7 (spec §8): a kill stops a real container
// ---------------------------------------------------------------------------
//
// These three cases drive the WORKER, not a handler: an execution is started
// in the test database, a real `tick_with` claims its one script task and runs
// it in a real container, `kill_execution` writes the kill, and the daemon is
// asked what is left. Every container they start is labelled with a workspace
// of their own (`KillWorld::ws`), and `KillWorld`'s `Drop` removes exactly
// those -- also when an assertion fails.
//
// # Why the `delete: false` case exists, and what it pins
//
// After `KILLED` commits, `release` removes a script task's container
// (`DockerRunner::release`, `rm --force`, for the default `delete: true`). So
// "no container remains" after a kill would hold with the CANCEL removed from
// `finish_kill`: the handler future is dropped (its `docker start --attach`
// CLI dies, the container keeps running), KILLED commits, and release removes
// the still-running container anyway. That assertion pins the release, not
// the cancel.
//
// With `taskRunner.delete: false` release keeps the container, so the only
// call left that can stop it is the kill's `cancel` (`DockerRunner::cancel`
// with the script handler's zero grace and the task's own spec: `docker stop
// -t 0`, debt D1). The case asserts the container is not running and is
// still there, exited; without the cancel it is still running `sleep 600`
// (measured before D1: with `end_kill`'s cancel removed, this case fails on
// "still running", and the other two pass their daemon assertions and fail
// only on the worker's own record of the cancel).
//
// The other direction does not exist on Docker: the kill's release cannot
// be seen from the daemon, because the cancel has already removed a `delete:
// true` container (`rm --force` of an absent name succeeds) and release
// leaves a kept one alone (measured before D1: with `end_kill`'s release
// removed, all three cases pass). That the kill path releases is pinned
// without a daemon (`tests/worker.rs`, `KillRecorder`).

/// How often the live worker checks its run for a kill.
const KILL_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// The script handler's kill grace (`Script::cancel` passes zero), named so
/// the bound below reads as the spec's `kill_poll + grace + margin`.
const SCRIPT_KILL_GRACE: std::time::Duration = std::time::Duration::ZERO;

/// The spec's margin (§8: `kill_poll_ms + grace + margin`).
const KILL_MARGIN: std::time::Duration = std::time::Duration::from_secs(10);

/// A [`Registry`](egret_workflow::worker::Registry) over the production
/// [`Handlers`](egret_workflow::worker::Handlers) -- the four script types on
/// a real `DockerRunner` -- that records every `run` and every `cancel` by
/// `(run, attempt)`, so a case can say WHICH worker stopped the container.
struct KillSpy {
    inner: egret_workflow::worker::Handlers,
    ran: Mutex<Vec<(Uuid, usize)>>,
    cancels: Mutex<Vec<(Uuid, usize)>>,
    /// Every `release` is lost, as when egret dies between the commit and
    /// the release, or `docker rm` fails and is only logged.
    loses_releases: bool,
}

impl KillSpy {
    fn new() -> Arc<Self> {
        let mut inner = egret_workflow::worker::Handlers::with_core_tasks(None);
        let files = suite_files();
        egret_workflow::worker::handlers::script::register(
            &mut inner,
            Arc::new(ScriptRuntime {
                python_index_url: egret_config::DEFAULT_PYTHON_INDEX_URL.to_string(),
                runner_kind: RunnerKind::Docker,
                runner: Arc::new(DockerRunner::new().with_files(files.clone())),
                plugin_configurations: egret_config::PluginConfigurations(vec![
                    egret_config::PluginConfiguration {
                        r#type: RunnerKind::Docker.fqcn().to_string(),
                        values: egret_config::PluginConfigurationValues {
                            allowed_images: Some(vec!["*".into(), "*/*".into(), "*/*/*".into()]),
                            allowed_types: None,
                        },
                    },
                ]),
                features: Arc::new(FixedFeatureState(true)),
                files: Some(files),
                pool: None,
            }),
        );
        Arc::new(Self {
            inner,
            ran: Mutex::default(),
            cancels: Mutex::default(),
            loses_releases: false,
        })
    }
    /// A spy whose `release` never reaches the runner.
    fn losing_releases() -> Arc<Self> {
        let mut spy = Arc::into_inner(Self::new()).expect("a fresh spy");
        spy.loses_releases = true;
        Arc::new(spy)
    }
    fn ran(&self) -> Vec<(Uuid, usize)> {
        self.ran.lock().unwrap().clone()
    }
    fn cancels(&self) -> Vec<(Uuid, usize)> {
        self.cancels.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl egret_workflow::worker::Registry for KillSpy {
    async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
        self.ran.lock().unwrap().push((task.run_id, task.attempt));
        egret_workflow::worker::Registry::run(&self.inner, task).await
    }
    async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
        self.cancels
            .lock()
            .unwrap()
            .push((task.run_id, task.attempt));
        egret_workflow::worker::Registry::cancel(&self.inner, task).await
    }
    async fn release(&self, task: &TaskInput) -> egret_core::Result<()> {
        if self.loses_releases {
            return Ok(());
        }
        egret_workflow::worker::Registry::release(&self.inner, task).await
    }
}

/// One kill case's database and workspace. Dropping it removes every
/// container labelled with this workspace -- and nothing else on the daemon.
struct KillWorld {
    pool: sqlx::PgPool,
    ws: Uuid,
}

impl KillWorld {
    async fn new() -> Self {
        let db = common::db()
            .await
            .expect("the kill cases need DATABASE_URL (the test database)");
        let (ws, _user) = common::seed_workspace(&db).await;
        Self { pool: db.pool, ws }
    }

    /// Start a flow of ONE `shell.Commands` task, `sleep 600` in
    /// [`SHELL_IMAGE`] on the Docker runner, with `task_runner` as its
    /// `taskRunner:` (`None`: the default, `delete: true`). Returns the
    /// execution.
    async fn start_sleeper(&self, id: &str, task_runner: Option<&str>) -> Uuid {
        let runner = task_runner
            .map(|r| format!("    taskRunner:\n{r}"))
            .unwrap_or_default();
        let source = format!(
            "id: {id}\nnamespace: {NS}\ntasks:\n  - id: sleeper\n    type: {}\n    \
             containerImage: {SHELL_IMAGE}\n    commands:\n      - sleep 600\n{runner}",
            egret_workflow::scripts::SHELL_COMMANDS
        );
        egret_workflow::worker::start_execution(
            &self.pool,
            self.ws,
            None,
            &source,
            serde_json::json!({}),
        )
        .await
        .unwrap_or_else(|e| panic!("start {id}: {e}\n{source}"))
    }

    /// `(run id, attempt)` of the execution's `sleeper` run, once a worker
    /// has claimed it and opened its attempt.
    async fn sleeper(&self, ex: Uuid) -> (Uuid, usize) {
        let (id, attempts): (Uuid, i32) = sqlx::query_as(
            "SELECT id, jsonb_array_length(attempts)::int FROM workflow.task_runs \
              WHERE execution_id = $1 AND task_id = 'sleeper'",
        )
        .bind(ex)
        .fetch_one(&self.pool)
        .await
        .expect("read the sleeper run");
        (id, usize::try_from(attempts).expect("a count"))
    }

    async fn run_state(&self, run: Uuid) -> (String, Option<chrono::DateTime<chrono::Utc>>) {
        sqlx::query_as("SELECT state, claimed_at FROM workflow.task_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&self.pool)
            .await
            .expect("read the run")
    }

    async fn execution_state(&self, ex: Uuid) -> String {
        sqlx::query_scalar("SELECT state FROM workflow.executions WHERE id = $1")
            .bind(ex)
            .fetch_one(&self.pool)
            .await
            .expect("read the execution")
    }

    /// Wait until the run's container -- addressed by [`container_name`], the
    /// (run, attempt) name W5a gives it -- is RUNNING on the daemon. Returns
    /// `(run, attempt, name)`.
    async fn wait_for_running_container(&self, ex: Uuid) -> (Uuid, usize, String) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let (run, attempt) = self.sleeper(ex).await;
            if attempt > 0 {
                let name = container_name_of(self.ws, ex, run, attempt);
                if container_running(&name) {
                    // The label listing finds the same one container: the name
                    // and the labels agree about whose container it is.
                    assert_eq!(containers_of(run), vec![name.clone()]);
                    // And the workspace label `Drop` cleans up by finds it.
                    assert_eq!(containers_of_workspace(self.ws), vec![name.clone()]);
                    return (run, attempt, name);
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no running container for execution {ex} within 60s: run {:?}",
                self.run_state(self.sleeper(ex).await.0).await
            );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

/// Every container, running or not, labelled with workspace `ws`: the label
/// [`KillWorld`]'s `Drop` removes by.
fn containers_of_workspace(ws: Uuid) -> Vec<String> {
    let out = std::process::Command::new("docker")
        .args([
            "ps",
            "--all",
            "--filter",
            &format!("label=egret.io/workspace-id={ws}"),
            "--format",
            "{{.Names}}",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker ps");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

impl Drop for KillWorld {
    fn drop(&mut self) {
        let out = std::process::Command::new("docker")
            .args([
                "ps",
                "-aq",
                "--filter",
                &format!("label=egret.io/workspace-id={}", self.ws),
            ])
            .stdin(std::process::Stdio::null())
            .output();
        if let Ok(out) = out {
            for id in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                force_remove(id);
            }
        }
    }
}

/// The name W5a gives `(run, attempt)`'s container, computed by the runner's
/// own [`container_name`] rather than a format copied here.
fn container_name_of(ws: Uuid, ex: Uuid, run: Uuid, attempt: usize) -> String {
    let mut t = task(
        egret_workflow::scripts::SHELL_COMMANDS,
        serde_json::json!({}),
    );
    t.workspace_id = ws;
    t.execution_id = ex;
    t.run_id = run;
    t.attempt = attempt;
    container_name(&t)
}

/// The live worker's timing: a kill is looked for every [`KILL_POLL`]; the
/// lease is renewed every 20 s, so no renewal falls inside a case; a task
/// with no `timeout:` gets two minutes, so a broken kill fails the case
/// rather than leaving `sleep 600` to run out.
fn live_timing(kill_poll: std::time::Duration) -> egret_workflow::worker::WorkerTiming {
    egret_workflow::worker::WorkerTiming {
        working_timeout: std::time::Duration::from_secs(60),
        container_default_timeout: std::time::Duration::from_secs(120),
        kill_poll,
    }
}

/// One worker: a single `tick_with` over `reg`, which claims the sleeper and
/// stays inside its handler until the run ends.
fn spawn_worker(
    pool: &sqlx::PgPool,
    reg: Arc<KillSpy>,
    timing: egret_workflow::worker::WorkerTiming,
) -> tokio::task::JoinHandle<egret_core::Result<usize>> {
    let pool = pool.clone();
    tokio::spawn(async move { egret_workflow::worker::tick_with(&pool, 1, &*reg, timing).await })
}

/// Kill a running sleeper with the live worker running it, and judge the
/// end: run and execution `KILLED` within `kill_poll + grace + margin`.
async fn kill_a_running_sleeper(
    w: &KillWorld,
    id: &str,
    task_runner: Option<&str>,
) -> KilledSleeper {
    let ex = w.start_sleeper(id, task_runner).await;
    let reg = KillSpy::new();
    let worker = spawn_worker(&w.pool, reg.clone(), live_timing(KILL_POLL));
    let (run, attempt, name) = w.wait_for_running_container(ex).await;

    let killed_at = std::time::Instant::now();
    let outcome = egret_workflow::worker::kill_execution(&w.pool, w.ws, ex, true)
        .await
        .expect("kill");
    assert!(
        matches!(outcome, egret_workflow::worker::KillOutcome::Killing),
        "a worker holds the leaf, so the execution is KILLING: {outcome:?}"
    );
    let bound = KILL_POLL + SCRIPT_KILL_GRACE + KILL_MARGIN;
    let done = tokio::time::timeout(bound, worker)
        .await
        .unwrap_or_else(|_| panic!("the worker did not finish the kill within {bound:?}"))
        .expect("the worker task did not panic")
        .expect("the tick succeeded");
    let took = killed_at.elapsed();
    eprintln!("    {id}: KILLED committed {took:?} after the kill was written");
    assert_eq!(done, 1, "the kill is the tick's one committed result");
    assert_eq!(w.run_state(run).await, ("KILLED".to_string(), None));
    assert_eq!(w.execution_state(ex).await, "KILLED");
    KilledSleeper {
        name,
        run,
        attempt,
        reg,
    }
}

/// What [`kill_a_running_sleeper`] leaves for its case to judge: the daemon
/// first, then what the worker said it did.
struct KilledSleeper {
    name: String,
    run: Uuid,
    attempt: usize,
    reg: Arc<KillSpy>,
}

impl KilledSleeper {
    /// The worker's own account, asserted AFTER the daemon's so a case that
    /// fails says first what the daemon saw.
    fn assert_the_worker_cancelled_once(&self) {
        assert_eq!(
            self.reg.ran(),
            vec![(self.run, self.attempt)],
            "the handler ran once"
        );
        assert_eq!(
            self.reg.cancels(),
            vec![(self.run, self.attempt)],
            "the worker asked the handler to stop, once, for the running attempt"
        );
    }
}

/// **Spec §8 (live): a kill stops the container its run is running.** A
/// `sleep 600` container is killed; the run and the execution are `KILLED`
/// within `kill_poll + grace + 10 s`, and no container named for that run
/// and attempt remains on the daemon.
async fn kill_stops_a_running_container() {
    let w = KillWorld::new().await;
    let killed = kill_a_running_sleeper(&w, "kill-stops", None).await;
    let name = &killed.name;
    assert!(
        !container_running(name),
        "{name} is still running after its run was KILLED"
    );
    assert!(
        !container_exists(name),
        "{name} remains after its run was KILLED and released"
    );
    killed.assert_the_worker_cancelled_once();
}

/// **A killed `delete: false` container is stopped and kept** (debt D1,
/// decided 2026-10-18). With `taskRunner.delete: false` release keeps the
/// container, so only the kill's `cancel` can stop it -- see this section's
/// doc. After the kill it is not running, and is still there, exited: the
/// Docker runner's cancel of a kept container is `docker stop -t <grace>`
/// only, as Kestra's `Docker.cleanupContainer` removes only when `delete`
/// (`DockerRunner::cancel`).
async fn a_killed_delete_false_container_is_stopped_and_kept() {
    let w = KillWorld::new().await;
    let runner = format!(
        "      type: {}\n      delete: false\n",
        egret_workflow::scripts::DOCKER_RUNNER
    );
    let killed = kill_a_running_sleeper(&w, "kill-kept", Some(&runner)).await;
    let name = &killed.name;
    // Capture, remove, THEN assert: the case removes what it kept before any
    // assert can fail, so a red run leaves no `sleep 600` behind. `KillWorld`'s
    // `Drop` (every container labelled with its workspace) is the second net.
    let (running, exists) = (container_running(name), container_exists(name));
    force_remove(name);
    assert!(!running, "{name} is still running after its run was KILLED");
    assert!(
        exists,
        "{name} was removed: `delete: false` keeps a killed container (debt D1)"
    );
    killed.assert_the_worker_cancelled_once();
}

/// Backdate run `run`'s end to `ago` before now, as if it had been terminal
/// that long. `started_at` moves with it, for the `ended_at >= started_at`
/// CHECK (migration 0183).
async fn backdate_the_end(w: &KillWorld, run: Uuid, ago: &'static str) {
    sqlx::query(
        "UPDATE workflow.task_runs \
         SET started_at = CASE WHEN started_at IS NULL THEN NULL \
                               ELSE now() - $2::interval - interval '1 minute' END, \
             ended_at = now() - $2::interval \
         WHERE id = $1",
    )
    .bind(run)
    .bind(ago)
    .execute(&w.pool)
    .await
    .expect("backdate the run's end");
}

/// The Docker orphan sweep as production builds it, with `retention`, but
/// scoped to `w`'s workspace label so it can never reach a container this
/// case did not create (the daemon is shared).
async fn sweep_this_world(w: &KillWorld, retention: Option<std::time::Duration>) -> u64 {
    DockerRunner::new()
        .with_kept_retention(retention)
        .with_sweep_label(format!("egret.io/workspace-id={}", w.ws))
        .sweep_orphans(&w.pool)
        .await
        .expect("sweep")
}

/// **A kept container is swept after its deadline** (debt D3, decided
/// 2026-10-19: every kept container whose run is terminal, whatever the end
/// state). A killed `delete: false` sleeper is kept (Task 1.1):
///
/// * the sweep with a one-hour retention leaves it while its run ended just
///   now, and removes it once its end is backdated two hours;
/// * with `None` (the setting `0`) a second one, a day past its end, is kept
///   -- and the one-hour sweep then removes it, so the backdate is shown to
///   have made it eligible (the `None` pass is not vacuous).
///
/// Every observation is captured before the case's own cleanup; `KillWorld`'s
/// `Drop` removes whatever is left, by its workspace label.
async fn a_kept_container_is_swept_after_its_deadline() {
    let w = KillWorld::new().await;
    let runner = format!(
        "      type: {}\n      delete: false\n",
        egret_workflow::scripts::DOCKER_RUNNER
    );
    let hour = Some(std::time::Duration::from_secs(3600));

    let first = kill_a_running_sleeper(&w, "kept-deadline", Some(&runner)).await;
    let kept_after_kill = container_exists(&first.name);
    let n_fresh = sweep_this_world(&w, hour).await;
    let kept_while_fresh = container_exists(&first.name);
    backdate_the_end(&w, first.run, "2 hours").await;
    let n_late = sweep_this_world(&w, hour).await;
    let kept_when_late = container_exists(&first.name);
    // Gone before the second sleeper starts: its wait asserts the workspace
    // holds one container.
    force_remove(&first.name);

    let second = kill_a_running_sleeper(&w, "kept-for-ever", Some(&runner)).await;
    backdate_the_end(&w, second.run, "1 day").await;
    let n_for_ever = sweep_this_world(&w, None).await;
    let kept_for_ever = container_exists(&second.name);
    let n_control = sweep_this_world(&w, hour).await;
    let kept_after_control = container_exists(&second.name);
    force_remove(&second.name);

    assert!(
        kept_after_kill,
        "{}: the kill keeps a `delete: false` container",
        first.name
    );
    assert_eq!(
        n_fresh, 0,
        "a run that ended just now is inside a one-hour deadline"
    );
    assert!(
        kept_while_fresh,
        "{} was swept before its deadline",
        first.name
    );
    assert_eq!(n_late, 1, "two hours past a one-hour deadline: swept");
    assert!(!kept_when_late, "{} outlived its deadline", first.name);
    assert_eq!(
        n_for_ever, 0,
        "retention `None` (the setting 0) removes nothing"
    );
    assert!(kept_for_ever, "{} was swept with retention 0", second.name);
    assert_eq!(
        n_control, 1,
        "the control: a day past its end IS past a one-hour deadline"
    );
    assert!(
        !kept_after_control,
        "{} survived the control sweep",
        second.name
    );
}

/// **A kept container a force-close left running is stopped by the sweep,
/// and kept** (final review I3). The worker running a `delete: false`
/// sleeper dies after the kill is written; once its lease is reaped the
/// execution's source is corrupted, so the next worker's kill-only claim
/// cannot build a handler and commits `KILLED` without a `cancel` (debt D4,
/// spec §2.2 rule 3). The container is still running then. One sweep with a
/// one-hour retention stops it, removes nothing, and the container is still
/// there, exited, for the author -- what D1's `cancel` would have left.
async fn a_force_closed_kept_container_is_stopped_by_the_sweep() {
    let w = KillWorld::new().await;
    let runner = format!(
        "      type: {}\n      delete: false\n",
        egret_workflow::scripts::DOCKER_RUNNER
    );
    let ex = w.start_sleeper("kept-forced", Some(&runner)).await;
    let first = KillSpy::new();
    let worker = spawn_worker(
        &w.pool,
        first.clone(),
        live_timing(std::time::Duration::from_secs(3600)),
    );
    let (run, _attempt, name) = w.wait_for_running_container(ex).await;
    egret_workflow::worker::kill_execution(&w.pool, w.ws, ex, true)
        .await
        .expect("kill");
    worker.abort();
    let _ = worker.await;
    let reap_after = std::time::Duration::from_secs(2);
    let reap_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let reaped = loop {
        let n = egret_workflow::worker::reap(&w.pool, reap_after)
            .await
            .expect("reap");
        if n != 0 || std::time::Instant::now() >= reap_deadline {
            break n;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    sqlx::query("UPDATE workflow.executions SET source = 'tasks: [' WHERE id = $1")
        .bind(ex)
        .execute(&w.pool)
        .await
        .expect("corrupt the source");
    let second = KillSpy::new();
    egret_workflow::worker::tick_with(&w.pool, 8, &*second, live_timing(KILL_POLL))
        .await
        .expect("the second worker's tick");
    let run_after_close = w.run_state(run).await;
    let execution_after_close = w.execution_state(ex).await;
    let running_after_close = container_running(&name);
    let hour = Some(std::time::Duration::from_secs(3600));
    let removed = sweep_this_world(&w, hour).await;
    let (running_after_sweep, exists_after_sweep) =
        (container_running(&name), container_exists(&name));
    // Capture, remove, THEN assert (see `a_killed_delete_false_container_is_stopped_and_kept`).
    force_remove(&name);

    assert_eq!(reaped, 1, "the dead worker's KILLING lease is reaped");
    assert_eq!(run_after_close, ("KILLED".to_string(), None));
    assert_eq!(execution_after_close, "KILLED");
    assert!(
        second.cancels().is_empty(),
        "the premise: no handler could be built, so nothing was cancelled: {:?}",
        second.cancels()
    );
    assert!(
        running_after_close,
        "the premise: {name} still runs after its run was closed by force"
    );
    assert_eq!(
        removed, 0,
        "inside its retention a kept container is not removed"
    );
    assert!(
        !running_after_sweep,
        "{name} still runs after the sweep: a kept container of a terminal run is stopped"
    );
    assert!(
        exists_after_sweep,
        "{name} was removed: the sweep's stop keeps it until its retention"
    );
}

/// **Spec §8 and §4.3 (live): a kill survives the worker dying.** The first
/// worker runs the container and is aborted right after the kill is written,
/// before its kill poll (set to an hour) or its next renewal (20 s) can see
/// it -- and aborting a tokio task does not stop a container, so it keeps
/// running. The reaper (with a two-second `working_timeout`) frees the
/// lease; a second worker claims the `KILLING` run, never runs its handler,
/// cancels the attempt the first worker started, records `KILLED` and
/// releases, and the container is gone.
async fn a_kill_survives_the_worker_dying() {
    let w = KillWorld::new().await;
    let ex = w.start_sleeper("kill-dies", None).await;
    let first = KillSpy::new();
    let worker = spawn_worker(
        &w.pool,
        first.clone(),
        live_timing(std::time::Duration::from_secs(3600)),
    );
    let (run, attempt, name) = w.wait_for_running_container(ex).await;

    let outcome = egret_workflow::worker::kill_execution(&w.pool, w.ws, ex, true)
        .await
        .expect("kill");
    worker.abort();
    let aborted = worker.await;
    assert!(
        aborted.as_ref().is_err_and(|e| e.is_cancelled()),
        "the first worker was aborted inside its handler, not finished: {aborted:?}"
    );
    let died_at = std::time::Instant::now();
    assert!(
        matches!(outcome, egret_workflow::worker::KillOutcome::Killing),
        "{outcome:?}"
    );
    assert!(
        first.cancels().is_empty(),
        "the first worker never reached the cancel: {:?}",
        first.cancels()
    );
    let (state, lease) = w.run_state(run).await;
    assert_eq!(state, "KILLING", "the kill is written and not finished");
    assert!(lease.is_some(), "still under the dead worker's lease");
    // Aborting the task dropped the handler's `docker start --attach`; the
    // container does not care.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(
        container_running(&name),
        "{name} must still be running with its worker dead"
    );

    // The lease expires: the reaper's `working_timeout` is two seconds here.
    // Polled through `reap` itself, so the only clock is the database's:
    // the lease's `claimed_at` and the reaper's `now()` are both its own.
    let reap_after = std::time::Duration::from_secs(2);
    let reap_deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let reaped = loop {
        let n = egret_workflow::worker::reap(&w.pool, reap_after)
            .await
            .expect("reap");
        if n != 0 || std::time::Instant::now() >= reap_deadline {
            break n;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!(
        reaped, 1,
        "the reaper frees the dead worker's KILLING lease within 15s"
    );
    assert_eq!(w.run_state(run).await, ("KILLING".to_string(), None));
    assert!(container_running(&name), "{name} still runs after the reap");

    let second = KillSpy::new();
    let started = std::time::Instant::now();
    let done = egret_workflow::worker::tick_with(&w.pool, 8, &*second, live_timing(KILL_POLL))
        .await
        .expect("the second worker's tick");
    eprintln!(
        "    kill-dies: the second worker finished the kill in {:?} ({:?} after the first died)",
        started.elapsed(),
        died_at.elapsed()
    );
    assert_eq!(done, 1, "the kill is the second worker's one commit");
    assert!(
        second.ran().is_empty(),
        "a KILLING claim never runs its handler: {:?}",
        second.ran()
    );
    assert_eq!(
        w.sleeper(ex).await,
        (run, attempt),
        "no attempt was opened by the kill"
    );
    assert_eq!(w.run_state(run).await, ("KILLED".to_string(), None));
    assert_eq!(w.execution_state(ex).await, "KILLED");
    assert!(
        !container_running(&name),
        "{name} is still running after the second worker's kill"
    );
    assert!(
        !container_exists(&name),
        "{name} remains after the second worker's kill"
    );
    assert_eq!(
        second.cancels(),
        vec![(run, attempt)],
        "the second worker cancelled the attempt the first one started"
    );
}

/// `docker logs` of one container, stdout and stderr together.
fn container_logs(name: &str) -> String {
    let out = std::process::Command::new("docker")
        .args(["logs", name])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker logs");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// The value of `label` on container `name`.
fn container_label(name: &str, label: &str) -> String {
    let out = std::process::Command::new("docker")
        .args([
            "inspect",
            "--format",
            &format!("{{{{index .Config.Labels \"{label}\"}}}}"),
            name,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker inspect");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Runs the `WaitFor` flow of the D12 live cases to its end: the body echoes
/// `{{ taskrun.id }}` with `delete: {delete}`, and runs twice
/// (`maxIterations: 1`). Returns the execution and its end state.
async fn run_a_two_iteration_wait_for(
    w: &KillWorld,
    flow: &str,
    delete: bool,
    reg: &KillSpy,
) -> (Uuid, String) {
    let source = format!(
        "id: {flow}\nnamespace: {NS}\ntasks:\n\
         \x20 - id: until\n    type: io.kestra.plugin.core.flow.WaitFor\n    condition: \"false\"\n    \
         checkFrequency:\n      maxIterations: 1\n      interval: PT0S\n    failOnMaxReached: false\n    \
         tasks:\n\
         \x20     - id: echo\n        type: {}\n        containerImage: {SHELL_IMAGE}\n        \
         commands:\n          - echo \"id={{{{ taskrun.id }}}}\"\n        \
         taskRunner:\n          type: {}\n          delete: {delete}\n",
        egret_workflow::scripts::SHELL_COMMANDS,
        egret_workflow::scripts::DOCKER_RUNNER,
    );
    let ex = egret_workflow::worker::start_execution(
        &w.pool,
        w.ws,
        None,
        &source,
        serde_json::json!({}),
    )
    .await
    .unwrap_or_else(|e| panic!("start: {e}\n{source}"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let terminal = ["SUCCESS", "WARNING", "FAILED", "KILLED", "CANCELLED"];
    let end = loop {
        egret_workflow::worker::tick_with(&w.pool, 1, reg, live_timing(KILL_POLL))
            .await
            .expect("tick");
        let state = w.execution_state(ex).await;
        if terminal.contains(&state.as_str()) {
            break state;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "execution {ex} not terminal within 120s: {state}"
        );
    };
    (ex, end)
}

/// **Debt D12 (M7), live: each `WaitFor` iteration runs its `delete: false`
/// body in a container of its own.** The body echoes `{{ taskrun.id }}`; with
/// `maxIterations: 1` the body runs twice (the first pass and one restart, as
/// Kestra's golden for `valids/waitfor-max-iterations` counts them).
///
/// Before D12 the restarted body kept its task-run id and restarted its
/// attempts at 1, so its container name `egret-run-{run}-{attempt}` repeated
/// and `find` took the first iteration's EXITED container as `Started`: the
/// second iteration re-attached to it instead of running (spec §2.1's
/// consequence). Now: two kept containers, two names, two ids, each echoed id
/// the container's own `egret.io/taskrun-id` label.
///
/// Debt D15: once the execution is over, the superseded (first) iteration's
/// kept container, whose run id no row holds, gets the same retention
/// deadline as the last one's: kept inside one hour, removed at zero.
///
/// Every observation is captured before the case removes its containers;
/// `KillWorld`'s `Drop` is the second net.
async fn a_loop_until_body_with_delete_false_runs_a_new_container_each_iteration() {
    let w = KillWorld::new().await;
    let reg = KillSpy::new();
    let (ex, end) = run_a_two_iteration_wait_for(&w, "m7-kept", false, &reg).await;
    let mut names = containers_of_workspace(w.ws);
    names.sort();
    let seen: Vec<(String, String, String)> = names
        .iter()
        .map(|n| {
            (
                n.clone(),
                container_label(n, "egret.io/taskrun-id"),
                container_logs(n),
            )
        })
        .collect();
    let row_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'echo'",
    )
    .bind(ex)
    .fetch_one(&w.pool)
    .await
    .expect("read the body run");
    // Debt D15: the first iteration's run id has no row any more, but its
    // execution is over, so its kept container gets the same deadline as the
    // last one's: inside a one-hour retention both stay, and a zero retention
    // (both are due) removes both.
    let hour = Some(std::time::Duration::from_secs(3600));
    let swept_in_hour = sweep_this_world(&w, hour).await;
    let left_in_hour = containers_of_workspace(w.ws).len();
    let swept = sweep_this_world(&w, Some(std::time::Duration::ZERO)).await;
    let left = containers_of_workspace(w.ws);
    eprintln!(
        "    m7: end {end}; ran {:?}; containers {seen:?}; row id {row_id}; \
         a one-hour sweep removed {swept_in_hour}; a zero-retention sweep removed {swept}, \
         left {left:?}",
        reg.ran()
    );
    for n in &names {
        force_remove(n);
    }

    assert_eq!(end, "SUCCESS");
    let ran = reg.ran();
    assert_eq!(ran.len(), 2, "the body ran once per iteration: {ran:?}");
    assert_ne!(ran[0].0, ran[1].0, "each iteration has its own run id");
    assert_eq!(
        seen.len(),
        2,
        "two kept containers, one per iteration: {seen:?}"
    );
    assert_ne!(seen[0].0, seen[1].0);
    for (name, label, logs) in &seen {
        assert!(
            logs.contains(&format!("id={label}")),
            "{name} echoed its own task-run id {label}: {logs:?}"
        );
    }
    assert!(
        seen.iter()
            .any(|(_, label, _)| *label == row_id.to_string()),
        "the row holds the last iteration's id {row_id}: {seen:?}"
    );
    assert_eq!(
        (swept_in_hour, left_in_hour),
        (0, 2),
        "both kept containers are inside a one-hour deadline"
    );
    assert_eq!(
        swept, 2,
        "a zero retention removes the superseded iteration's kept container too (D15): \
         left {left:?}"
    );
    assert!(left.is_empty(), "left {left:?}");
}

/// **PR-2 final review I1, live: a superseded iteration's `delete: true`
/// container whose release was lost is removed by the sweep at once.** The
/// spy loses every `release` (egret died between the commit and the release,
/// or `docker rm` failed and was only logged), so both iterations'
/// containers outlive the execution. D12 renamed the first iteration's row,
/// so its run id has no row; its execution is this database's and over.
/// One sweep with a one-hour retention removes both containers, as it does a
/// terminal run's not-kept one: before the fix it removed only the last
/// iteration's and left the superseded one for ever.
async fn a_superseded_iterations_delete_true_container_is_swept_at_once() {
    let w = KillWorld::new().await;
    let reg = KillSpy::losing_releases();
    let (ex, end) = run_a_two_iteration_wait_for(&w, "m7-lost", true, &reg).await;
    let mut names = containers_of_workspace(w.ws);
    names.sort();
    let labels: Vec<String> = names
        .iter()
        .map(|n| container_label(n, "egret.io/taskrun-id"))
        .collect();
    let row_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'echo'",
    )
    .bind(ex)
    .fetch_one(&w.pool)
    .await
    .expect("read the body run");
    let swept = sweep_this_world(&w, Some(std::time::Duration::from_secs(3600))).await;
    let left = containers_of_workspace(w.ws);
    eprintln!(
        "    i1: end {end}; containers {names:?}; labels {labels:?}; row id {row_id}; \
         a one-hour sweep removed {swept}, left {left:?}"
    );
    for n in &names {
        force_remove(n);
    }

    assert_eq!(end, "SUCCESS");
    assert_eq!(
        names.len(),
        2,
        "the lost releases leave both iterations' containers: {names:?}"
    );
    assert!(
        labels.iter().any(|l| *l != row_id.to_string()),
        "one container is the superseded iteration's, whose id no row holds: \
         {labels:?} vs {row_id}"
    );
    assert_eq!(
        swept, 2,
        "not kept: the terminal run's AND the superseded run's container go at once; \
         left {left:?}"
    );
    assert!(left.is_empty(), "left {left:?}");
}

type Case = fn() -> Pin<Box<dyn Future<Output = ()> + Send>>;

/// **A dbt `script.container` step runs with no network** and leaves no container behind.
async fn a_script_step_runs_without_network() {
    use egret_config::{PluginConfiguration, PluginConfigurationValues, PluginConfigurations};
    use egret_dbt_api::ports::{ScriptRun, ScriptRunPort};
    let runner = egret_workflow::script_step::ScriptStepRunner::new(
        Arc::new(DockerRunner::new()),
        RunnerKind::Docker,
        Arc::new(FixedFeatureState(true)),
        PluginConfigurations(vec![PluginConfiguration {
            r#type: RunnerKind::Docker.fqcn().to_string(),
            values: PluginConfigurationValues {
                allowed_images: Some(vec![SHELL_IMAGE.into()]),
                allowed_types: None,
            },
        }]),
    );
    let workspace = Uuid::new_v4();
    let got = runner
        .run(&ScriptRun {
            workspace,
            run: Uuid::new_v4(),
            step_id: "load".into(),
            attempt: 1,
            image: SHELL_IMAGE.into(),
            commands: vec![
                "echo \"interfaces: $(ls /sys/class/net | tr '\\n' ' ')\"".into(),
                "if wget -T 3 -q -O /dev/null http://1.1.1.1; then echo reached; else echo blocked; fi"
                    .into(),
            ],
            env: Default::default(),
            secret_env: Default::default(),
        })
        .await
        .expect("the step runs");
    assert_eq!(got.exit_code, 0);
    // The kernel may put its own tunnel devices (`tunl0`) in every namespace;
    // a container on a network gets an `eth` one.
    let interfaces = got
        .log_tail
        .lines()
        .find_map(|l| l.strip_prefix("interfaces:"))
        .expect("the step lists its interfaces");
    assert!(
        interfaces.split_whitespace().any(|i| i == "lo")
            && !interfaces.split_whitespace().any(|i| i.starts_with("eth")),
        "{}",
        got.log_tail
    );
    assert!(
        got.log_tail.lines().any(|l| l == "blocked"),
        "{}",
        got.log_tail
    );
    let left = std::process::Command::new("docker")
        .args(["ps", "-aq", "--filter"])
        .arg(format!("label=egret.io/workspace-id={workspace}"))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("docker ps");
    assert!(left.status.success() && left.stdout.is_empty(), "{left:?}");
}

macro_rules! case {
    ($f:ident) => {
        (stringify!($f), (|| Box::pin($f())) as Case)
    };
}

/// The cases that need a daemon, in one list so the gate decides once.
fn daemon_cases() -> Vec<(&'static str, Case)> {
    vec![
        case!(a_container_runs_and_both_of_its_streams_reach_the_sink),
        case!(a_stored_input_file_streams_into_the_container),
        case!(a_staged_input_file_can_be_zipped_by_python),
        case!(a_missing_stored_object_fails_the_task_and_the_container_never_starts),
        case!(a_directory_named_as_an_output_file_does_not_wedge_the_worker),
        case!(a_dropped_future_leaves_the_container_running_and_cancel_is_what_stops_it),
        case!(docker_cancel_with_grace_lets_a_sigterm_trap_run),
        case!(docker_cancel_returns_only_after_the_container_stopped),
        case!(a_flood_of_output_markers_is_refused_rather_than_stored),
        case!(a_non_zero_exit_fails_the_task_and_set_e_stops_at_the_first_failure),
        case!(a_parent_and_a_child_declared_together_never_wedges_the_run),
        case!(a_path_that_escapes_the_working_directory_is_refused_by_the_runner),
        case!(a_new_holder_re_attaches_to_the_attempts_container_instead_of_starting_another),
        case!(a_symlinked_output_file_cannot_read_the_worker_hosts_files),
        case!(an_image_that_does_not_exist_fails_the_task_rather_than_the_worker),
        case!(output_files_follow_kestra_literal_missing_and_glob),
        case!(a_recursive_glob_collects_nested_output_files),
        case!(an_output_file_over_the_cap_fails_the_task_rather_than_being_truncated),
        case!(an_output_marker_printed_by_the_container_becomes_task_outputs),
        case!(python_runs_the_authors_script_and_its_numbers_come_from_cpython),
        case!(the_runner_refuses_an_empty_image_with_the_artifacts_own_message),
        case!(output_files_are_uris_streamed_out_and_read_back_byte_identical),
        case!(a_reattached_container_is_collected_under_the_same_uris),
        case!(namespace_files_are_staged_into_the_container_as_the_artifact_does),
        case!(kill_stops_a_running_container),
        case!(a_killed_delete_false_container_is_stopped_and_kept),
        case!(a_kept_container_is_swept_after_its_deadline),
        case!(a_force_closed_kept_container_is_stopped_by_the_sweep),
        case!(a_kill_survives_the_worker_dying),
        case!(a_loop_until_body_with_delete_false_runs_a_new_container_each_iteration),
        case!(a_superseded_iterations_delete_true_container_is_swept_at_once),
        case!(a_script_step_runs_without_network),
    ]
}

/// libtest's line format, by hand, so a skip can report `ignored` — which
/// libtest has no stable way to do at run time. See this module's doc.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter = args.iter().find(|a| !a.starts_with('-')).cloned();
    let matches = |name: &str| filter.as_ref().is_none_or(|f| name.contains(f.as_str()));

    let gate_name = "the_docker_gate_fails_rather_than_skipping_and_the_opt_out_must_be_typed";
    let cases = daemon_cases();
    // nextest asks a test binary for its tests (`--list --format terse`, then once more with
    // `--ignored`) and runs each in its own process (`<name> --exact`); this hand-rolled `main`
    // has to answer in libtest's format. Cases here are never `#[ignore]`d: they report
    // themselves ignored at run time.
    if args.iter().any(|a| a == "--list") {
        if !args.iter().any(|a| a == "--ignored") {
            for (n, _) in &cases {
                println!("{n}: test");
            }
            println!("{gate_name}: test");
        }
        return;
    }

    let total = cases.len() + 1;
    let selected: Vec<&(&str, Case)> = cases.iter().filter(|(n, _)| matches(n)).collect();
    let run_gate = matches(gate_name);
    let filtered_out = total - selected.len() - usize::from(run_gate);

    let missing: Vec<&str> = [SHELL_IMAGE, PYTHON_IMAGE]
        .into_iter()
        .filter(|i| !image_present(i))
        .collect();
    let verdict = docker_verdict(
        daemon_answers(),
        &missing,
        std::env::var_os(ALLOW_DOCKER_SKIP).is_some(),
    );

    let started = std::time::Instant::now();
    println!("\nrunning {} tests", selected.len() + usize::from(run_gate));

    let (mut passed, mut ignored) = (0usize, 0usize);
    let mut failures: Vec<String> = Vec::new();

    if run_gate {
        // The one case that needs nothing, so it runs whatever the verdict is.
        match std::panic::catch_unwind(
            the_docker_gate_fails_rather_than_skipping_and_the_opt_out_must_be_typed,
        ) {
            Ok(()) => {
                println!("test {gate_name} ... ok");
                passed += 1;
            }
            Err(_) => {
                println!("test {gate_name} ... FAILED");
                failures.push(gate_name.to_string());
            }
        }
    }

    match &verdict {
        Err(why) => {
            eprintln!("\n{why}\n");
            for (name, _) in &selected {
                println!("test {name} ... FAILED");
                failures.push((*name).to_string());
            }
        }
        Ok(false) => {
            eprintln!(
                "skipping: {ALLOW_DOCKER_SKIP} was typed, so {} tests did not run and are \
                 reported IGNORED rather than passed",
                selected.len()
            );
            for (name, _) in &selected {
                println!("test {name} ... ignored");
                ignored += 1;
            }
        }
        Ok(true) => {
            let rt = tokio::runtime::Runtime::new().expect("a tokio runtime");
            for (name, case) in &selected {
                let outcome = rt.block_on(async { tokio::spawn(case()).await });
                match outcome {
                    Ok(()) => {
                        println!("test {name} ... ok");
                        passed += 1;
                    }
                    Err(_) => {
                        println!("test {name} ... FAILED");
                        failures.push((*name).to_string());
                    }
                }
            }
            remove_this_suites_containers();
        }
    }

    if !failures.is_empty() {
        println!("\nfailures:\n");
        for f in &failures {
            println!("    {f}");
        }
    }
    println!(
        "\ntest result: {}. {passed} passed; {} failed; {ignored} ignored; 0 measured; \
         {filtered_out} filtered out; finished in {:.2}s\n",
        if failures.is_empty() { "ok" } else { "FAILED" },
        failures.len(),
        started.elapsed().as_secs_f64()
    );
    if !failures.is_empty() {
        std::process::exit(101);
    }
}
