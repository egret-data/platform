//! The `WorkingDirectory` block's own work, and its children's snapshots
//! (spec §4.3, §5.1–§5.4).
//!
//! A block has two claims that no handler runs: **prepare** (`PREPARING`,
//! before the first child) and **finish** (`FINISHING`, after the last one,
//! whatever a child did). The worker completes them in
//! `claim::run_block_claim`, through the same lease, fence and settle a leaf
//! uses, and the functions here are the work inside that lease.
//!
//! Every failure here is the block's: [`run_claim`] returns
//! [`BlockDone::Failed`] rather than an `Err`, so a block never sits in
//! `PREPARING` for want of a completed claim (V3 and the no-silent-stall rule).

use std::collections::BTreeMap;
use std::future::Future;

use serde_json::Value;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;

use super::claim::Claimed;
use super::commands::{
    relative_problem, workingdir_output_problem, CollectTo, Naming, StoredInput, WORKING_DIR,
};
use super::handlers::script::{STORAGE_SCHEME, WORKING_DIR_VAR};
use super::WorkingDirCarry;
use crate::models::{Flow, TaskKind, WorkingDirectory};
use crate::runners::files::is_namespace_file_uri;
use crate::runners::{render_str, RenderContext};
use crate::storage::collect::collect_one;
use crate::storage::nsfiles::glob::{wildcard_match, PathMatcher};
use crate::storage::nsfiles::stage::{
    check_task_bytes, merge, resolve_ns_file, stage, NamespaceFilesSpec,
};
use crate::storage::transfer::{
    write_tar, write_tar_over, EntryKind, TarError, TarReader, TarSource,
};
use crate::storage::{FileStore, StoredFile};

/// The object a block's prepare claim writes: the directory the first child
/// starts from. Its name is under the block's prefix, so the finish claim's
/// discard removes it with the children's snapshots.
const PREPARE_OBJECT: &str = "prepare.tar";

/// The first entry of a cache archive: the instant it was saved, in nanoseconds
/// since the epoch, as decimal text. It is written first, is never restored into
/// a directory and is never matched by the cache's patterns (spec §5.4).
const CACHE_MARKER: &str = ".egret-cache-saved-at";

/// The object a block's cache is kept in (spec §5.4, §2.3):
/// `{prefix}{workspace}/{namespace as path}/_cache/{flow}/{task}/{sha-256 of the
/// task run value}.tar`. The key is the flow's and not the execution's, so each
/// run of one flow shares it. The value is the empty text when there is none.
pub(crate) fn cache_uri(
    store: &FileStore,
    workspace: uuid::Uuid,
    namespace: &str,
    flow: &str,
    task: &str,
    value: Option<&str>,
) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(value.unwrap_or_default().as_bytes());
    format!(
        "s3://{}/{}{}/{}/_cache/{}/{}/{}.tar",
        store.bucket,
        store.prefix,
        workspace.hyphenated(),
        crate::storage::uri::namespace_as_path(namespace),
        crate::storage::uri::slugify_str(flow),
        crate::storage::uri::slugify_str(task),
        hex::encode(digest),
    )
}

/// What a block's own claim produced, for `claim::run_block_claim` to commit.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum BlockDone {
    /// The prepare claim is done; `snapshot` is the pointer the first child
    /// starts from.
    Prepared { snapshot: String },
    /// The finish claim is done: the block's `outputs` (the `outputFiles` map,
    /// when any is declared) and the files it stored, to index under the block.
    Finished {
        outputs: Option<Value>,
        files: Vec<StoredFile>,
    },
    /// The claim could not be completed; the block fails with this reason.
    Failed(String),
    /// Kill Task 2 fix round 2 (the user's ruling of 2026-10-17): the finish
    /// claim of a `KILLING` block, run in DISCARD-ONLY mode. Its snapshots
    /// were deleted ([`discard`]); no `outputFiles` were collected, no cache
    /// was saved and no `outputs` are written. It completes the claim
    /// (`FINISHING` to `FINISHED`) and `executor::kill` then ends the block
    /// `KILLED`.
    Discarded,
}

/// The carry of a child of a `WorkingDirectory` block, or `Err` with the reason
/// it cannot start: a block that has run no prepare claim has no snapshot, and
/// a child on an empty directory would be a silent wrong answer (spec §5.2).
pub(crate) fn carry_of(
    c: &Claimed,
    flow: &Flow,
    render: &RenderContext,
) -> Result<Option<WorkingDirCarry>, String> {
    // End hooks D7: "inside the directory" is "in a block's `tasks:`". The
    // claim joins the block only while it is `PREPARED`, which is when its
    // `tasks` run; its `errors:`/`finally:` children run after the finish
    // claim (`FINISHED`), get no `block_id`, and so no snapshot. Both
    // directions fail closed: a `tasks` child with no block is refused here,
    // and a child with a block that is not in its `tasks` is refused below.
    let Some(block) = c.block_id else {
        if parent_block_of(flow, &c.task_id).is_some() {
            return Err(format!(
                "corrupt: {} is a child of a WorkingDirectory whose directory is not open \
                 (the block is not prepared)",
                c.task_id
            ));
        }
        return Ok(None);
    };
    let Some(start_from) = c.block_snapshot.clone() else {
        return Err(format!(
            "corrupt: the WorkingDirectory block of {} has no snapshot to start it from",
            c.task_id
        ));
    };
    let Some(store) = crate::storage::current() else {
        return Err(format!(
            "{} is a child of a WorkingDirectory, which needs internal storage for its \
             snapshots, and none is installed",
            c.task_id
        ));
    };
    // The block's declared outputs, rendered as the block does: a child checks
    // its own copy-out against them (spec §5.3, `check_child_outputs`).
    let Some(parent) = parent_block_of(flow, &c.task_id) else {
        return Err(format!(
            "corrupt: {} is a child of a WorkingDirectory that its flow does not declare",
            c.task_id
        ));
    };
    Ok(Some(WorkingDirCarry {
        start_from,
        carry_to: store.working_dir_uri(
            c.workspace_id,
            c.execution_id,
            block,
            &format!("{}.tar", c.id),
        ),
        cap: store.caps.max_task_bytes,
        outputs: rendered_outputs(render, parent)?,
    }))
}

/// The cache object of the block a claim belongs to, for the flow it runs.
fn cache_key_of(store: &FileStore, c: &Claimed, flow: &Flow) -> String {
    cache_uri(
        store,
        c.workspace_id,
        &flow.namespace,
        &flow.id,
        &c.task_id,
        c.value.as_deref(),
    )
}

/// Do the block's own claim named by `c.block_phase`. Never `Err`: whatever
/// goes wrong, the block is failed, and the failure is committed like any
/// outcome. `render` is the block run's own render context, the one a leaf of
/// the same flow renders with (spec §5.1).
pub(crate) async fn run_claim(pool: &PgPool, c: &Claimed, render: &RenderContext) -> BlockDone {
    let Some(store) = crate::storage::current() else {
        return BlockDone::Failed(format!(
            "the WorkingDirectory {} needs internal storage for its snapshots, and none is installed",
            c.task_id
        ));
    };
    match c.block_phase.as_deref() {
        Some("PREPARING") => match prepare(pool, &store, c, render).await {
            Ok(snapshot) => BlockDone::Prepared { snapshot },
            Err(reason) => BlockDone::Failed(reason),
        },
        Some("FINISHING") => match finish(pool, &store, c, render).await {
            Ok((outputs, files)) => BlockDone::Finished { outputs, files },
            Err(reason) => BlockDone::Failed(reason),
        },
        other => BlockDone::Failed(format!(
            "the WorkingDirectory {} was claimed in {other:?}, which is not a phase it runs",
            c.task_id
        )),
    }
}

/// The block's definition, found by its task id in the frozen flow source.
/// `None` when the flow has no such block, which is corruption.
fn block_of<'a>(flow: &'a Flow, id: &str) -> Option<&'a WorkingDirectory> {
    // End hooks A4 fix round (2026-10-27): the shared walk. This walked
    // `flow.tasks` alone, so a block in the flow's `errors:` or `finally:`
    // was refused as corrupt.
    match &crate::spec::path::find_task(flow, id)?.kind {
        TaskKind::WorkingDirectory(w) => Some(w),
        _ => None,
    }
}

