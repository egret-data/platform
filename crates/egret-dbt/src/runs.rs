//! Running dbt: preview and compile (synchronous, through the session server), commands
//! (an invocation row, a pod-side process and a watcher task that copies its log and outcome
//! into the database) and the manifest reads.
//!
//! The caller's own session does the work. egret mints a token for the engine per call (a
//! command's token lives `dbt.engine_token_ttl_s`; the pod stops a command that outlives it),
//! sends it in the request, and never stores or logs it. The route has already checked
//! `dbt:develop`.

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::argv;
use crate::engine::{DbtEngineTokens, EngineDirectory};
use crate::error::{DbtHttpError, DbtResult};
use crate::invocation_store::{is_terminal, Finish, InvocationRepo};
use crate::proxy::{self, Target};
use crate::routes::DbtState;
use crate::sessions::{Runtime, SessionManager};

/// Preview and compile run a short query; their token only has to outlive the call.
const SYNC_TOKEN_TTL_S: u64 = 900;
const POLL_EVERY: Duration = Duration::from_millis(1000);
/// Consecutive failed polls before the invocation is declared lost.
const MAX_POLL_FAILURES: u32 = 10;

#[derive(Clone)]
pub struct Runs {
    pub repo: InvocationRepo,
    pub engines: EngineDirectory,
    pub tokens: Arc<dyn DbtEngineTokens>,
    pub token_ttl_s: u64,
}

fn invalid(msg: impl Into<String>) -> DbtApiError {
    Error::InvalidInput(msg.into()).into()
}

use crate::error::DbtApiError;

async fn engine(st: &DbtState, ctx: &WorkspaceContext, t: &Target, ttl_s: u64) -> DbtResult<Value> {
    let Some(schema) = t.personal_schema() else {
        return Err(ApiError::Domain(DbtHttpError::SessionNotReady));
    };
    let id = st
        .runs
        .tokens
        .mint(ctx.principal.user_id.0, ttl_s)
        .await
        .map_err(|e| Error::Internal(anyhow::anyhow!("engine token: {e}")))?;
    Ok(st
        .runs
        .engines
        .profile(
            ctx.workspace_id.0,
            t.project().engine_database_id,
            &t.project().dev_catalog,
            schema,
            &id,
        )
        .await?)
}

fn with_engine(mut body: Value, engine: Value) -> Value {
    if let Some(o) = body.as_object_mut() {
        o.insert("engine".into(), engine);
    }
    body
}

pub async fn preview(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtPreviewRequest,
) -> DbtResult<DbtPreviewResponse> {
    if req.sql.is_some() == req.path.is_some() {
        return Err(invalid("exactly one of sql or path is required"));
    }
    if req.selection.is_some() && req.sql.is_none() {
        return Err(invalid("selection needs sql"));
    }
    if matches!(req.limit, Some(0)) || req.limit.is_some_and(|l| l > 10_000) {
        return Err(invalid("limit must be between 1 and 10000"));
    }
    let t = proxy::resolve(st, ctx, project, true).await?;
    let eng = engine(st, ctx, &t, SYNC_TOKEN_TTL_S.min(st.runs.token_ttl_s)).await?;
    let body = with_engine(serde_json::to_value(&req).unwrap_or(Value::Null), eng);
    let v = t
        .send(Method::POST, "/preview", &[], Some(body), true)
        .await?;
    // The SQL itself is not audited (it may carry literals); its size and origin are.
    proxy::audit(
        st,
        ctx,
        "dbt.preview",
        project,
        json!({"path": req.path, "sql_bytes": req.sql.as_ref().map(|s| s.len()), "limit": req.limit}),
    );
    decode(v)
}

pub async fn compile(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtCompileRequest,
) -> DbtResult<DbtCompileResponse> {
    if req.sql.is_some() == req.path.is_some() {
        return Err(invalid("exactly one of sql or path is required"));
    }
    let t = proxy::resolve(st, ctx, project, true).await?;
    let eng = engine(st, ctx, &t, SYNC_TOKEN_TTL_S.min(st.runs.token_ttl_s)).await?;
    let body = with_engine(serde_json::to_value(&req).unwrap_or(Value::Null), eng);
    let v = t
        .send(Method::POST, "/compile", &[], Some(body), true)
        .await?;
    proxy::audit(
        st,
        ctx,
        "dbt.compile",
        project,
        json!({"path": req.path, "sql_bytes": req.sql.as_ref().map(|s| s.len())}),
    );
    decode(v)
}

