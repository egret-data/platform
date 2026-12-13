//! Forwarding the file and git routes to the session server.
//!
//! The route has already checked `dbt:develop`. Here the project is resolved inside the
//! caller's workspace, the session is the CALLER's own (another user's is simply absent), and
//! the call carries that session's bearer, which only egret holds. Credentials are decrypted
//! per call, only for the routes that talk to the remote (init, pull, push, prune), and are
//! sent in the request body, never logged.

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::git::{self, GitCredential};
use crate::projects;
use crate::routes::DbtState;
use crate::sessions::{Runtime, SessionManager};

const CALL_TIMEOUT: Duration = Duration::from_secs(240);

/// The caller's ready session, the project it belongs to and how to reach it.
pub struct Target {
    session: DbtSessionDto,
    project: DbtProjectDto,
    rt: Runtime,
    client: reqwest::Client,
    ws: Uuid,
    user_email: String,
    mgr: std::sync::Arc<SessionManager>,
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        // Session traffic goes straight to the pod, whatever HTTP(S)_PROXY says.
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CALL_TIMEOUT)
        .build()
        .expect("static client config")
}

fn not_ready() -> ApiError<DbtHttpError> {
    ApiError::Domain(DbtHttpError::SessionNotReady)
}

fn tls_failed() -> ApiError<DbtHttpError> {
    ApiError::Domain(DbtHttpError::SessionTlsFailed)
}

fn manager(st: &DbtState) -> DbtResult<&std::sync::Arc<SessionManager>> {
    st.studio
        .as_ref()
        .ok_or(ApiError::Domain(DbtHttpError::NotConfigured))
}

/// Resolve and (once per session) clone the working copy.
/// `touch` = count this call as user activity. Background polling passes `false`, so an open
/// but idle tab does not keep the pod alive.
pub(crate) async fn resolve(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    touch: bool,
) -> DbtResult<Target> {
    let mgr = manager(st)?;
    let ws = ctx.workspace_id.0;
    let p = st.projects.get(ws, project).await?;
    let (session, pod_ref) = mgr
        .current_with_pod(project, ctx.principal.user_id.0)
        .await?
        .ok_or_else(|| Error::NotFound("no dbt session for this project".into()))?;
    if session.state != DbtSessionState::Ready {
        // Only a session that is over loses its runtime. One still coming up (`starting`,
        // `provisioning`) is about to be `ready`; dropping the runtime now would leave it
        // `ready` with nothing to proxy to, which a subprocess launcher cannot rebuild.
        if !matches!(
            session.state,
            DbtSessionState::Starting | DbtSessionState::Provisioning
        ) {
            mgr.forget(session.id);
        }
        return Err(not_ready());
    }
    let rt = mgr
        .runtime_or_adopt(session.id, pod_ref.as_deref())
        .await
        .ok_or_else(not_ready)?;
    if touch {
        let _ = mgr.touch(session.id).await;
    }
    let client = rt.client.clone();
    let t = Target {
        session,
        project: p,
        rt,
        client,
        ws,
        user_email: ctx.principal.email.clone(),
        mgr: mgr.clone(),
    };
    let mut done = t.rt.init.lock().await;
    if !*done {
        let remote = remote_spec(st, &t).await?;
        let body = json!({
            "repo_url": t.project.repo_url,
            "branch": t.project.default_branch,
            "subdirectory": t.project.subdirectory,
            "remote": remote,
        });
        let v = match t.send(Method::POST, "/init", &[], Some(body), false).await {
            Ok(v) => v,
            Err(ApiError::Domain(
                e @ (DbtHttpError::SubdirectoryNotFound
                | DbtHttpError::DefaultBranchNotFound
                | DbtHttpError::CloneFailed(_)),
            )) => {
                // The project cannot be opened as configured: say so on the session instead
                // of leaving a `ready` one whose every call fails.
                let mut why = format!("{}: {}", e.code(), e.message());
                if matches!(e, DbtHttpError::SubdirectoryNotFound) {
                    // Which path and which branch were looked for: the first thing to check.
                    why.push_str(&format!(
                        " (subdirectory '{}', branch '{}')",
                        t.project.subdirectory, t.project.default_branch
                    ));
                }
                let _ = mgr.fail_ready(t.session.id, &why).await;
                return Err(ApiError::Domain(e));
            }
            Err(e) => return Err(e),
        };
        if let Some(ver) = v.get("dbt_version").and_then(Value::as_str) {
            let _ = mgr.record_version(t.session.id, ver).await;
        }
        let warning = v.get("warning").and_then(Value::as_str).map(str::to_owned);
        *t.rt.warning.lock().unwrap_or_else(|p| p.into_inner()) = warning;
        *done = true;
    }
    drop(done);
    Ok(t)
}