/// Renders one string of the block with the block's render context, as a
/// script task's property renders: the same `render_str`, with `{{ workingDir }}`
/// bound to the directory a child sees.
fn render_with(cx: &RenderContext, what: &str, s: &str) -> Result<String, String> {
    let mut cx = cx.clone();
    cx.insert(WORKING_DIR_VAR, serde_json::json!(WORKING_DIR));
    render_str(s, &cx).map_err(|e| format!("{what} did not render: {e}"))
}

/// The prepare claim's work (spec §5.1, §5.2): the directory the first child
/// starts from, written as the block's first snapshot. Returns the object's
/// URI, which the block's pointer names. `Err` is the block's failure.
///
/// The order is Kestra's (`preExecuteTasks`): `namespaceFiles` first, then
/// the `inputFiles` that overwrite them (spec §2.2). `namespaceFiles` is
/// staged by the same [`stage`] a script task uses, with the flow's own
/// namespace as the default.
async fn prepare(
    pool: &PgPool,
    store: &FileStore,
    c: &Claimed,
    render: &RenderContext,
) -> Result<String, String> {
    let flow = crate::spec::parse(&c.source).map_err(|e| {
        format!(
            "the WorkingDirectory {} cannot be prepared: its flow does not parse: {}",
            c.task_id, e.message
        )
    })?;
    let Some(block) = block_of(&flow, &c.task_id) else {
        return Err(format!(
            "the WorkingDirectory {} is not a block of its flow",
            c.task_id
        ));
    };
    // The flow's own namespace: the default of `namespaceFiles`, and the one an
    // `inputFiles` namespace-file URI is read as (W9b spec §7).
    let own = render.files().and_then(|f| f.0.flow_namespace());
    let mut files: BTreeMap<String, StoredInput> = BTreeMap::new();
    if let Some(v) = &block.namespace_files {
        let spec = NamespaceFilesSpec::parse(v).map_err(|(path, message)| {
            if path.is_empty() {
                format!("namespaceFiles {message}")
            } else {
                format!("namespaceFiles.{path} {message}")
            }
        })?;
        let rendered = spec.render(|what, s| render_with(render, what, s))?;
        if rendered.enabled {
            let own = own.ok_or_else(|| {
                format!(
                    "namespace files cannot be staged for {}: this run is not a task run of \
                     a flow's execution, whose namespace they are read as",
                    c.task_id
                )
            })?;
            files = match stage(pool, store, c.workspace_id, own, &rendered).await {
                Ok(Ok(staged)) => {
                    for line in &staged.warnings {
                        tracing::warn!(task_id = %c.task_id, "{line}");
                    }
                    staged.files
                }
                Ok(Err(why)) => return Err(why),
                Err(e) => {
                    return Err(format!(
                        "the namespace files of {} could not be staged: {e}",
                        c.task_id
                    ))
                }
            };
        }
    }
    // `inputFiles` load after `namespaceFiles` and overwrite a namespace file
    // of their name, whatever `ifExists` says (spec §2.2, the W9b ruling).
    let (contents, input_stored) =
        input_files(pool, store, c, render, own, block.input_files.as_ref()).await?;
    let merged = merge(files, &contents, input_stored);
    check_task_bytes(&merged, store.caps.max_task_bytes)?;
    let uri = store.working_dir_uri(c.workspace_id, c.execution_id, c.id, PREPARE_OBJECT);
    // A live cache is restored first, and the files above are written over it
    // (spec §5.4, Kestra's preExecuteTasks order). A miss, or an expired cache,
    // starts from the files alone.
    let mut restored = false;
    if let Some(cache) = block.cache.as_ref().map(parse_cache).transpose()? {
        let key = cache_key_of(store, c, &flow);
        if live_cache(store, &key, cache.ttl).await? {
            restore_archive(store, &uri, &key, &contents, &merged)
                .await
                .map_err(|e| {
                    format!(
                        "the WorkingDirectory {} could not restore its cache: {e}",
                        c.task_id
                    )
                })?;
            restored = true;
        }
    }
    if !restored {
        write_archive(store, &uri, &contents, &merged)
            .await
            .map_err(|e| {
                format!(
                    "the WorkingDirectory {} could not write its snapshot: {e}",
                    c.task_id
                )
            })?;
    }
    Ok(uri)
}

/// The block's `inputFiles`, rendered and split as a script task's are (spec
/// §2.2, W9b Task 5): inline contents; a `kestra://` value, a file already in
/// internal storage, looked up through the run's render scope; and a
/// namespace-file URI, resolved by [`resolve_ns_file`]. A name with a problem,
/// or a value that cannot be read, is the block's failure.
async fn input_files(
    pool: &PgPool,
    store: &FileStore,
    c: &Claimed,
    render: &RenderContext,
    own: Option<&str>,
    declared: Option<&Value>,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, StoredInput>), String> {
    let mut contents = BTreeMap::new();
    let mut stored = BTreeMap::new();
    let Some(declared) = declared else {
        return Ok((contents, stored));
    };
    let Value::Object(map) = declared else {
        return Err(format!(
            "the WorkingDirectory {} declares inputFiles, which is not a map of name to value",
            c.task_id
        ));
    };
    for (name, value) in map {
        if let Some(problem) = relative_problem(name) {
            return Err(format!("inputFiles: {problem}"));
        }
        let Value::String(raw) = value else {
            return Err(format!(
                "inputFiles {name:?}: its value is not a string, which is what it must be"
            ));
        };
        let value = render_with(render, &format!("inputFiles {name:?}"), raw)?;
        if is_namespace_file_uri(&value) {
            let own = own.ok_or_else(|| {
                format!(
                    "inputFiles {name:?}: {value} is read as a namespace file, and this run is \
                     not a task run of a flow's execution"
                )
            })?;
            let mut conn = pool.acquire().await.map_err(|e| {
                format!(
                    "the namespace files of {} could not be read: {e}",
                    c.task_id
                )
            })?;
            match resolve_ns_file(&mut conn, store, c.workspace_id, own, &value).await {
                Ok(Ok(found)) => {
                    stored.insert(name.clone(), found.input);
                }
                Ok(Err(why)) => return Err(format!("inputFiles {name:?}: {why}")),
                Err(e) => {
                    return Err(format!(
                        "the namespace files of {} could not be read: {e}",
                        c.task_id
                    ))
                }
            }
        } else if value.starts_with(STORAGE_SCHEME) {
            let fail = |why: String| format!("inputFiles {name:?}: {why}");
            let scope = render.files().ok_or_else(|| {
                fail(format!(
                    "{value} cannot be read: this render has no file scope"
                ))
            })?;
            let meta = scope
                .0
                .lookup(&value)
                .map_err(|u| fail(u.message().to_string()))?;
            let object_uri = store
                .object_uri(c.workspace_id, &value)
                .map_err(|e| fail(e.to_string()))?;
            stored.insert(
                name.clone(),
                StoredInput {
                    uri: value.clone(),
                    object_uri,
                    size: meta.size,
                },
            );
        } else {
            contents.insert(name.clone(), value);
        }
    }
    Ok((contents, stored))
}

/// The entries of an archive: `contents` (inline) and `stored` (files in
/// storage). A name both hold takes the stored one, which is what [`merge`]
/// made the only survivor of a collision.
fn sources_of<'a>(
    contents: &'a BTreeMap<String, String>,
    stored: &'a BTreeMap<String, StoredInput>,
) -> BTreeMap<String, TarSource<'a>> {
    let mut sources: BTreeMap<String, TarSource<'a>> = contents
        .iter()
        .map(|(name, text)| (name.clone(), TarSource::Contents(text)))
        .collect();
    for (name, input) in stored {
        sources.insert(name.clone(), TarSource::Stored(input));
    }
    sources
}

