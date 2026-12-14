//! The JVM half of the Ranger differential: drives `tests/ranger` (Maven +
//! the real Ranger jars) and asserts the surefire summary. Shared by the
//! differential binary and the OPA-vs-Ranger differential.
//!
//! **Maven runs once per Ranger version per test binary.** The first ask at a version runs
//! `mvn test` (no `-q`) in `tests/ranger`: it compiles, runs the hand-written anchors and every
//! other surefire class, and `EgretCaseRunner.writeClasspath` leaves the resolved test classpath
//! in a file. Every later ask runs `org.junit.runner.JUnitCore EgretCaseRunner` straight on the
//! JVM with that classpath: no Maven, no compile, no second `target/` writer, so the asks run
//! side by side (at most [`MAX_JVMS`] at once) instead of one `mvn test` after the other.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};

use serde_json::Value;

/// How many case-runner JVMs run at once. Each loads the Ranger plugin and a few thousand
/// policies, so this bounds memory rather than CPU.
const MAX_JVMS: usize = 8;

/// A bigger ask is cut into runs of this many cases, one JVM each: the cases are independent
/// (each carries its own policies), and one 8000-case ask would otherwise be the whole
/// binary's critical path.
const CHUNK: usize = 1000;

pub fn ranger_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/ranger"))
}

/// Maven rewrites `tests/ranger/target` (it recompiles when it sees fit), so while it runs no
/// case-runner JVM may be loading classes from there: Maven holds this for writing, every JVM for
/// reading.
static TARGET: RwLock<()> = RwLock::new(());

/// A counting semaphore (std has none).
struct Slots(Mutex<usize>, Condvar);

impl Slots {
    fn take(&self) -> Slot<'_> {
        let mut free = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while *free == 0 {
            free = self.1.wait(free).unwrap_or_else(|e| e.into_inner());
        }
        *free -= 1;
        Slot(self)
    }
}

struct Slot<'a>(&'a Slots);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *(self.0).0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        (self.0).1.notify_one();
    }
}

/// A per-run scratch directory removed when the ask finishes successfully; a panicking test
/// keeps it and prints the path so its JVM logs can be inspected.
struct Scratch(PathBuf);

impl Scratch {
    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "keeping ranger scratch directory for debugging: {}",
                self.0.display()
            );
            return;
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The scratch directory of this process: the pid is in the name because several agents share
/// one temp directory and an unprefixed name is another run's file.
fn scratch(ranger_version: &str, tag: &str) -> Scratch {
    // The counter keeps two asks with the same version and tag (the corpus is asked once per
    // service type) out of each other's files now that they run side by side.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let work = std::env::temp_dir().join(format!(
        "egret-ranger-diff-{ranger_version}-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&work).expect("create work dir");
    Scratch(work)
}

/// Run `mvn test` at `ranger_version` once for this process and return the test classpath.
///
/// Holds the lock for the whole run: two Mavens compiling into the same `target/` race each
/// other, and the asks of every other version wait for this one anyway.
fn classpath(ranger_version: &str) -> Arc<String> {
    static READY: OnceLock<Mutex<HashMap<String, Arc<String>>>> = OnceLock::new();
    let mut ready = READY
        .get_or_init(Default::default)
        .lock()
        // A poisoned lock only means another test panicked, which that test already reports.
        .unwrap_or_else(|e| e.into_inner());
    if let Some(cp) = ready.get(ranger_version) {
        return cp.clone();
    }
    let _writing = TARGET.write().unwrap_or_else(|e| e.into_inner());
    let dir = ranger_dir();
    let work = scratch(ranger_version, "mvn");
    let cp_path = work.join("classpath.txt");
    let _ = std::fs::remove_file(&cp_path);
    // No `-q`: the per-class surefire summary this asserts on is logged at INFO, and `-q`
    // suppresses it.
    let out = Command::new("mvn")
        .args([
            "test".to_string(),
            format!("-Dranger.version={ranger_version}"),
            format!("-Degret.classpath={}", cp_path.display()),
        ])
        .current_dir(&dir)
        .output()
        .expect("run mvn");
    let log = String::from_utf8_lossy(&out.stdout).into_owned()
        + "\n--- stderr ---\n"
        + &String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "mvn failed at ranger {ranger_version} (this run also executes the seven hand-written \
         anchor tests, so a failure here may be one of those):\n{log}"
    );
    // A green exit is not evidence the anchors ran; see this function's docs.
    assert!(
        log.lines().any(|l| l.contains("EgretRangerEnforcementTest")
            && l.contains("Tests run: 7, Failures: 0, Errors: 0, Skipped: 0")),
        "mvn exited 0 at ranger {ranger_version} but no line said `Tests run: 7, Failures: 0, \
         Errors: 0, Skipped: 0 ... in EgretRangerEnforcementTest`. The seven hand-written anchors \
         did NOT run, so this harness is asserting agreement and nothing else — check \
         `tests/ranger/pom.xml`'s surefire <includes>.\n{log}"
    );
    let cp = std::fs::read_to_string(&cp_path).unwrap_or_else(|e| {
        panic!(
            "mvn ran at ranger {ranger_version} but EgretCaseRunner.writeClasspath left no \
             classpath at {}: {e}\n{log}",
            cp_path.display()
        )
    });
    assert!(!cp.trim().is_empty(), "the classpath file is empty\n{log}");
    let cp = Arc::new(cp);
    ready.insert(ranger_version.to_string(), cp.clone());
    cp
}

