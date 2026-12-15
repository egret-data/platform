//! Backfills: the plan (P4.4). A plan decides, for each partition of a range, whether a backfill
//! would build it, skip it or find it blocked, and signs that decision into a token the create
//! step must present. Nothing here writes.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use egret_dbt_api::*;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::run_store::RunRepo;
use egret_core::http::ApiError;

/// Most partitions one backfill may hold.
pub const MAX_RANGE: i64 = 366;
/// The most partitions a backfill runs at once, until pools say otherwise.
pub const MAX_PARALLEL: i32 = 8;
/// How long a plan token is good for.
pub const TOKEN_TTL_MIN: i64 = 15;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(egret_core::Error::Internal(e.into()))
}

fn day(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// What a plan token vouches for: the request as the plan read it (a missing `mode` is already
/// `all`), who asked, and a digest of what was decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub project: Uuid,
    pub pipeline: String,
    pub env: Uuid,
    pub release: Uuid,
    pub user: Uuid,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub mode: DbtBackfillMode,
    pub select_override: Option<String>,
    pub full_refresh: bool,
    pub max_parallel: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub request: Request,
    /// Digest of the per-partition decisions.
    pub state: String,
    pub exp: i64,
    /// Makes each plan's token its own: a create spends it, once.
    pub jti: Uuid,
}

/// Why a token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    /// Not a token this server signed, or another caller's.
    Invalid,
    /// Older than 15 minutes.
    Expired,
    /// Signed for a different request.
    Mismatch,
    /// The request is the same but the partitions are no longer as they were.
    Stale,
}

impl From<TokenError> for DbtHttpError {
    fn from(e: TokenError) -> Self {
        match e {
            TokenError::Invalid => DbtHttpError::PlanTokenInvalid,
            TokenError::Expired => DbtHttpError::PlanExpired,
            TokenError::Mismatch => DbtHttpError::PlanMismatch,
            TokenError::Stale => DbtHttpError::PlanStale,
        }
    }
}

fn mac(key: &[u8], body: &[u8]) -> Hmac<Sha256> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac takes any key length");
    m.update(body);
    m
}

pub fn sign(
    key: &[u8],
    request: &Request,
    state: &str,
    now: DateTime<Utc>,
) -> (String, DateTime<Utc>) {
    let expires = now + Duration::minutes(TOKEN_TTL_MIN);
    let claims = Claims {
        request: request.clone(),
        state: state.to_string(),
        exp: expires.timestamp(),
        jti: Uuid::new_v4(),
    };
    let body = serde_json::to_vec(&claims).expect("claims serialise");
    let tag = mac(key, &body).finalize().into_bytes();
    (
        format!("{}.{}", B64.encode(&body), B64.encode(tag)),
        expires,
    )
}

/// The id of a token that [`verify`] accepted: what a create spends.
pub fn token_id(token: &str) -> Option<Uuid> {
    let body = B64.decode(token.split_once('.')?.0).ok()?;
    Some(serde_json::from_slice::<Claims>(&body).ok()?.jti)
}

/// Reads a token: signature first, then the caller, expiry and request, and last the state.
pub fn verify(
    key: &[u8],
    token: &str,
    request: &Request,
    state: &str,
    now: DateTime<Utc>,
) -> Result<(), TokenError> {
    let (body, tag) = token.split_once('.').ok_or(TokenError::Invalid)?;
    let body = B64.decode(body).map_err(|_| TokenError::Invalid)?;
    let tag = B64.decode(tag).map_err(|_| TokenError::Invalid)?;
    mac(key, &body)
        .verify_slice(&tag)
        .map_err(|_| TokenError::Invalid)?;
    let claims: Claims = serde_json::from_slice(&body).map_err(|_| TokenError::Invalid)?;
    if claims.request.user != request.user || claims.request.project != request.project {
        return Err(TokenError::Invalid);
    }
    if claims.exp < now.timestamp() {
        return Err(TokenError::Expired);
    }
    if &claims.request != request {
        return Err(TokenError::Mismatch);
    }
    if claims.state != state {
        return Err(TokenError::Stale);
    }
    Ok(())
}

/// A selector the runner will accept, checked when the backfill is planned, not when its tenth
/// day fails.
pub fn check_selector(s: &str) -> DbtResult<()> {
    crate::argv::check_select(s, "select_override")
        .map_err(|_| ApiError::Domain(DbtHttpError::SelectOverrideInvalid))
}