/// Stream one archive into the store at `uri`: `build` writes it into the pipe
/// the store reads, so no archive is held whole (spec §4.4). A failed write
/// removes the object, so a half archive is never a pointer or a cache.
async fn stream_archive<F, Fut>(store: &FileStore, uri: &str, build: F) -> Result<(), String>
where
    F: FnOnce(tokio::io::DuplexStream) -> Fut,
    Fut: Future<Output = Result<(), TarError>>,
{
    let (writer, mut reader) = tokio::io::duplex(256 * 1024);
    // `reader` moves into the upload, so a failed upload closes the pipe and
    // the writer stops, rather than blocking on a full buffer.
    let upload = async move { store.store.put_stream(uri, &mut reader, None).await };
    let (written, stored) = tokio::join!(build(writer), upload);
    match (written, stored) {
        (Ok(()), Ok(_)) => Ok(()),
        (Err(e), _) => {
            let _ = store.store.delete(uri).await;
            Err(e.to_string())
        }
        (Ok(()), Err(e)) => {
            let _ = store.store.delete(uri).await;
            Err(e.to_string())
        }
    }
}

/// Write `contents` and `stored` as the directory's first archive at `uri`.
async fn write_archive(
    store: &FileStore,
    uri: &str,
    contents: &BTreeMap<String, String>,
    stored: &BTreeMap<String, StoredInput>,
) -> Result<(), String> {
    let sources = sources_of(contents, stored);
    stream_archive(store, uri, move |mut out| async move {
        write_tar(&mut out, &sources, Some(store)).await
    })
    .await
}

/// The matcher of a cache's patterns, which are relative to the working
/// directory. `PathMatcher` reads paths with their leading `/` (as namespace
/// files are), so each pattern gets one.
fn cache_matcher(patterns: &[String]) -> Result<PathMatcher, String> {
    let rooted: Vec<String> = patterns
        .iter()
        .map(|p| {
            if p.starts_with('/') {
                p.clone()
            } else {
                format!("/{p}")
            }
        })
        .collect();
    PathMatcher::new(&rooted, &[])
}

/// Whether the cache keeps `name`, a path relative to the working directory.
fn cache_keeps(matcher: &PathMatcher, name: &str) -> bool {
    matcher.matches_str(&format!("/{name}"))
}

/// The nanoseconds since the epoch: the clock of a cache's marker and TTL.
fn now_nanos() -> i128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0)
}

/// A block's `cache` (spec §2.3): the patterns of the files it keeps, and the
/// `ttl` after which a saved cache is expired (`None`: it never is).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CacheSpec {
    pub patterns: Vec<String>,
    pub ttl: Option<chrono::TimeDelta>,
}

/// The `cache` of a block, parsed and checked. Publish runs it too, so a cache
/// egret cannot keep is refused there, by name.
pub(crate) fn parse_cache(v: &Value) -> Result<CacheSpec, String> {
    let Value::Object(map) = v else {
        return Err("cache is not a map of `patterns` and `ttl`".to_string());
    };
    if let Some(k) = map
        .keys()
        .find(|k| k.as_str() != "patterns" && k.as_str() != "ttl")
    {
        return Err(format!("cache.{k} is not a property of `cache`"));
    }
    let patterns = match map.get("patterns") {
        Some(Value::Array(items)) if !items.is_empty() => items
            .iter()
            .map(|i| {
                i.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "cache.patterns: a pattern is not a string".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(
                "cache.patterns is required, and is a non-empty list of patterns".to_string(),
            )
        }
    };
    cache_matcher(&patterns).map_err(|e| format!("cache.patterns: {e}"))?;
    let ttl = match map.get("ttl") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(
            crate::trigger::duration::parse_duration(text)
                .map_err(|e| format!("cache.ttl {text:?}: {e}"))?,
        ),
        Some(_) => return Err("cache.ttl is not an ISO-8601 duration".to_string()),
    };
    Ok(CacheSpec { patterns, ttl })
}

/// Whether the cache at `key` is live (spec §2.3): present, and saved less than
/// its `ttl` ago. A cache that is expired, or has no marker, is deleted on read
/// and reported absent.
async fn live_cache(
    store: &FileStore,
    key: &str,
    ttl: Option<chrono::TimeDelta>,
) -> Result<bool, String> {
    match store.store.head(key).await {
        Ok(None) => return Ok(false),
        Ok(Some(_)) => {}
        Err(e) => return Err(format!("the cache {key} could not be read: {e}")),
    }
    let mut src = store
        .store
        .get_stream(key)
        .await
        .map_err(|e| format!("the cache {key} could not be read: {e}"))?;
    let mut reader = TarReader::new(&mut src);
    let saved: Option<i128> = match reader.next_entry().await {
        Ok(Some(entry)) if entry.name == CACHE_MARKER && entry.kind == EntryKind::File => {
            let mut text = String::new();
            reader
                .body()
                .read_to_string(&mut text)
                .await
                .ok()
                .and_then(|_| text.trim().parse::<i128>().ok())
        }
        _ => None,
    };
    let live = match (saved, ttl) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(saved), Some(ttl)) => {
            let age = now_nanos() - saved;
            let ttl_nanos = i128::from(ttl.num_seconds()) * 1_000_000_000;
            age < ttl_nanos
        }
    };
    if !live {
        let _ = store.store.delete(key).await;
    }
    Ok(live)
}

/// The files of the archive at `uri` that `keep` accepts, by name, each with
/// its size and the SHA-256 of its contents.
async fn digests_of(
    store: &FileStore,
    uri: &str,
    keep: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, (u64, String)>, String> {
    use sha2::{Digest, Sha256};
    let unread = |e: &dyn std::fmt::Display| format!("{uri} could not be read: {e}");
    let mut src = store.store.get_stream(uri).await.map_err(|e| unread(&e))?;
    let mut reader = TarReader::new(&mut src);
    let mut out = BTreeMap::new();
    while let Some(entry) = reader.next_entry().await.map_err(|e| unread(&e))? {
        if entry.kind != EntryKind::File || !keep(&entry.name) {
            continue;
        }
        let mut hasher = Sha256::new();
        let mut body = reader.body();
        let mut buf = vec![0u8; 64 * 1024];
        let mut left = entry.size;
        while left > 0 {
            let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = body.read(&mut buf[..want]).await.map_err(|e| unread(&e))?;
            if n == 0 {
                return Err(unread(&format!("the archive ends inside {:?}", entry.name)));
            }
            hasher.update(&buf[..n]);
            left -= n as u64;
        }
        out.insert(
            entry.name.clone(),
            (entry.size, hex::encode(hasher.finalize())),
        );
    }
    Ok(out)
}

/// Restore the cache at `key` as the directory's first archive at `uri` (spec
/// §5.4): the cache's files, with `contents` and `stored` written over them.
async fn restore_archive(
    store: &FileStore,
    uri: &str,
    key: &str,
    contents: &BTreeMap<String, String>,
    stored: &BTreeMap<String, StoredInput>,
) -> Result<(), String> {
    let mut base = store
        .store
        .get_stream(key)
        .await
        .map_err(|e| format!("the cache {key} could not be read: {e}"))?;
    let sources = sources_of(contents, stored);
    stream_archive(store, uri, move |mut out| async move {
        let keep = |name: &str| name != CACHE_MARKER;
        write_tar_over(&mut out, &mut base, &keep, &sources, Some(store)).await
    })
    .await
}

/// Save the matched files of the snapshot at `pointer` as the cache at `key`,
/// with a fresh marker (spec §5.4).
async fn save_archive(
    store: &FileStore,
    key: &str,
    pointer: &str,
    matcher: &PathMatcher,
) -> Result<(), String> {
    let mut base = store
        .store
        .get_stream(pointer)
        .await
        .map_err(|e| format!("the snapshot {pointer} could not be read: {e}"))?;
    let marker = now_nanos().to_string();
    let mut overlay = BTreeMap::new();
    overlay.insert(CACHE_MARKER.to_string(), TarSource::Contents(&marker));
    stream_archive(store, key, move |mut out| async move {
        let keep = |name: &str| name != CACHE_MARKER && cache_keeps(matcher, name);
        write_tar_over(&mut out, &mut base, &keep, &overlay, Some(store)).await
    })
    .await
}

/// The `WorkingDirectory` whose `tasks` hold the child `child`, found in the
/// frozen flow. `None` when no block of the flow holds it.
fn parent_block_of<'a>(flow: &'a Flow, child: &str) -> Option<&'a WorkingDirectory> {
    // End hooks A4 fix round (2026-10-27): over the shared tree, which reaches
    // every root list (this walked `flow.tasks` alone).
    crate::spec::path::every_task(flow)
        .into_iter()
        .find_map(|(_, task)| match &task.kind {
            TaskKind::WorkingDirectory(w) if w.tasks.iter().any(|t| t.id == child) => Some(w),
            _ => None,
        })
}

