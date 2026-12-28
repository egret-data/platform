//! Which rules each egret process answers Trino's OPA plugin from
//! (`policy.opa_replicas`): the OPA half of [`crate::plugin_downloads`].
//!
//! An engine on OPA holds no rules and polls nothing; it asks egret for every
//! decision, and any egret process may answer. So "version V is in force" is:
//! every process that may still answer holds the rules at V or later. Each
//! process reports the versions its held rules were READ at, never those it
//! has only seen, so a profile it could not rebuild does not count.
//!
//! A process that vanishes is waited for until its last report runs out
//! ([`COUNTS_FOR`]), one that stops in order for as long as it may still
//! answer ([`COUNTS_AFTER_STOP`]). A process that lives but cannot report
//! stops answering one [`REPORT_EVERY`] before its report runs out
//! (`egret_perm_compile::opa::cache`).
use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use crate::PolicyStoreError;

/// `waiting_on` when no process reports rules for the profile.
pub const NO_OPA_REPLICA: &str = "<no egret process answers this profile's OPA requests>";

/// How long a report counts. It is renewed every [`REPORT_EVERY`].
pub const COUNTS_FOR: Duration = Duration::from_secs(300);

/// How often an unchanged report is renewed.
pub const REPORT_EVERY: Duration = Duration::from_secs(60);

/// How long a process that was told to stop still counts: more than the 55 s
/// its open requests may take.
pub const COUNTS_AFTER_STOP: Duration = Duration::from_secs(90);

/// A profile and the `(policy, tag)` versions of the rules held for it; `None`
/// when none are held.
pub type Held = (i64, Option<(i64, i64)>);

/// Report what `replica` holds: exactly these profiles, for `counts_for`.
pub async fn report_opa_replica(
    pool: &PgPool,
    replica: Uuid,
    held: &[Held],
    counts_for: Duration,
) -> Result<(), PolicyStoreError> {
    let ids: Vec<i64> = held.iter().map(|(id, _)| *id).collect();
    let policies: Vec<Option<i64>> = held.iter().map(|(_, v)| v.map(|v| v.0)).collect();
    let tags: Vec<Option<i64>> = held.iter().map(|(_, v)| v.map(|v| v.1)).collect();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM policy.opa_replicas \
          WHERE (replica = $1 AND NOT service_id = ANY($2)) OR counts_until < now()",
    )
    .bind(replica)
    .bind(&ids)
    .execute(&mut *tx)
    .await?;
    // A profile deleted since it was read is left out.
    sqlx::query(
        "INSERT INTO policy.opa_replicas \
             (service_id, replica, policy_version, tag_version, counts_until) \
         SELECT h.id, $1, h.p, h.t, now() + $5 * interval '1 second' \
           FROM unnest($2::bigint[], $3::bigint[], $4::bigint[]) AS h(id, p, t) \
           JOIN policy.authz_services s ON s.id = h.id \
         ON CONFLICT (service_id, replica) DO UPDATE SET \
             policy_version = EXCLUDED.policy_version, tag_version = EXCLUDED.tag_version, \
             counts_until = EXCLUDED.counts_until",
    )
    .bind(replica)
    .bind(&ids)
    .bind(&policies)
    .bind(&tags)
    .bind(counts_for.as_secs_f64())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// `replica` is stopping: its rows count for [`COUNTS_AFTER_STOP`] more.
pub async fn opa_replica_stops(pool: &PgPool, replica: Uuid) -> Result<(), PolicyStoreError> {
    sqlx::query(
        "UPDATE policy.opa_replicas SET counts_until = now() + $2 * interval '1 second' \
          WHERE replica = $1",
    )
    .bind(replica)
    .bind(COUNTS_AFTER_STOP.as_secs_f64())
    .execute(pool)
    .await?;
    Ok(())
}