/// How long [`init_when_ready`] waits for a start to reach `ready` (launch plus provisioning).
const INIT_WAIT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Clones the working copy as soon as the session is `ready`, so a project that cannot be opened
/// as configured (missing subdirectory or branch, no access) fails the session at Start and not at
/// the first file read (#1172). [`resolve`] does the work and fails the session itself; every other
/// outcome (the session stopped or failed meanwhile, a replica restart) is left to the lazy
/// clone of the first call, which stays as the fallback.
pub(crate) async fn init_when_ready(st: DbtState, ctx: WorkspaceContext, project: Uuid) {
    let Ok(mgr) = manager(&st) else { return };
    let user = ctx.principal.user_id.0;
    let deadline = std::time::Instant::now() + INIT_WAIT;
    loop {
        match mgr.current(project, user).await {
            Ok(Some(s)) => match s.state {
                DbtSessionState::Ready => {
                    match resolve(&st, &ctx, project, false).await {
                        Ok(_) => {}
                        // The project cannot be opened: `resolve` already failed the session
                        // with the reason, which is what the user sees.
                        Err(ApiError::Domain(
                            DbtHttpError::SubdirectoryNotFound
                            | DbtHttpError::DefaultBranchNotFound
                            | DbtHttpError::CloneFailed(_),
                        )) => {}
                        // Anything else (pod unreachable, session gone) is left to the lazy
                        // clone of the first call, but not silently.
                        Err(e) => tracing::warn!(
                            %project,
                            error = ?e,
                            "dbt session: the clone at ready did not finish; the first call will retry"
                        ),
                    }
                    return;
                }
                DbtSessionState::Starting | DbtSessionState::Provisioning => {}
                _ => return,
            },
            _ => return,
        }
        if std::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// Registers the credential and the address the egress guard approved with the pod's git sidecar
/// and returns the opaque grant the session server passes back to it (#1002). The credential goes
/// egret -> sidecar directly, with the sidecar's own token; the session server container, which
/// runs dbt, never receives it.
async fn remote_spec(st: &DbtState, t: &Target) -> DbtResult<Value> {
    let pin = match git::vet_remote(&t.project.repo_url, &st.egress_policy, &*st.resolver).await {
        Ok(p) => p,
        Err(git::VetError::Blocked) => {
            return Err(ApiError::Domain(DbtHttpError::RepoHostBlocked));
        }
        Err(git::VetError::Unresolvable) => {
            return Err(Error::InvalidInput("the repository host does not resolve".into()).into());
        }
    };
    let credential = match t.project.git_secret_id {
        None => Value::Null,
        Some(sid) => match projects::credential(st, t.ws, sid).await {
            Ok(Some(GitCredential::Basic { username, password })) => {
                json!({"kind": "basic", "username": username, "password": password})
            }
            Ok(Some(GitCredential::SshKey(key))) => json!({"kind": "ssh", "key": key}),
            Ok(None) => Value::Null,
            Err(e) => return Err(Error::InvalidInput(e).into()),
        },
    };
    let grant = json!({
        "url": t.project.repo_url,
        "credential": credential,
        // The branch gitd itself refuses to push: fixed here, not by the caller of an op.
        "default_branch": t.project.default_branch,
        "pin": {"ip": pin.ip.to_string(), "host": pin.host.host, "port": pin.host.port, "ssh": pin.host.ssh},
    });
    let resp = t
        .client
        .post(format!("{}/grants", t.rt.git_endpoint))
        .bearer_auth(&t.rt.git_bearer)
        .json(&grant)
        .send()
        .await;
    let v: Value = match resp {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        Ok(r) => {
            return Err(Error::Internal(anyhow::anyhow!(
                "git sidecar refused the grant: {}",
                r.status()
            ))
            .into());
        }
        Err(e) if crate::tls::is_tls_failure(&e) => {
            let _ = t.mgr.mark_tls_failed(t.session.id).await;
            return Err(tls_failed());
        }
        Err(e) if e.is_connect() => {
            let _ = t.mgr.mark_unreachable(t.session.id).await;
            return Err(not_ready());
        }
        Err(e) => {
            return Err(Error::Internal(anyhow::anyhow!(
                "git sidecar unreachable: {}",
                e.without_url()
            ))
            .into());
        }
    };
    let handle = v
        .get("grant")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("git sidecar sent no grant")))?;
    Ok(json!({ "grant": handle }))
}