/// The block's `outputFiles`, rendered and checked (spec §2.2): a list of names
/// whose wildcards are the ones [`workingdir_output_problem`] accepts. Empty when the
/// block declares none.
fn rendered_outputs(
    render: &RenderContext,
    block: &WorkingDirectory,
) -> Result<Vec<String>, String> {
    let Some(declared) = &block.output_files else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = declared else {
        return Err("outputFiles is not a list of names".to_string());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Value::String(raw) = item else {
            return Err("outputFiles: a name is not a string".to_string());
        };
        let name = render_with(render, "outputFiles", raw)?;
        if let Some(problem) = workingdir_output_problem(&name) {
            return Err(format!("outputFiles: {problem}"));
        }
        out.push(name);
    }
    Ok(out)
}

/// How a declared name meets an archive entry's name: `Some(true)` when a
/// literal name is that entry, `Some(false)` when only a `*`/`?` pattern
/// matches it, `None` when neither does. A pattern matches within the one
/// directory the declared name gives (spec §2.2, as a script task's does).
fn declared_hit(globs: &[String], name: &str) -> Option<bool> {
    if globs
        .iter()
        .any(|g| !crate::worker::commands::is_pattern(g) && g == name)
    {
        return Some(true);
    }
    let matches_pattern = globs.iter().any(|g| {
        if !crate::worker::commands::is_pattern(g) {
            return false;
        }
        let (gdir, gfile) = g.rsplit_once('/').unwrap_or(("", g));
        let (ndir, nfile) = name.rsplit_once('/').unwrap_or(("", name));
        gdir == ndir && wildcard_match(gfile, nfile)
    });
    matches_pattern.then_some(false)
}

/// The refusal for a declared name that names a directory or a non-file,
/// which cannot be collected. A pattern never gets one: it skips such entries.
fn not_collectable(name: &str, kind: &EntryKind) -> String {
    match kind {
        EntryKind::Directory => format!(
            "`outputFiles` declares {name:?}, which is a DIRECTORY; name the files inside it \
             instead, or write them to the output directory (`outputDirectory: true`)"
        ),
        _ => format!("`outputFiles` declares {name:?}, which is not a regular file"),
    }
}

/// A child's copy-out checked against the block's declared outputs, before the
/// child's outcome is recorded (spec §5.3): a declared name that is a directory
/// or a non-file, or a file over a cap, fails the child by name. A copy-out
/// that left no object is not checked here; the child already failed for it.
pub(crate) async fn check_child_outputs(wd: &WorkingDirCarry) -> Result<(), String> {
    let Some(store) = crate::storage::current() else {
        return Ok(());
    };
    if !matches!(store.store.head(&wd.carry_to).await, Ok(Some(_))) {
        return Ok(());
    }
    let mut src = store
        .store
        .get_stream(&wd.carry_to)
        .await
        .map_err(|e| format!("the directory left by the child could not be read: {e}"))?;
    let mut reader = TarReader::new(&mut src);
    let mut total: u64 = 0;
    while let Some(entry) = reader
        .next_entry()
        .await
        .map_err(|e| format!("the directory left by the child could not be read: {e}"))?
    {
        // A directory's entry is named with its trailing `/`, which a declared
        // name never has.
        let bare = entry.name.trim_end_matches('/');
        let Some(literal) = declared_hit(&wd.outputs, bare) else {
            continue;
        };
        match entry.kind {
            EntryKind::File => {
                if entry.size > store.caps.max_file_bytes {
                    return Err(format!(
                        "the output file {:?} is {} bytes, over the {} one file may be \
                         (workflow.storage.max_file_bytes)",
                        entry.name, entry.size, store.caps.max_file_bytes
                    ));
                }
                total = total.saturating_add(entry.size);
                if total > store.caps.max_task_bytes {
                    return Err(format!(
                        "the output files of this WorkingDirectory come to {total} bytes with \
                         {:?}, over the {} one task run may store (workflow.storage.max_task_bytes)",
                        entry.name, store.caps.max_task_bytes
                    ));
                }
            }
            EntryKind::Directory if !literal => {}
            kind => {
                if literal {
                    return Err(not_collectable(bare, &kind));
                }
            }
        }
    }
    Ok(())
}

/// The finish claim (spec §5.4, §5.5): `outputFiles` collected from the last
/// snapshot into internal storage under the block run's own task prefix, and
/// the block's outputs, which map each name to its `kestra://` URI; then the
/// cache saved, if the block has one. `Ok((None, []))` when neither applies.
async fn finish(
    pool: &PgPool,
    store: &FileStore,
    c: &Claimed,
    render: &RenderContext,
) -> Result<(Option<Value>, Vec<StoredFile>), String> {
    let flow = crate::spec::parse(&c.source).map_err(|e| {
        format!(
            "the WorkingDirectory {} cannot be finished: its flow does not parse: {}",
            c.task_id, e.message
        )
    })?;
    let Some(block) = block_of(&flow, &c.task_id) else {
        return Err(format!(
            "the WorkingDirectory {} is not a block of its flow",
            c.task_id
        ));
    };
    let globs = rendered_outputs(render, block)?;
    let cache = block.cache.as_ref().map(parse_cache).transpose()?;
    if globs.is_empty() && cache.is_none() {
        return Ok((None, Vec::new()));
    }
    let pointer: Option<String> =
        sqlx::query_scalar("SELECT working_dir_snapshot FROM workflow.task_runs WHERE id = $1")
            .bind(c.id)
            .fetch_one(pool)
            .await
            .map_err(|e| {
                format!(
                    "the WorkingDirectory {} could not read its snapshot: {e}",
                    c.task_id
                )
            })?;
    let Some(pointer) = pointer else {
        return Err(format!(
            "corrupt: the WorkingDirectory {} has no snapshot to finish from",
            c.task_id
        ));
    };
    let (outputs, files) = if globs.is_empty() {
        (None, Vec::new())
    } else {
        let task_prefix = crate::storage::uri::task_prefix(
            &flow.namespace,
            &flow.id,
            c.execution_id,
            &c.task_id,
            c.id,
        )
        .map_err(|e| format!("the WorkingDirectory {}: {e}", c.task_id))?;
        let to = CollectTo {
            workspace: c.workspace_id,
            task_prefix,
            naming: Naming::KestraOutputName,
        };
        let collected = collect_outputs(store, &pointer, &to, &globs).await?;
        let map: serde_json::Map<String, Value> = collected
            .iter()
            .map(|(name, file)| (name.clone(), Value::String(file.uri.clone())))
            .collect();
        (
            Some(serde_json::json!({ "outputFiles": map })),
            collected.into_values().collect(),
        )
    };
    if let Some(cache) = cache {
        save_cache(store, &cache, &cache_key_of(store, c, &flow), &pointer).await?;
    }
    Ok((outputs, files))
}