/// Lint a SQL file (or the unsaved text) with sqlfluff in the session pod. No engine token is
/// sent: the pod lints with the jinja templater and never connects to the warehouse. The audit
/// records the path and the number of bytes, never the text.
pub async fn lint(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtLintRequest,
) -> DbtResult<DbtLintResponse> {
    let t = proxy::resolve(st, ctx, project, true).await?;
    let v = t
        .send(
            Method::POST,
            "/lint",
            &[],
            Some(serde_json::to_value(&req).unwrap_or(Value::Null)),
            true,
        )
        .await?;
    proxy::audit(
        st,
        ctx,
        "dbt.lint",
        project,
        json!({"path": req.path, "sql_bytes": req.sql.as_ref().map(|s| s.len()), "fix": req.fix.unwrap_or(false)}),
    );
    decode(v)
}

/// Format a SQL file (or the unsaved text) with sqlfmt in the session pod. Audited like `lint`.
pub async fn format(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtFormatRequest,
) -> DbtResult<DbtFormatResponse> {
    let t = proxy::resolve(st, ctx, project, true).await?;
    let v = t
        .send(
            Method::POST,
            "/format",
            &[],
            Some(serde_json::to_value(&req).unwrap_or(Value::Null)),
            true,
        )
        .await?;
    proxy::audit(
        st,
        ctx,
        "dbt.format",
        project,
        json!({"path": req.path, "sql_bytes": req.sql.as_ref().map(|s| s.len())}),
    );
    decode(v)
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> DbtResult<T> {
    serde_json::from_value(v).map_err(|e| {
        Error::Internal(anyhow::anyhow!("unexpected session server reply: {e}")).into()
    })
}

/// `dbt build --select +a +b` in the caller's personal schema: what a preview that answered
/// `upstream_not_built` asks for. An ordinary invocation, so it is listed, streamed and
/// cancelled like any other; only the selector is built here from checked names.
pub async fn build_upstream(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtBuildUpstreamRequest,
) -> DbtResult<DbtInvocationDto> {
    if req.models.is_empty() || req.models.len() > 50 {
        return Err(invalid("models must have between 1 and 50 names"));
    }
    if let Some(bad) = req.models.iter().find(|m| !argv::is_model_name(m)) {
        return Err(invalid(format!("not a model name: {bad}")));
    }
    let select = crate::error::build_select(&req.models);
    proxy::audit(
        st,
        ctx,
        "dbt.build_upstream",
        project,
        json!({"models": req.models}),
    );
    start(
        st,
        ctx,
        project,
        DbtStartInvocationRequest {
            command: DbtCommand::Build,
            select: Some(select),
            flags: None,
        },
    )
    .await
}

pub async fn start(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtStartInvocationRequest,
) -> DbtResult<DbtInvocationDto> {
    let argv =
        argv::build(req.command, req.select.as_deref(), req.flags.as_ref()).map_err(invalid)?;
    let t = proxy::resolve(st, ctx, project, true).await?;
    let ttl = st.runs.token_ttl_s;
    let eng = engine(st, ctx, &t, ttl).await?;
    let id = Uuid::new_v4();
    let command = argv::command_name(req.command);
    // A session that defers hands its commands the current state of the environment, restaged
    // now (a newer production run may have replaced it); no state: nothing runs bare.
    let deferred_to = match t.defer().map(|d| d.environment) {
        Some(env) if crate::job_runner::DEFER_COMMANDS.contains(&command) => {
            let row = crate::session_defer::stage(st, &t, ctx.workspace_id.0, project, env).await?;
            let _ = t.set_defer(Some(env), Some(row.run_id), Some(row.at)).await;
            Some(env)
        }
        _ => None,
    };
    st.runs
        .repo
        .insert(id, t.session_id(), command, &argv, deferred_to)
        .await?;
    let body = with_engine(
        json!({
            "id": id,
            "command": command,
            "select": req.select,
            "flags": req.flags.clone().unwrap_or_default(),
            "deadline_s": ttl,
            "defer": deferred_to.is_some(),
        }),
        eng,
    );
    let reply = match t
        .send(Method::POST, "/invocations", &[], Some(body), true)
        .await
    {
        Ok(v) => v,
        Err(e) => {
            if matches!(e, ApiError::Domain(DbtHttpError::SessionBusy)) {
                // Nothing ran: a refusal is not a command, so it leaves no row in the history.
                let _ = st.runs.repo.delete(id).await;
            } else {
                let _ = st
                    .runs
                    .repo
                    .finish(
                        id,
                        &Finish {
                            status: DbtInvocationStatus::Error,
                            error: Some("the session server did not start the command".into()),
                            results: None,
                            summary: None,
                        },
                    )
                    .await;
            }
            return Err(e);
        }
    };
    if let Err(e) = st
        .runs
        .repo
        .mark_running(id, reply.get("git_sha").and_then(Value::as_str))
        .await
    {
        // The pod runs it but egret cannot record that: stop it so the session does not stay
        // busy behind a row nobody follows.
        let _ = t
            .send(
                Method::POST,
                &format!("/invocations/{id}/cancel"),
                &[],
                None,
                false,
            )
            .await;
        lost(
            &st.runs.repo,
            id,
            "egret could not record the command; it was cancelled",
        )
        .await;
        return Err(e.into());
    }
    proxy::audit(
        st,
        ctx,
        "dbt.invocation.start",
        project,
        json!({"invocation_id": id, "command": command, "argv": argv}),
    );
    if let Some(mgr) = st.studio.clone() {
        tokio::spawn(watch(st.runs.repo.clone(), mgr, id, t.session_id()));
    }
    Ok(st
        .runs
        .repo
        .get(ctx.workspace_id.0, project, ctx.principal.user_id.0, id)
        .await?
        .dto)
}

pub async fn cancel(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    id: Uuid,
) -> DbtResult<DbtInvocationDto> {
    let (ws, user) = (ctx.workspace_id.0, ctx.principal.user_id.0);
    let rec = st.runs.repo.get(ws, project, user, id).await?;
    let t = proxy::resolve(st, ctx, project, true).await?;
    let path = format!("/invocations/{id}/cancel");
    if is_terminal(rec.dto.status) {
        // The row can end (egret restarted, the watcher gave up) while the pod still runs the
        // command, which keeps the session busy. Cancelling is idempotent at the pod, so ask
        // again; a pod that no longer knows the command or cannot be reached changes nothing.
        if rec.dto.status == DbtInvocationStatus::Error {
            let _ = t.send(Method::POST, &path, &[], None, false).await;
        }
        return Ok(rec.dto);
    }
    let snap = t.send(Method::POST, &path, &[], None, false).await?;
    apply(&st.runs.repo, id, &snap).await?;
    proxy::audit(
        st,
        ctx,
        "dbt.invocation.cancel",
        project,
        json!({"invocation_id": id}),
    );
    Ok(st.runs.repo.get(ws, project, user, id).await?.dto)
}

/// Copy a pod snapshot into the database. Returns whether the invocation has ended.
pub(crate) async fn apply(
    repo: &InvocationRepo,
    id: Uuid,
    snap: &Value,
) -> egret_core::Result<bool> {
    let lines: Vec<DbtLogLineDto> = snap
        .get("lines")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    repo.append_logs(id, &lines).await?;
    let status = match snap.get("status").and_then(Value::as_str) {
        Some("success") => DbtInvocationStatus::Success,
        Some("cancelled") => DbtInvocationStatus::Cancelled,
        Some("error") => DbtInvocationStatus::Error,
        _ => return Ok(false),
    };
    repo.finish(
        id,
        &Finish {
            status,
            error: snap.get("error").and_then(Value::as_str).map(String::from),
            results: snap
                .get("results")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok()),
            summary: snap
                .get("summary")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok()),
        },
    )
    .await?;
    Ok(true)
}