/// The days `from..=to`, once the range is known to be one a pipeline can have: not backwards,
/// at most [`MAX_RANGE`] days, not before the pipeline's `start` and not after today in its zone.
pub fn days(
    from: NaiveDate,
    to: NaiveDate,
    p: &DbtPipelinePartition,
    now: DateTime<Utc>,
) -> DbtResult<Vec<NaiveDate>> {
    if from > to {
        return Err(ApiError::Domain(DbtHttpError::PartitionInvalid));
    }
    let today = p
        .timezone
        .parse::<chrono_tz::Tz>()
        .map(|tz| now.with_timezone(&tz).date_naive())
        .map_err(|_| ApiError::Domain(DbtHttpError::PartitionInvalid))?;
    if from < p.start || to > today {
        return Err(ApiError::Domain(DbtHttpError::PartitionInvalid));
    }
    if (to - from).num_days() + 1 > MAX_RANGE {
        return Err(ApiError::Domain(DbtHttpError::RangeTooLarge));
    }
    Ok(from.iter_days().take_while(|d| *d <= to).collect())
}

/// The partition a `wait_asset` step of the file needs for `key`.
fn awaited(step: &DbtPipelineStepDto, key: NaiveDate) -> Option<(String, String)> {
    let asset = step.params.get("asset").and_then(Value::as_str)?;
    let previous = step.params.get("partition").and_then(Value::as_str) == Some("previous");
    let k = if previous { key.pred_opt()? } else { key };
    Some((asset.to_string(), day(k)))
}

/// Which partitions the pipeline already built on this release in the environment.
async fn built(
    repo: &RunRepo,
    env: Uuid,
    pipeline: &str,
    release: Uuid,
    keys: &[String],
) -> DbtResult<HashSet<String>> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT partition_key FROM dbt.partition_state \
          WHERE environment_id = $1 AND pipeline = $2 AND release_id = $3 \
            AND status = 'ready' AND partition_key = ANY($4)",
    )
    .bind(env)
    .bind(pipeline)
    .bind(release)
    .bind(keys)
    .fetch_all(&repo.db().pool)
    .await
    .map_err(internal)?;
    Ok(rows.into_iter().collect())
}

/// What a backfill in `mode` does with each day. `all` builds every one. `missing` skips a day
/// that already succeeded on this release (`already_built`), and blocks one whose `wait_asset`
/// upstream is not published yet (`asset_not_ready`, naming the asset and its partition).
pub async fn decide(
    repo: &RunRepo,
    env: Uuid,
    spec: &DbtPipelineSpec,
    release: Uuid,
    mode: DbtBackfillMode,
    range: &[NaiveDate],
) -> DbtResult<Vec<DbtPlanPartition>> {
    let keys: Vec<String> = range.iter().map(|d| day(*d)).collect();
    let done = if mode == DbtBackfillMode::Missing {
        built(repo, env, &spec.name, release, &keys).await?
    } else {
        HashSet::new()
    };
    let waits: Vec<&DbtPipelineStepDto> = spec
        .steps
        .iter()
        .filter(|s| s.step_type == DbtStepType::WaitAsset)
        .collect();
    let mut out = Vec::with_capacity(range.len());
    for (d, key) in range.iter().zip(keys) {
        let mut p = DbtPlanPartition {
            key: key.clone(),
            action: DbtPlanAction::Build,
            reason: None,
            blocked_by: None,
            skip_models: vec![],
        };
        if mode == DbtBackfillMode::Missing {
            if done.contains(&key) {
                p.action = DbtPlanAction::Skip;
                p.reason = Some(DbtPlanReason::AlreadyBuilt);
            } else {
                for w in &waits {
                    let Some((asset, part)) = awaited(w, *d) else {
                        continue;
                    };
                    if !repo
                        .asset_published(env, &asset, &part)
                        .await
                        .map_err(ApiError::from)?
                    {
                        p.action = DbtPlanAction::Blocked;
                        p.reason = Some(DbtPlanReason::AssetNotReady);
                        p.blocked_by = Some(DbtPlanBlockedBy {
                            asset,
                            partition: part,
                        });
                        break;
                    }
                }
            }
        }
        out.push(p);
    }
    Ok(out)
}