/// Save the cache at `key` from the snapshot at `pointer`, when a matched file
/// changed since the cache was restored (spec §5.4). "Changed" is a matched
/// file whose contents differ from the cache's, or a cache that is absent or
/// expired; a matched file the snapshot no longer has is a change too. The
/// total of the matched files is bounded by `max_task_bytes`, and an over-cap
/// cache fails the finish, naming the cap.
async fn save_cache(
    store: &FileStore,
    cache: &CacheSpec,
    key: &str,
    pointer: &str,
) -> Result<(), String> {
    let matcher = cache_matcher(&cache.patterns).map_err(|e| format!("cache.patterns: {e}"))?;
    let matched = |name: &str| name != CACHE_MARKER && cache_keeps(&matcher, name);
    let snapshot = digests_of(store, pointer, matched).await?;
    let total: u64 = snapshot.values().map(|(size, _)| *size).sum();
    if total > store.caps.max_task_bytes {
        return Err(format!(
            "the files the cache keeps come to {total} bytes, over the {} one task run may \
             store (workflow.storage.max_task_bytes); the cache is not saved",
            store.caps.max_task_bytes
        ));
    }
    if live_cache(store, key, cache.ttl).await? {
        let archived = digests_of(store, key, |name| name != CACHE_MARKER).await?;
        if archived == snapshot {
            return Ok(());
        }
    }
    save_archive(store, key, pointer, &matcher).await
}

/// Collect the files of the archive at `uri` that `globs` name (see
/// [`declared_hit`]), in archive order, into internal storage under `to`. A
/// directory or non-file named literally fails the block, naming it.
async fn collect_outputs(
    store: &FileStore,
    uri: &str,
    to: &CollectTo,
    globs: &[String],
) -> Result<BTreeMap<String, StoredFile>, String> {
    let unread = |e: &dyn std::fmt::Display| format!("the snapshot {uri} could not be read: {e}");
    let mut src = store.store.get_stream(uri).await.map_err(|e| unread(&e))?;
    let mut reader = TarReader::new(&mut src);
    let mut out = BTreeMap::new();
    let mut total: u64 = 0;
    while let Some(entry) = reader.next_entry().await.map_err(|e| unread(&e))? {
        let bare = entry.name.trim_end_matches('/');
        let Some(literal) = declared_hit(globs, bare) else {
            continue;
        };
        match entry.kind {
            EntryKind::File => {
                let file = collect_one(
                    store,
                    to,
                    &entry.name,
                    &mut reader.body(),
                    entry.size,
                    &mut total,
                )
                .await
                .map_err(|e| e.to_string())?;
                out.insert(entry.name.clone(), file);
            }
            EntryKind::Directory if !literal => {}
            kind => {
                if literal {
                    return Err(not_collectable(bare, &kind));
                }
            }
        }
    }
    Ok(out)
}

/// Remove every snapshot of block run `c.id`, after its finish claim has
/// committed (or, discard-only, before it commits), and stamp
/// `working_dir_swept_at` once the delete succeeded. Best effort: an object
/// left behind stays unstamped, and the `_wd` sweep
/// ([`crate::storage::wd_sweep`]) removes it 24 h after the block ended
/// (debt D6). The block is already finished.
pub(crate) async fn discard(pool: &PgPool, c: &Claimed) {
    let Some(store) = crate::storage::current() else {
        return;
    };
    discard_snapshots(pool, &store, c.workspace_id, c.execution_id, c.id).await;
}