impl Target {
    pub(crate) fn session_id(&self) -> Uuid {
        self.session.id
    }
    pub(crate) fn defer(&self) -> Option<&DbtSessionDeferDto> {
        self.session.defer.as_ref()
    }
    pub(crate) async fn set_defer(
        &self,
        env: Option<Uuid>,
        run: Option<Uuid>,
        at: Option<chrono::DateTime<chrono::Utc>>,
    ) -> egret_core::Result<()> {
        self.mgr.set_defer(self.session.id, env, run, at).await
    }
    pub(crate) fn project(&self) -> &DbtProjectDto {
        &self.project
    }
    pub(crate) fn personal_schema(&self) -> Option<&str> {
        self.session.personal_schema.as_deref()
    }

    fn ctx_header(&self) -> String {
        use base64::Engine as _;
        let name = self.user_email.split('@').next().unwrap_or("dbt");
        let c = json!({
            "default_branch": self.project.default_branch,
            "subdirectory": self.project.subdirectory,
            "author": {"name": name, "email": self.user_email},
        });
        base64::engine::general_purpose::STANDARD.encode(c.to_string())
    }

    pub(crate) async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        ctx_header: bool,
    ) -> DbtResult<Value> {
        let mut rb = self
            .client
            .request(method, format!("{}{}", self.rt.endpoint, path))
            .bearer_auth(&self.rt.bearer)
            .query(query);
        if ctx_header {
            rb = rb.header("X-Egret-Ctx", self.ctx_header());
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = match rb.send().await {
            Ok(r) => r,
            Err(e) if crate::tls::is_tls_failure(&e) => {
                // The pod does not accept (or egret does not accept) the certificates: not a
                // network blip. Fail the session so "Reopen session" starts a fresh pod.
                let _ = self.mgr.mark_tls_failed(self.session.id).await;
                return Err(tls_failed());
            }
            Err(e) if e.is_connect() => {
                // Nothing listens any more: the pod died. Fail the session so the UI offers a
                // restart instead of a ready session that never answers.
                let _ = self.mgr.mark_unreachable(self.session.id).await;
                return Err(not_ready());
            }
            Err(e) => {
                // Hung or broken mid-call; the message must not carry the endpoint.
                return Err(Error::Internal(anyhow::anyhow!(
                    "session server unreachable: {}",
                    e.without_url()
                ))
                .into());
            }
        };
        let status = resp.status().as_u16();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!("session server read failed: {e}")))?;
        let v: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        if (200..300).contains(&status) {
            return Ok(v);
        }
        // No manifest yet (nothing compiled in this session) is the normal state of a fresh
        // Studio session, not an error: the editor asks for the index as soon as it opens. An
        // empty index lets the client treat it as "no suggestions" without a failed request in
        // the browser console.
        if path == "/manifest/index"
            && status == 404
            && v.get("code").and_then(Value::as_str) == Some("manifest_not_found")
        {
            return Ok(json!({"nodes": [], "macros": []}));
        }
        let code = v.get("code").and_then(Value::as_str).unwrap_or("");
        // The pod names the models a preview needs built first.
        if (status, code) == (409, "upstream_not_built") {
            let missing: Vec<String> = v
                .get("missing")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|n| crate::argv::is_model_name(n))
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if !missing.is_empty() {
                return Err(ApiError::Domain(DbtHttpError::UpstreamNotBuilt(missing)));
            }
        }
        Err(map_error(
            path,
            status,
            code,
            v.get("error")
                .and_then(Value::as_str)
                .unwrap_or("request failed"),
        ))
    }
}

/// What the user may be told about a failed clone: one of a few fixed phrases.
fn clone_failure_reason(git: &str) -> &'static str {
    let m = git.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    if has(&[
        "could not read username",
        "could not read password",
        "authentication failed",
        "permission denied",
        "publickey",
        "invalid username or password",
        "http basic: access denied",
        "returned error: 401",
        "returned error: 403",
    ]) {
        "git clone failed: authentication"
    } else if has(&["not found", "does not exist", "returned error: 404"]) {
        "git clone failed: repository not found or not accessible"
    } else if has(&[
        "could not resolve host",
        "connection refused",
        "connection timed out",
        "timed out",
        "network is unreachable",
        "unable to access",
    ]) {
        "git clone failed: the repository host could not be reached"
    } else {
        "git clone failed"
    }
}