/// Startup and periodic: commands whose owner is gone have no watcher. Each is cancelled at its
/// pod (when the session was adopted) so the session is not left busy, then ended in the
/// database: with the pod's outcome if it gave one, else as an error. A pod that is gone just
/// ends the row.
pub async fn reclaim_orphans(
    repo: &InvocationRepo,
    mgr: &SessionManager,
    include_own: bool,
) -> egret_core::Result<usize> {
    let rows = repo.claim_orphans(include_own).await?;
    let n = rows.len();
    for (id, session) in rows {
        let mut ended = false;
        if let Some(rt) = mgr.runtime(session) {
            let reply = rt
                .client
                .post(format!("{}/invocations/{id}/cancel", rt.endpoint))
                .bearer_auth(&rt.bearer)
                .timeout(Duration::from_secs(10))
                .send()
                .await;
            if let Ok(resp) = reply {
                if resp.status().is_success() {
                    if let Ok(snap) = resp.json::<Value>().await {
                        ended = apply(repo, id, &snap).await.unwrap_or(false);
                    }
                }
            }
        }
        if !ended {
            lost(
                repo,
                id,
                "egret restarted while the command was running; its outcome is unknown",
            )
            .await;
        }
    }
    Ok(n)
}

async fn lost(repo: &InvocationRepo, id: Uuid, why: &str) {
    let _ = repo
        .finish(
            id,
            &Finish {
                status: DbtInvocationStatus::Error,
                error: Some(why.into()),
                results: None,
                summary: None,
            },
        )
        .await;
}

