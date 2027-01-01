//! The git host's webhook. Public and anonymous: the HMAC of the raw body under the project's
//! webhook secret is the only credential. Everything that is not a valid signature for a project
//! that exists and has a webhook answers the same 404, so the route tells a stranger nothing.
//!
//! The payload only says which pull request moved; the state that is stored is read back from
//! the host with the project's own token, so a signed body cannot write anything the host does
//! not hold. Pull requests from forks are never adopted (no CI runs their code), and a delivery
//! for another repository than the project's is ignored.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::DbtWebhookAck;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use uuid::Uuid;

use crate::error::DbtResult;
use crate::routes::DbtState;

/// Per project and window: signed deliveries are counted in one bucket and requests that fail
/// authentication in another, so forged traffic cannot use up the budget of the real host.
const RATE_LIMIT: u32 = 300;
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// Projects remembered by the limiter; a flood of made-up ids cannot grow it past this.
const LIMITER_CAP: usize = 10_000;

/// Kill switch and rate limiter of the public route. Clones share state.
#[derive(Clone)]
pub struct Hooks {
    enabled: Arc<AtomicBool>,
    windows: Arc<Mutex<HashMap<Uuid, (Instant, u32)>>>,
    /// Requests that failed authentication.
    bad: Arc<Mutex<HashMap<Uuid, (Instant, u32)>>>,
}

impl Hooks {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(enabled)),
            windows: Arc::default(),
            bad: Arc::default(),
        }
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// `false` when `project` is over its budget of signed deliveries for this window.
    fn admit(&self, project: Uuid) -> bool {
        Self::count(&self.windows, project)
    }

    /// `false` when `project` is over its budget of failed authentications for this window.
    fn admit_bad(&self, project: Uuid) -> bool {
        Self::count(&self.bad, project)
    }

    fn count(windows: &Mutex<HashMap<Uuid, (Instant, u32)>>, project: Uuid) -> bool {
        let now = Instant::now();
        let mut w = windows.lock().unwrap_or_else(|e| e.into_inner());
        if w.len() >= LIMITER_CAP && !w.contains_key(&project) {
            w.retain(|_, (t, _)| now.duration_since(*t) < RATE_WINDOW);
            if w.len() >= LIMITER_CAP {
                return false;
            }
        }
        let e = w.entry(project).or_insert((now, 0));
        if now.duration_since(e.0) >= RATE_WINDOW {
            *e = (now, 0);
        }
        e.1 += 1;
        e.1 <= RATE_LIMIT
    }
}

fn not_found() -> ApiError<crate::error::DbtHttpError> {
    Error::NotFound("not found".into()).into()
}

/// The answer to a request that failed authentication: the one 404, or 429 once this project's
/// failed-authentication budget for the window is spent.
fn refused(st: &DbtState, project: Uuid) -> ApiError<crate::error::DbtHttpError> {
    if st.hooks.admit_bad(project) {
        not_found()
    } else {
        Error::TooManyRequests.into()
    }
}

fn signature_ok(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(hex) = header.strip_prefix("sha256=") else {
        return false;
    };
    let Ok(sig) = hex::decode(hex) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}

fn ack(outcome: &str) -> DbtWebhookAck {
    DbtWebhookAck {
        outcome: outcome.to_string(),
    }
}

pub async fn handle(
    st: &DbtState,
    slug: &str,
    project: Uuid,
    headers: &HeaderMap,
    body: &[u8],
) -> DbtResult<DbtWebhookAck> {
    if !st.hooks.enabled() {
        return Err(not_found());
    }
    let keys = st.changes.hook_keys(slug, project).await?;
    let header = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let Some(keys) = keys else {
        // Same work as a real check, so the answer's timing does not tell the cases apart.
        let _ = signature_ok("unknown", body, header);
        return Err(refused(st, project));
    };
    let ws = keys.workspace_id;
    let mut ok = false;
    for id in [keys.current, keys.previous].into_iter().flatten() {
        if let Ok(secret) = st.secrets.resolve_plaintext(Some(ws), id).await {
            ok |= signature_ok(&secret, body, header);
        }
    }
    if !ok {
        return Err(refused(st, project));
    }
    // Authenticated: the real host's own budget.
    if !st.hooks.admit(project) {
        return Err(Error::TooManyRequests.into());
    }

    // Authenticated from here on: errors may be specific.
    let event = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let delivery = headers
        .get("x-github-delivery")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if delivery.is_empty() || delivery.len() > 100 || !delivery.is_ascii() {
        return Err(not_found());
    }
    if !st.changes.claim_delivery(project, delivery, event).await? {
        return Ok(ack("duplicate"));
    }
    match process(st, ws, project, event, body).await {
        Ok(outcome) => {
            st.changes
                .finish_delivery(project, delivery, outcome)
                .await?;
            Ok(ack(outcome))
        }
        Err(e) => {
            // Not handled: let the host's retry through.
            let _ = st.changes.release_delivery(project, delivery).await;
            Err(e)
        }
    }
}

async fn process(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    event: &str,
    body: &[u8],
) -> DbtResult<&'static str> {
    if !matches!(event, "pull_request" | "pull_request_review") {
        // `ping` and everything else we did not subscribe to.
        return Ok("ignored");
    }
    let review_event = event == "pull_request_review";
    let v: serde_json::Value = serde_json::from_slice(body)
        .map_err(|_| Error::InvalidInput("the payload is not JSON".into()))?;
    let action = v["action"].as_str().unwrap_or("");
    let wanted = if review_event {
        matches!(action, "submitted" | "dismissed" | "edited")
    } else {
        matches!(
            action,
            "opened"
                | "reopened"
                | "synchronize"
                | "edited"
                | "closed"
                | "ready_for_review"
                | "converted_to_draft"
        )
    };
    if !wanted {
        return Ok("ignored");
    }
    let Some(number) = v["pull_request"]["number"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
    else {
        return Err(Error::InvalidInput("no pull request number".into()).into());
    };
    let (host, repo, _) = crate::cr_api::open_host(st, ws, project).await?;
    let base = v["pull_request"]["base"]["repo"]["full_name"].as_str();
    let head = v["pull_request"]["head"]["repo"]["full_name"].as_str();
    // Another repository's delivery, or a fork's pull request: not ours to adopt.
    if base.is_none_or(|b| !b.eq_ignore_ascii_case(&repo)) {
        return Ok("ignored");
    }
    // The name alone does not prove the repository: it can have been made again.
    if st
        .other_repository(ws, project, v["repository"]["id"].as_i64())
        .await?
        || head.is_none_or(|h| !h.eq_ignore_ascii_case(&repo))
    {
        return Ok("ignored");
    }
    let pr = host
        .get_pr(&repo, number)
        .await
        .map_err(crate::cr_api::host_error)?;
    if pr.from_fork() {
        return Ok("ignored");
    }
    // The first sight of a merged pull request closes issues only through the webhook's own
    // merge message; every other message is `Other`.
    let heard = if !review_event
        && action == "closed"
        && v["pull_request"]["merged"].as_bool() == Some(true)
    {
        crate::planning::links::Heard::MergeDelivery
    } else {
        crate::planning::links::Heard::Other
    };
    let applied = st
        .apply_pr_settled(ws, project, &repo, &pr, None, None, heard, None)
        .await?;
    if review_event {
        // The payload only says that a review moved; what is stored is read back from the host.
        crate::review_api::sync_reviews(
            st,
            ws,
            project,
            &*host,
            &repo,
            applied.id,
            pr.number,
            &pr.head_sha,
        )
        .await;
    }
    Ok("accepted")
}