/// A session-server failure as the API error the route contract documents.
fn map_error(path: &str, status: u16, code: &str, msg: &str) -> ApiError<DbtHttpError> {
    let msg = msg.to_string();
    match (status, code) {
        // The first clone failed (bad or missing credential, no such repository, unreachable
        // host). Only a fixed reason leaves here: git's own line names the host and the user.
        (422, "git_failed") if path == "/init" => {
            ApiError::Domain(DbtHttpError::CloneFailed(clone_failure_reason(&msg)))
        }
        (409, "file_changed") => ApiError::Domain(DbtHttpError::FileChanged),
        (409, "session_busy") => ApiError::Domain(DbtHttpError::SessionBusy),
        (409, "not_initialised") => not_ready(),
        (422, "default_branch_not_found") => ApiError::Domain(DbtHttpError::DefaultBranchNotFound),
        (422, "subdirectory_not_found") => ApiError::Domain(DbtHttpError::SubdirectoryNotFound),
        (409, _) => Error::Conflict(msg).into(),
        (422, "protected_branch") => ApiError::Domain(DbtHttpError::ProtectedBranch),
        (404, _) => Error::NotFound(msg).into(),
        (400 | 413 | 422, _) => Error::InvalidInput(msg).into(),
        // 401 here is egret's own bug (wrong bearer), 5xx is the pod's: neither is the caller's.
        _ => Error::Internal(anyhow::anyhow!("session server answered {status} {code}")).into(),
    }
}

pub struct Call<'a> {
    pub method: Method,
    pub path: &'a str,
    pub query: Vec<(&'a str, String)>,
    pub body: Option<Value>,
    /// Add the decrypted credential and pin (`remote`) to the body.
    pub remote: bool,
    /// Counts as user activity (default). Polling sets `false`.
    pub touch: bool,
}

impl<'a> Call<'a> {
    pub fn get(path: &'a str) -> Self {
        Self {
            method: Method::GET,
            path,
            query: vec![],
            body: None,
            remote: false,
            touch: true,
        }
    }
    pub fn passive(mut self) -> Self {
        self.touch = false;
        self
    }
    pub fn with(mut self, method: Method) -> Self {
        self.method = method;
        self
    }
    pub fn q(mut self, k: &'a str, v: impl Into<String>) -> Self {
        self.query.push((k, v.into()));
        self
    }
    pub fn body<T: serde::Serialize>(mut self, b: &T) -> Self {
        self.body = Some(serde_json::to_value(b).unwrap_or(Value::Null));
        self
    }
    pub fn remote(mut self) -> Self {
        self.remote = true;
        self
    }
}

/// Run one call against the caller's session and decode the answer.
pub async fn forward<T: DeserializeOwned>(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    call: Call<'_>,
) -> DbtResult<T> {
    let v = forward_raw(st, ctx, project, call).await?;
    serde_json::from_value(v).map_err(|e| {
        Error::Internal(anyhow::anyhow!("unexpected session server reply: {e}")).into()
    })
}

pub async fn forward_raw(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    call: Call<'_>,
) -> DbtResult<Value> {
    let t = resolve(st, ctx, project, call.touch).await?;
    let mut body = call.body;
    if call.remote {
        let r = remote_spec(st, &t).await?;
        let mut b = body.unwrap_or_else(|| json!({}));
        if let Some(o) = b.as_object_mut() {
            o.insert("remote".into(), r);
        }
        body = Some(b);
    }
    t.send(call.method, call.path, &call.query, body, true)
        .await
}

/// Audit a mutation of the working copy or the remote.
pub fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, project: Uuid, detail: Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_project",
        Some(project.to_string()),
        detail,
    ));
}

/// Fill `branch` and `git` of a ready session from the pod's git status. Best effort: a pod
/// that is not cloned yet or does not answer leaves them empty rather than failing the poll.
pub async fn fill_summary(st: &DbtState, ctx: &WorkspaceContext, dto: &mut DbtSessionDto) {
    if dto.state != DbtSessionState::Ready {
        return;
    }
    let Some(mgr) = st.studio.as_ref() else {
        return;
    };
    let Some(rt) = mgr.runtime(dto.id) else {
        return;
    };
    // Only after the first proxied call cloned the working copy; polling must not clone.
    if !rt.init.try_lock().map(|g| *g).unwrap_or(false) {
        return;
    }
    dto.warning = rt.warning.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if let Ok(status) =
        forward::<DbtGitStatusDto>(st, ctx, dto.project_id, Call::get("/git/status").passive())
            .await
    {
        dto.branch = Some(status.branch.clone());
        dto.git = Some(DbtGitSummaryDto {
            branch: status.branch,
            protected_branch: status.protected_branch,
            ahead: status.ahead,
            behind: status.behind,
            changed: status.changes.len() as u32,
        });
    }
}