/// [`ask_ranger`] over already-serialised cases (SP4d-4 Task 1), for a request
/// [`Case::to_json`] cannot express — `resourceMatchingScope`, and the `_any`
/// pseudo access type this crate refuses. Every assertion `ask_ranger` makes
/// lives here, so both paths carry them.
pub fn ask_ranger_json(payload: Vec<Value>, ranger_version: &str, tag: &str) -> Vec<Value> {
    let classpath = classpath(ranger_version);
    let sent = payload.len();
    let service_type = payload
        .first()
        .and_then(|c| c.get("serviceType"))
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string();
    eprintln!("differential: {sent} {tag} cases at ranger {ranger_version} ({service_type})");

    let chunks: Vec<&[Value]> = payload.chunks(CHUNK).collect();
    let verdicts: Vec<Value> = std::thread::scope(|scope| {
        let runs: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let classpath = classpath.clone();
                scope.spawn(move || run_jvm(&classpath, chunk, ranger_version, tag))
            })
            .collect();
        // The chunks come back in the order they went out.
        runs.into_iter()
            .flat_map(|run| run.join().expect("a case-runner thread panicked"))
            .collect()
    });
    assert_eq!(
        verdicts.len(),
        sent,
        "ranger {ranger_version} answered {} of {} cases",
        verdicts.len(),
        sent
    );
    verdicts
}

/// One `JUnitCore EgretCaseRunner` JVM over `cases`, with the same assertions a Maven run made.
fn run_jvm(classpath: &str, cases: &[Value], ranger_version: &str, tag: &str) -> Vec<Value> {
    let work = scratch(ranger_version, tag);
    let cases_path = work.join("cases.json");
    let verdicts_path = work.join("verdicts.json");
    // A stale verdicts file from an earlier run would be read as this run's
    // answer if the JVM failed to write one.
    let _ = std::fs::remove_file(&verdicts_path);
    std::fs::write(
        &cases_path,
        serde_json::to_vec(cases).expect("serialise cases"),
    )
    .expect("write cases.json");

    static SLOTS: OnceLock<Slots> = OnceLock::new();
    let slots = SLOTS.get_or_init(|| Slots(Mutex::new(MAX_JVMS), Condvar::new()));
    let _slot = slots.take();
    let _reading = TARGET.read().unwrap_or_else(|e| e.into_inner());
    let out = Command::new("java")
        // Serial GC: several JVMs run at once, and each would otherwise start a GC thread per core.
        .arg("-XX:+UseSerialGC")
        .arg("-cp")
        .arg(classpath)
        .arg(format!("-Degret.cases={}", cases_path.display()))
        .arg(format!("-Degret.verdicts={}", verdicts_path.display()))
        .args(["org.junit.runner.JUnitCore", "EgretCaseRunner"])
        .current_dir(ranger_dir())
        .output()
        .expect("run java");
    let log = String::from_utf8_lossy(&out.stdout).into_owned()
        + "\n--- stderr ---\n"
        + &String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the case runner failed at ranger {ranger_version} ({tag}, cases at {}):\n{log}",
        cases_path.display()
    );
    // JUnitCore also exits 0 when `runGeneratedCases` was skipped by its `Assume`; the runner's
    // own line proves it ran and wrote its verdicts.
    assert!(
        log.lines()
            .any(|l| l.contains("egret: wrote ") && l.contains(" verdicts to ")),
        "the case runner exited 0 at ranger {ranger_version} but never said it wrote verdicts, so \
         `EgretCaseRunner.runGeneratedCases` did not run:\n{log}"
    );

    let verdicts: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&verdicts_path).expect("read verdicts.json"))
            .expect("parse verdicts.json");
    assert_eq!(
        verdicts.len(),
        cases.len(),
        "ranger {ranger_version} answered {} of {} cases ({tag})",
        verdicts.len(),
        cases.len()
    );
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_dir_is_removed_on_drop() {
        let work = scratch("test", "drop");
        let path = work.0.clone();
        assert!(path.is_dir());
        drop(work);
        assert!(
            !path.exists(),
            "scratch dir left behind: {}",
            path.display()
        );
    }

    #[test]
    fn scratch_dir_is_kept_on_panic() {
        let mut kept = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let work = scratch("test", "panic");
            kept = Some(work.0.clone());
            panic!("boom");
        }));
        assert!(result.is_err());
        let path = kept.expect("path recorded before panic");
        assert!(
            path.is_dir(),
            "scratch dir should be kept for debugging: {}",
            path.display()
        );
        let _ = std::fs::remove_dir_all(path);
    }
}