/// A digest of the decisions and the release they were made on.
pub fn state_digest(release: Uuid, parts: &[DbtPlanPartition]) -> String {
    let mut h = Sha256::new();
    h.update(release.as_bytes());
    for p in parts {
        h.update(format!(
            "|{}:{:?}:{:?}:{}",
            p.key,
            p.action,
            p.reason,
            p.blocked_by
                .as_ref()
                .map(|b| format!("{}@{}", b.asset, b.partition))
                .unwrap_or_default()
        ));
    }
    hex::encode(h.finalize())
}

pub fn counts(parts: &[DbtPlanPartition]) -> (i32, i32, i32) {
    let n = |a| parts.iter().filter(|p| p.action == a).count() as i32;
    (
        n(DbtPlanAction::Build),
        n(DbtPlanAction::Skip),
        n(DbtPlanAction::Blocked),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> Request {
        Request {
            project: Uuid::from_u128(1),
            pipeline: "daily".into(),
            env: Uuid::from_u128(2),
            release: Uuid::from_u128(3),
            user: Uuid::from_u128(4),
            from: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            to: NaiveDate::from_ymd_opt(2026, 3, 5).unwrap(),
            mode: DbtBackfillMode::default(),
            select_override: None,
            full_refresh: false,
            max_parallel: 1,
        }
    }

    #[test]
    fn an_omitted_mode_is_all_before_it_is_signed() {
        let body: DbtBackfillPlanRequest = serde_json::from_value(serde_json::json!({
            "env": Uuid::nil(), "from": "2026-03-01", "to": "2026-03-05"
        }))
        .unwrap();
        assert_eq!(body.mode, DbtBackfillMode::All);
        let mut a = req();
        a.mode = body.mode;
        let mut b = req();
        b.mode = DbtBackfillMode::All;
        assert_eq!(a, b);
    }

    #[test]
    fn a_token_is_good_for_its_request_its_caller_and_fifteen_minutes() {
        let key = b"k";
        let now = Utc::now();
        let (t, exp) = sign(key, &req(), "s1", now);
        assert_eq!(exp, now + Duration::minutes(15));
        assert_eq!(verify(key, &t, &req(), "s1", now), Ok(()));
        assert_eq!(
            verify(key, &t, &req(), "s2", now),
            Err(TokenError::Stale),
            "a partition published since"
        );
        let mut other = req();
        other.mode = DbtBackfillMode::Missing;
        assert_eq!(
            verify(key, &t, &other, "s1", now),
            Err(TokenError::Mismatch)
        );
        let mut who = req();
        who.user = Uuid::from_u128(9);
        assert_eq!(verify(key, &t, &who, "s1", now), Err(TokenError::Invalid));
        assert_eq!(
            verify(key, &t, &req(), "s1", now + Duration::minutes(16)),
            Err(TokenError::Expired)
        );
        assert_eq!(
            verify(b"other", &t, &req(), "s1", now),
            Err(TokenError::Invalid)
        );
        assert_eq!(
            verify(key, "x.y", &req(), "s1", now),
            Err(TokenError::Invalid)
        );
    }

    #[test]
    fn the_range_is_bounded_and_inside_the_pipeline_life() {
        let p = DbtPipelinePartition {
            kind: DbtPartitionKind::Daily,
            timezone: "UTC".into(),
            start: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            partition_var: None,
        };
        let now = "2026-06-01T00:00:00Z".parse().unwrap();
        let d = |n: u32| NaiveDate::from_ymd_opt(2026, 1, n).unwrap();
        assert_eq!(days(d(3), d(3), &p, now).unwrap().len(), 1);
        assert!(days(d(3), d(2), &p, now).is_err());
        assert!(days(
            NaiveDate::from_ymd_opt(2025, 12, 31).unwrap(),
            d(2),
            &p,
            now
        )
        .is_err());
        assert!(days(d(1), d(7), &p, "2026-01-03T00:00:00Z".parse().unwrap()).is_err());
        assert!(days(
            d(1),
            d(1) + Duration::days(366),
            &p,
            now + Duration::days(400)
        )
        .is_err());
        assert_eq!(
            days(
                d(1),
                d(1) + Duration::days(365),
                &p,
                now + Duration::days(400)
            )
            .unwrap()
            .len(),
            366
        );
    }
}