async fn poll(rt: &Runtime, id: Uuid, after: u64) -> Result<Value, Option<u16>> {
    let resp = rt
        .client
        .get(format!("{}/invocations/{id}", rt.endpoint))
        .bearer_auth(&rt.bearer)
        .query(&[("after", after.to_string())])
        .send()
        .await
        .map_err(|_| None)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(Some(status.as_u16()));
    }
    resp.json().await.map_err(|_| None)
}

/// Follows one pod-side run until it ends: appends its log, keeps the session awake (a long
/// run is activity), and records the outcome. Ends the row with an error when the pod goes away.
async fn watch(repo: InvocationRepo, mgr: Arc<SessionManager>, id: Uuid, session: Uuid) {
    let mut after = 0u64;
    let mut failures = 0u32;
    loop {
        tokio::time::sleep(POLL_EVERY).await;
        let Some(rt) = mgr.runtime(session) else {
            lost(
                &repo,
                id,
                "the dbt session ended while the command was running",
            )
            .await;
            return;
        };
        match poll(&rt, id, after).await {
            Ok(snap) => {
                failures = 0;
                if let Some(max) = snap
                    .get("lines")
                    .and_then(Value::as_array)
                    .and_then(|l| l.iter().filter_map(|x| x["seq"].as_u64()).max())
                {
                    after = after.max(max);
                }
                match apply(&repo, id, &snap).await {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "dbt: recording invocation progress failed")
                    }
                }
                let _ = mgr.touch(session).await;
            }
            Err(Some(404)) => {
                lost(&repo, id, "the session server no longer knows this command").await;
                return;
            }
            Err(_) => {
                failures += 1;
                if failures >= MAX_POLL_FAILURES {
                    lost(&repo, id, "the session server stopped answering").await;
                    return;
                }
            }
        }
    }
}

pub type LogStream = axum::response::Sse<
    axum::response::sse::KeepAliveStream<
        futures_util::stream::BoxStream<
            'static,
            Result<axum::response::sse::Event, std::convert::Infallible>,
        >,
    >,
>;

const LOG_PAGE: i64 = 500;
const TAIL_EVERY: Duration = Duration::from_millis(500);

/// `text/event-stream` over the stored log: one event per line (`id` is the `seq`, so a browser
/// reconnect resumes by itself), then `event: end` once the invocation has ended and every line
/// has been sent. A finished invocation is replayed in full.
pub fn log_stream(repo: InvocationRepo, id: Uuid, after: u64) -> LogStream {
    use axum::response::sse::{Event, KeepAlive};
    use futures_util::StreamExt;
    struct S {
        repo: InvocationRepo,
        id: Uuid,
        after: u64,
        queue: std::collections::VecDeque<Event>,
        ended: bool,
    }
    let init = S {
        repo,
        id,
        after,
        queue: Default::default(),
        ended: false,
    };
    let stream = futures_util::stream::unfold(init, |mut s| async move {
        loop {
            if let Some(ev) = s.queue.pop_front() {
                return Some((Ok(ev), s));
            }
            if s.ended {
                return None;
            }
            // Status first, lines second: the watcher writes lines before it ends the row, so a
            // terminal status followed by an empty page means the log is complete.
            let done = match s.repo.status_of(s.id).await {
                Ok(Some(st)) => is_terminal(st),
                _ => true, // the row is gone or unreadable: stop rather than spin
            };
            match s.repo.logs_after(s.id, s.after, LOG_PAGE).await {
                Ok(lines) if !lines.is_empty() => {
                    for l in lines {
                        s.after = l.seq;
                        if let Ok(ev) = Event::default().id(l.seq.to_string()).json_data(&l) {
                            s.queue.push_back(ev);
                        }
                    }
                }
                Ok(_) if done => {
                    s.ended = true;
                    s.queue.push_back(Event::default().event("end").data("end"));
                }
                Ok(_) => tokio::time::sleep(TAIL_EVERY).await,
                Err(_) => {
                    s.ended = true;
                    s.queue
                        .push_back(Event::default().event("end").data("error"));
                }
            }
        }
    });
    axum::response::Sse::new(stream.boxed()).keep_alive(KeepAlive::default())
}