/// [`discard`] on `fs`, for block run `block` of `execution` in `workspace`.
/// `pub` (behind `test-util`) so `tests/working_dir_claims.rs` can hand it a
/// store whose deletes fail.
pub async fn discard_snapshots(
    pool: &PgPool,
    fs: &FileStore,
    workspace: uuid::Uuid,
    execution: uuid::Uuid,
    block: uuid::Uuid,
) {
    let prefix = fs.working_dir_prefix(workspace, execution, block);
    if let Err(e) = fs.store.delete_prefix(&prefix).await {
        tracing::warn!(
            %execution,
            run = %block,
            "the snapshots of a finished WorkingDirectory could not be removed (the `_wd` sweep \
             will remove them): {e}"
        );
        return;
    }
    // Task 2.3b: and a superseded `LoopUntil` iteration's, which no row
    // selects any more. Unstamped when that fails, so the sweep tries again.
    if let Err(e) =
        crate::storage::wd_sweep::delete_superseded(pool, fs, workspace, execution).await
    {
        tracing::warn!(
            %execution,
            run = %block,
            "the snapshots of a superseded WorkingDirectory iteration could not be removed (the \
             `_wd` sweep will remove them): {e}"
        );
        return;
    }
    if let Err(e) = crate::storage::wd_sweep::stamp(pool, block).await {
        tracing::warn!(
            %execution,
            run = %block,
            "the snapshots of a finished WorkingDirectory were removed but could not be marked \
             so (the `_wd` sweep will list the block once more): {e}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::nsfiles::stage::testing::{self as ns};
    use crate::storage::transfer::TarReader;
    use crate::worker::{
        start_execution, tick_with, Handlers, Outcome, Registry, TaskInput, WorkerTiming,
    };
    use serde_json::json;

    /// The WorkingDirectory collector is `*`/`?` in one directory only, so the
    /// advanced globs a script task accepts are refused at run time too.
    #[test]
    fn rendered_outputs_refuses_advanced_globs() {
        let block = |glob: &str| -> WorkingDirectory {
            serde_json::from_value(json!({ "outputFiles": [glob] })).expect("block")
        };
        let cx = RenderContext::new();
        let err = rendered_outputs(&cx, &block("**/*.csv")).expect_err("`**` refused");
        assert!(err.contains("roadmap package #20"), "{err}");
        assert_eq!(
            rendered_outputs(&cx, &block("*.csv")),
            Ok(vec!["*.csv".to_string()])
        );
    }
    use std::sync::Mutex;
    use tokio::io::AsyncReadExt;

    /// Runs queued ahead of the block in `the_block_settles_behind_a_deep_queue_of_older_runs`.
    ///
    /// 480 is the floor for a queue that still outlasts a fixed 60-tick wait: a
    /// tick claims at most 8 runs, so 60 ticks claim 480 runs, and with 480
    /// fillers ahead of it the block's own first claim is the 481st — a 61st
    /// tick. The test took over a minute in CI at 600; 480 is 20% of that queue
    /// shorter and still proves the same thing.
    const FILLERS: usize = 480;

    /// Runs queued ahead of the block in the short-deadline tests; enough that
    /// draining them takes longer than a sub-second stall and a short hard end.
    const DRAIN_FILLERS: usize = 16;

    /// The real handlers, and a record of the snapshot each child starts from,
    /// read while the child runs. The finish claim discards every snapshot once
    /// the block ends, so a test cannot read the directory afterwards.
    struct CaptureStart {
        inner: Handlers,
    }

    /// `(execution, archive)` of each child that started on a snapshot, for
    /// every registry of this binary. A tick runs other tests' children with its
    /// own registry, so the record cannot live in one registry.
    static CHILD_STARTS: Mutex<Vec<(uuid::Uuid, Vec<u8>)>> = Mutex::new(Vec::new());

    #[async_trait::async_trait]
    impl Registry for CaptureStart {
        async fn run(&self, task: &TaskInput) -> egret_core::Result<Outcome> {
            if let (Some(wd), Some(store)) = (&task.working_dir, crate::storage::current()) {
                if let Ok(bytes) = store.store.get(&wd.start_from).await {
                    CHILD_STARTS
                        .lock()
                        .expect("the lock")
                        .push((task.execution_id, bytes));
                }
            }
            self.inner.run(task).await
        }
        async fn cancel(&self, task: &TaskInput) -> egret_core::Result<()> {
            self.inner.cancel(task).await
        }
        async fn release(&self, task: &TaskInput) -> egret_core::Result<()> {
            self.inner.release(task).await
        }
        fn log_sink(
            &self,
        ) -> (
            std::sync::Arc<dyn crate::worker::handlers::LogSink>,
            crate::logs::LogLimits,
        ) {
            self.inner.log_sink()
        }
        fn orphan_sweep(&self) -> Option<std::sync::Arc<dyn crate::worker::commands::OrphanSweep>> {
            self.inner.orphan_sweep()
        }
    }

    impl CaptureStart {
        fn new(fs: std::sync::Arc<crate::storage::FileStore>) -> Self {
            Self {
                inner: Handlers::with_core_tasks(Some(fs)),
            }
        }

        /// The archive the first child of execution `ex` started from.
        fn first_start(&self, ex: uuid::Uuid) -> Vec<u8> {
            CHILD_STARTS
                .lock()
                .expect("the lock")
                .iter()
                .find(|(e, _)| *e == ex)
                .map(|(_, bytes)| bytes.clone())
                .expect("a child of this execution started")
        }
    }

    /// The task types this test binary serves: the Docker set a deployment with
    /// containers serves (`tests/common` installs the same one).
    fn install_served() {
        let mut cfg = egret_config::Config::default().workflow;
        cfg.container_runner = egret_config::ContainerRunner::Docker;
        crate::runtime::install_served_for_tests(crate::runtime::served_for(&cfg));
    }

    /// One flow of two `Return` children, with `block_props` written under
    /// the block (indented to its `tasks:` level).
    fn block_flow(namespace: &str, block_props: &str) -> String {
        format!(
            "id: wd-props\nnamespace: {namespace}\ntasks:\n  - id: block\n    type: io.kestra.plugin.core.flow.WorkingDirectory\n{block_props}    tasks:\n      - id: a\n        type: io.kestra.plugin.core.debug.Return\n        format: a\n      - id: b\n        type: io.kestra.plugin.core.debug.Return\n        format: b\n"
        )
    }

    /// Every regular file of the archive `bytes`, as `name -> contents`.
    async fn files_in(bytes: &[u8]) -> BTreeMap<String, String> {
        let mut src: &[u8] = bytes;
        let mut reader = TarReader::new(&mut src);
        let mut out = BTreeMap::new();
        while let Some(entry) = reader.next_entry().await.expect("a header") {
            if entry.kind == crate::storage::transfer::EntryKind::File {
                let mut body = Vec::new();
                reader
                    .body()
                    .read_to_end(&mut body)
                    .await
                    .expect("the body");
                out.insert(entry.name, String::from_utf8(body).expect("utf-8"));
            }
        }
        out
    }

    /// Tick until the block is terminal, or fail at a deadline.
    ///
    /// A deadline, not a count of ticks. How many ticks the block needs is not fixed,
    /// and a tick that finds nothing to claim returns at once, so a count can run out
    /// in well under a second while the block is merely waiting:
    ///
    /// * `cargo test` runs every test of this binary in one process on one database.
    ///   A tick claims the oldest runs first (`LIMIT n`), and a run another test's
    ///   tick holds cannot be claimed, so the ticks the block needs depend on how many
    ///   other tests are running.
    /// * `cargo nextest` (the CI profile) gives each test its own process and database,
    ///   so there is no other test. What is left is the block's own child running
    ///   slowly on a loaded runner while the loop spins through its ticks.
    ///
    /// A tick that did nothing sleeps briefly, so waiting does not spin.
    ///
    /// The deadline counts from the last **progress** — the number of open task
    /// runs went down, or the block changed its state — and is 120 s without any;
    /// a hard end at 8 minutes, below the 10 at which the test runner ends the test, caps the wait even while progress continues.
    async fn settle(pool: &PgPool, reg: &dyn Registry, ex: uuid::Uuid) {
        settle_within(
            pool,
            reg,
            ex,
            std::time::Duration::from_secs(120),
            std::time::Duration::from_secs(480),
        )
        .await;
    }

    /// The wait's deadline: `stall` without progress, and a hard `end` that
    /// progress never extends. Pure, so its edges are walked at synthetic instants.
    struct Deadline {
        end: std::time::Instant,
        stall: std::time::Duration,
        last_progress: std::time::Instant,
        previous: Option<(String, i64)>,
    }

    impl Deadline {
        fn new(
            now: std::time::Instant,
            stall: std::time::Duration,
            hard_end: std::time::Duration,
        ) -> Self {
            Self {
                end: now + hard_end,
                stall,
                last_progress: now,
                previous: None,
            }
        }

        /// Record an observation of the block; the first is the baseline. A change
        /// of the block's state or a fall in the open count is progress and restarts
        /// the stall window. True when the wait must end.
        fn expired(&mut self, now: std::time::Instant, state: &str, open: i64) -> bool {
            let progressed = match &self.previous {
                None => true,
                Some((prev_state, prev_open)) => {
                    state != prev_state || (open >= 0 && *prev_open >= 0 && open < *prev_open)
                }
            };
            if progressed {
                self.last_progress = now;
            }
            self.previous = Some((state.to_string(), open));
            now >= self.end || now.duration_since(self.last_progress) >= self.stall
        }
    }

    /// [`settle`] under explicit stall and hard-end windows, so tests can drive
    /// both deadlines in milliseconds instead of minutes.
    async fn settle_within(
        pool: &PgPool,
        reg: &dyn Registry,
        ex: uuid::Uuid,
        stall: std::time::Duration,
        hard_end: std::time::Duration,
    ) {
        let mut deadline = Deadline::new(std::time::Instant::now(), stall, hard_end);
        loop {
            let ran = tick_with(pool, 8, reg, WorkerTiming::default())
                .await
                .expect("a tick");
            let state: String = sqlx::query_scalar(
                "SELECT state FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'block'",
            )
            .bind(ex)
            .fetch_one(pool)
            .await
            .expect("the block");
            if matches!(state.as_str(), "SUCCESS" | "FAILED" | "WARNING") {
                return;
            }
            let open: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM workflow.task_runs \
                 WHERE state NOT IN ('SUCCESS', 'FAILED', 'WARNING', 'SKIPPED', 'KILLED', 'CANCELLED')",
            )
            .fetch_one(pool)
            .await
            .unwrap_or(-1);
            if deadline.expired(std::time::Instant::now(), &state, open) {
                // How deep the queue still is tells a slow child from a starved block.
                panic!(
                    "the block did not settle in 120 s (state {state}, {open} task runs still open in the database; -1 = count failed)"
                );
            }
            if ran == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    }

    /// `(state, message)` of the block.
    async fn block_state(pool: &PgPool, ex: uuid::Uuid) -> (String, Option<String>) {
        sqlx::query_as(
            "SELECT state, message FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'block'",
        )
        .bind(ex)
        .fetch_one(pool)
        .await
        .expect("the block")
    }

    /// Tests the `settle` helper, not the worker: with 600 runs queued ahead of the
    /// block, the 60 ticks that the old `settle` allowed itself (its former limit) are not
    /// enough to reach it, and the current `settle`, which waits by deadline, must still
    /// return. This is the shape that fails under `cargo test`, where tests share one
    /// database and a tick claims the oldest runs first. It does not reproduce the
    /// nextest case (one test per database), where a slow child is what the deadline
    /// covers.
    #[tokio::test]
    async fn the_block_settles_behind_a_deep_queue_of_older_runs() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        ns::write(
            &pool,
            &fs,
            ws,
            "w11.deep",
            "/data/ref.txt",
            "from-namespace",
        )
        .await;
        let filler = "id: filler\nnamespace: w11.deep.filler\ntasks:\n  - id: t\n    type: io.kestra.plugin.core.debug.Return\n    format: x\n";
        for _ in 0..FILLERS {
            start_execution(&pool, ws, None, filler, json!({}))
                .await
                .expect("a filler");
        }
        let src = block_flow(
            "w11.deep",
            "    namespaceFiles:\n      include: [\"data/**\"]\n",
        );
        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &src, json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, ex).await;
        let files = files_in(&reg.first_start(ex)).await;
        assert_eq!(
            files.get("data/ref.txt").map(String::as_str),
            Some("from-namespace"),
            "{files:?}"
        );
    }

    /// The failure `settle_within` panics with, asserted by its shape and state:
    /// the message pinned here is the one every working-dir test has always
    /// reported on a block that never settles.
    fn assert_settle_failure(message: &str, expected_state: &str) {
        assert!(
            message.starts_with(&format!(
                "the block did not settle in 120 s (state {expected_state}, "
            )),
            "{message}"
        );
        assert!(
            message.ends_with(" task runs still open in the database; -1 = count failed)"),
            "{message}"
        );
    }

    /// A pool on a private cloned database: the open-task-run count `settle`
    /// projects is the whole database's, so a test sharing one with the binary
    /// would see its neighbours' runs as progress.
    async fn private_pool() -> (PgPool, egret_test_db::TestDatabase) {
        let db = egret_test_db::fresh()
            .await
            .expect("a private test database");
        let conn = egret_metastore::Db::connect(db.url(), 5)
            .await
            .expect("connect");
        (conn.pool, db)
    }

    /// Queue `count` one-`Sleep` executions ahead of a `block_flow` execution in
    /// a fresh workspace, and return the block's execution. Each filler holds its
    /// claim for 150 ms, so `DRAIN_FILLERS` outlast a one-second stall.
    async fn start_block_behind(
        pool: &PgPool,
        fs: std::sync::Arc<crate::storage::FileStore>,
        namespace: &str,
        count: usize,
    ) -> (uuid::Uuid, CaptureStart) {
        let ws = ns::workspace(pool).await;
        let filler = "id: filler\nnamespace: w11.slow.filler\ntasks:\n  - id: t\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT0.15S\n";
        for _ in 0..count {
            start_execution(pool, ws, None, filler, json!({}))
                .await
                .expect("a filler");
        }
        let reg = CaptureStart::new(fs);
        let ex = start_execution(pool, ws, None, &block_flow(namespace, ""), json!({}))
            .await
            .expect("start");
        (ex, reg)
    }

    #[test]
    fn the_stall_deadline_runs_from_the_last_progress() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut d = Deadline::new(
            t0,
            std::time::Duration::from_secs(120),
            std::time::Duration::from_secs(600),
        );
        assert!(!d.expired(at(0), "RUNNING", 10), "baseline");
        assert!(!d.expired(at(60_000), "RUNNING", 9), "the open count fell");
        // 70 s after the fall, 130 s after the start: only a reset lets this stand.
        assert!(!d.expired(at(130_000), "RUNNING", 9));
        // An open count that rose is not progress and does not restart the stall.
        assert!(!d.expired(at(179_999), "RUNNING", 12));
        assert!(d.expired(at(180_000), "RUNNING", 12));
    }

    #[test]
    fn a_state_change_counts_as_progress() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut d = Deadline::new(
            t0,
            std::time::Duration::from_secs(120),
            std::time::Duration::from_secs(600),
        );
        assert!(!d.expired(at(0), "RUNNING", 5), "baseline");
        assert!(!d.expired(at(30_000), "KILLING", 5), "state changed");
        assert!(!d.expired(at(120_000), "KILLING", 5));
        assert!(d.expired(at(150_000), "KILLING", 5));
    }

    #[test]
    fn the_hard_end_stops_the_wait_even_while_progress_continues() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut d = Deadline::new(
            t0,
            std::time::Duration::from_secs(120),
            std::time::Duration::from_secs(600),
        );
        for i in 0..6i64 {
            assert!(
                !d.expired(at(i as u64 * 100_000), "RUNNING", 100 - i),
                "progress every 100 s, under the hard end"
            );
        }
        // A fresh fall at 600 s is progress, yet the hard end ends the wait.
        assert!(d.expired(at(600_000), "RUNNING", 90));
    }

    /// A block that makes no progress still fails `settle` with the same message.
    /// A lease another worker holds makes the block's row unclaimable, so neither
    /// its state nor the open count moves after the stall window.
    #[tokio::test]
    async fn a_block_that_makes_no_progress_fails_settle_with_the_same_message() {
        install_served();
        let (pool, _db) = private_pool().await;
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &block_flow("w11.stuck", ""), json!({}))
            .await
            .expect("start");
        // `claim` only takes rows with `claimed_at IS NULL`.
        let held = sqlx::query(
            "UPDATE workflow.task_runs SET claimed_at = now() \
             WHERE execution_id = $1 AND task_id = 'block' AND state = 'RUNNING'",
        )
        .bind(ex)
        .execute(&pool)
        .await
        .expect("hold the block's lease")
        .rows_affected();
        assert_eq!(held, 1, "the block's run is RUNNING and unclaimed");

        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            tokio::spawn(async move {
                settle_within(
                    &pool,
                    &reg,
                    ex,
                    std::time::Duration::from_millis(300),
                    std::time::Duration::from_secs(600),
                )
                .await;
            }),
        )
        .await
        .expect("settle failed at its stall deadline, not at the 10-minute hard end")
        .expect_err("a stuck block fails settle")
        .into_panic();
        let message = outcome
            .downcast_ref::<String>()
            .expect("a String panic message");
        assert_settle_failure(message, "RUNNING");
    }

    /// The stall deadline resets on progress: the open count falls as each tick
    /// finishes older runs, so the block settles even though the whole wait is
    /// longer than the stall window.
    #[tokio::test]
    async fn settle_keeps_waiting_while_the_queue_drains_past_the_stall_window() {
        install_served();
        let (pool, _db) = private_pool().await;
        let fs = crate::storage::install_mem_for_tests();
        let (ex, reg) = start_block_behind(&pool, fs, "w11.drain", DRAIN_FILLERS).await;
        settle_within(
            &pool,
            &reg,
            ex,
            std::time::Duration::from_secs(1),
            std::time::Duration::from_secs(60),
        )
        .await;
        let (state, _) = block_state(&pool, ex).await;
        assert_eq!(state, "SUCCESS");
    }

    /// The hard end stops `settle` even while the queue is still draining:
    /// progress resets the stall window but does not extend the 10-minute ceiling.
    #[tokio::test]
    async fn settle_stops_at_the_hard_end_even_while_the_queue_drains() {
        install_served();
        let (pool, _db) = private_pool().await;
        let fs = crate::storage::install_mem_for_tests();
        let (ex, reg) = start_block_behind(&pool, fs, "w11.hardend", DRAIN_FILLERS).await;
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            tokio::spawn(async move {
                settle_within(
                    &pool,
                    &reg,
                    ex,
                    std::time::Duration::from_secs(60),
                    std::time::Duration::from_millis(1),
                )
                .await;
            }),
        )
        .await
        .expect("settle stopped at its hard end")
        .expect_err("the hard end fails settle")
        .into_panic();
        let message = outcome
            .downcast_ref::<String>()
            .expect("a String panic message");
        assert_settle_failure(message, "RUNNING");
    }

    /// Spec §2.2 (`namespaceFiles` loads before the first child): the file
    /// the flow's own namespace holds is in the directory the first child
    /// starts from, and publish no longer refuses the property.
    #[tokio::test]
    async fn namespace_files_are_in_the_directory_the_first_child_starts_from() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        ns::write(&pool, &fs, ws, "w11.nsf", "/data/ref.txt", "from-namespace").await;
        ns::write(&pool, &fs, ws, "w11.nsf", "/other.txt", "not-included").await;
        let src = block_flow(
            "w11.nsf",
            "    namespaceFiles:\n      include: [\"data/**\"]\n",
        );

        let flow = crate::spec::parse(&src).expect("the flow parses");
        let errors = crate::spec::validate(&flow).errors;
        assert!(
            errors.is_empty(),
            "namespaceFiles publishes once it runs: {errors:?}"
        );

        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &src, json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, ex).await;

        let files = files_in(&reg.first_start(ex)).await;
        assert_eq!(
            files.get("data/ref.txt").map(String::as_str),
            Some("from-namespace"),
            "the included namespace file is staged into the directory: {files:?}"
        );
        assert!(
            !files.contains_key("other.txt"),
            "the exclusion is the block's include: {files:?}"
        );
    }

    /// Spec §2.2 (the W9b ruling, which holds here): `inputFiles` load after
    /// `namespaceFiles`, so an input overwrites a namespace file of its name.
    /// The contents are rendered with the flow's context, as a script's are.
    #[tokio::test]
    async fn input_files_are_in_the_directory_and_overwrite_a_namespace_file_of_the_same_name() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        ns::write(&pool, &fs, ws, "w11.inp", "/shared.txt", "from-namespace").await;
        ns::write(&pool, &fs, ws, "w11.inp", "/data/ref.txt", "kept").await;
        let src = block_flow(
            "w11.inp",
            "    namespaceFiles:\n      enabled: true\n    inputFiles:\n      shared.txt: from-input\n      in/rendered.txt: \"from-{{ flow.id }}\"\n",
        );

        let flow = crate::spec::parse(&src).expect("the flow parses");
        let errors = crate::spec::validate(&flow).errors;
        assert!(
            errors.is_empty(),
            "inputFiles publishes once it runs: {errors:?}"
        );

        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &src, json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, ex).await;

        let files = files_in(&reg.first_start(ex)).await;
        assert_eq!(
            files.get("shared.txt").map(String::as_str),
            Some("from-input"),
            "an input file overwrites the namespace file of its name: {files:?}"
        );
        assert_eq!(
            files.get("data/ref.txt").map(String::as_str),
            Some("kept"),
            "the other namespace files stay: {files:?}"
        );
        assert_eq!(
            files.get("in/rendered.txt").map(String::as_str),
            Some("from-wd-props"),
            "the contents render with the flow's context: {files:?}"
        );
    }

    /// The block's `outputs` column, as the finish claim wrote it.
    async fn outputs_of(pool: &PgPool, ex: uuid::Uuid) -> Option<Value> {
        sqlx::query_scalar(
            "SELECT outputs FROM workflow.task_runs WHERE execution_id = $1 AND task_id = 'block'",
        )
        .bind(ex)
        .fetch_one(pool)
        .await
        .expect("the block's run")
    }

    /// Spec §5.5, plan Task 7 Step 1: `outputFiles` is collected from the
    /// directory after the last child, and the block's outputs carry each
    /// matched file under its name, as a `kestra://` URI whose bytes are the
    /// file's. A literal name and a `*` pattern both match; a file that
    /// matches neither is not collected.
    #[tokio::test]
    async fn output_files_are_collected_from_the_directory_when_the_block_finishes() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        let src = block_flow(
            "w11.out",
            "    inputFiles:\n      out.txt: hi\n      a.csv: \"1\"\n      b.csv: \"2\"\n      other.txt: x\n    outputFiles:\n      - out.txt\n      - \"*.csv\"\n",
        );
        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &src, json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, ex).await;

        let (state, _) = block_state(&pool, ex).await;
        assert_eq!(state, "SUCCESS");
        let outputs = outputs_of(&pool, ex).await.expect("the block's outputs");
        let collected = outputs["outputFiles"]
            .as_object()
            .expect("a map of outputFiles");
        let names: Vec<&str> = collected.keys().map(String::as_str).collect();
        assert_eq!(names, ["a.csv", "b.csv", "out.txt"], "{outputs}");
        for (name, want) in [("out.txt", "hi"), ("a.csv", "1"), ("b.csv", "2")] {
            let uri = collected[name].as_str().expect("a URI");
            assert!(uri.starts_with("kestra:///"), "{uri}");
            let object = fs.object_uri(ws, uri).expect("the object of the URI");
            let bytes = fs.store.get(&object).await.expect("the collected bytes");
            assert_eq!(bytes, want.as_bytes(), "{name}");
        }
    }

    /// Spec §5.3 and §5.5: a declared output that is a directory cannot be
    /// collected, so the finish claim fails the block, naming it. The block
    /// is `FAILED` with the reason, not `SUCCESS` with the directory missing.
    #[tokio::test]
    async fn a_declared_output_that_is_a_directory_fails_the_block_at_finish() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        let src = block_flow(
            "w11.outdir",
            "    inputFiles:\n      sub/x.txt: x\n    outputFiles:\n      - sub\n",
        );
        let reg = CaptureStart::new(fs.clone());
        let ex = start_execution(&pool, ws, None, &src, json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, ex).await;

        let (state, message) = block_state(&pool, ex).await;
        assert_eq!(state, "FAILED");
        let message = message.expect("the reason");
        assert!(
            message.contains("sub") && message.contains("DIRECTORY"),
            "{message}"
        );
    }

    /// The cache object of the block of `flow` (no `taskRun.value`): its marker
    /// (the nanosecond its save wrote) and its matched files.
    async fn cache_of(
        fs: &crate::storage::FileStore,
        ws: uuid::Uuid,
        namespace: &str,
        flow: &str,
        block: &str,
    ) -> Option<(String, BTreeMap<String, String>)> {
        let key = cache_uri(fs, ws, namespace, flow, block, None);
        let bytes = fs.store.get(&key).await.ok()?;
        let mut files = files_in(&bytes).await;
        let marker = files.remove(CACHE_MARKER)?;
        Some((marker, files))
    }

    /// Spec §5.4 and §2.3: a cache is restored into the directory before the
    /// first child, and saved after the last only when a matched file changed.
    /// Run 1 saves (a miss). Run 2 starts with the restored file and changes
    /// nothing, so it leaves the cache as it was. Run 3 changes the file, and the
    /// cache is saved again.
    #[tokio::test]
    async fn a_cache_is_restored_and_saved_again_only_when_a_matched_file_changed() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        const NS: &str = "w11.cache";
        let cache = "    cache:\n      patterns:\n        - \"cache/**\"\n      ttl: PT1H\n";
        let with = |input: Option<&str>| {
            let inputs = input.map_or(String::new(), |body| {
                format!("    inputFiles:\n      cache/a.txt: {body}\n")
            });
            block_flow(NS, &format!("{inputs}{cache}"))
        };
        let reg = CaptureStart::new(fs.clone());

        let first = start_execution(&pool, ws, None, &with(Some("one")), json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, first).await;
        let (saved, files) = cache_of(&fs, ws, NS, "wd-props", "block")
            .await
            .expect("run 1 saved the cache");
        assert_eq!(files.get("cache/a.txt").map(String::as_str), Some("one"));

        let second = start_execution(&pool, ws, None, &with(None), json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, second).await;
        let restored = files_in(&reg.first_start(second)).await;
        assert_eq!(
            restored.get("cache/a.txt").map(String::as_str),
            Some("one"),
            "run 2 starts with the file the cache holds: {restored:?}"
        );
        let (unchanged, _) = cache_of(&fs, ws, NS, "wd-props", "block")
            .await
            .expect("the cache is still there");
        assert_eq!(
            unchanged, saved,
            "a restore that changed nothing saves nothing"
        );

        let third = start_execution(&pool, ws, None, &with(Some("two")), json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, third).await;
        let (resaved, files) = cache_of(&fs, ws, NS, "wd-props", "block")
            .await
            .expect("the cache is still there");
        assert_ne!(resaved, saved, "a changed matched file is saved again");
        assert_eq!(files.get("cache/a.txt").map(String::as_str), Some("two"));
    }

    /// Spec §2.3: an expired cache is deleted on read and treated as absent. The
    /// flow's `ttl` is `PT0S`, so a cache is expired as soon as it is saved: the
    /// next run starts empty and saves again.
    #[tokio::test]
    async fn an_expired_cache_is_treated_as_absent() {
        install_served();
        let pool = ns::pool().await.expect("the test database");
        let fs = crate::storage::install_mem_for_tests();
        let ws = ns::workspace(&pool).await;
        const NS: &str = "w11.ttl";
        let cache = "    cache:\n      patterns:\n        - \"cache/**\"\n      ttl: PT0S\n";
        let with = |input: Option<&str>| {
            let inputs = input.map_or(String::new(), |body| {
                format!("    inputFiles:\n      cache/a.txt: {body}\n")
            });
            block_flow(NS, &format!("{inputs}{cache}"))
        };
        let reg = CaptureStart::new(fs.clone());

        let first = start_execution(&pool, ws, None, &with(Some("one")), json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, first).await;
        let (saved, _) = cache_of(&fs, ws, NS, "wd-props", "block")
            .await
            .expect("run 1 saved the cache");

        let second = start_execution(&pool, ws, None, &with(None), json!({}))
            .await
            .expect("start");
        settle(&pool, &reg, second).await;
        let started = files_in(&reg.first_start(second)).await;
        assert!(
            !started.contains_key("cache/a.txt"),
            "an expired cache is not restored: {started:?}"
        );
        let (resaved, _) = cache_of(&fs, ws, NS, "wd-props", "block")
            .await
            .expect("run 2 saved the cache again");
        assert_ne!(resaved, saved, "the expired cache was replaced");
    }
}
