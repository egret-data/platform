//! External assets (G2): assets that no Egret step produces, declared per project and published
//! through the API by an outside system. See
//! `docs/en/specs/2026-12-16-pipelines-external-assets-design.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// An external asset of a project.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtExternalAssetDto {
    /// `ext.` followed by 1 to 127 of `a-z`, `0-9`, `_` and `.` (the first not a dot), so 5 to
    /// 131 characters in all.
    pub name: String,
    pub description: String,
    pub created_at: DateTime<Utc>,
    /// The newest publication of any partition of this asset in any environment of the project;
    /// `null` when nothing has published it.
    pub last_published_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtExternalAssetList {
    pub items: Vec<DbtExternalAssetDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateExternalAssetRequest {
    /// Must match `^ext\.[a-z0-9_][a-z0-9_.]{0,126}$` (`asset_name_invalid` otherwise).
    pub name: String,
    /// At most 500 characters. Default empty.
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtPublishAssetRequest {
    /// The partition being published, at most 200 characters, no control characters. Leave it out
    /// for an asset of a pipeline that is not partitioned (stored as `""`).
    #[serde(default)]
    pub partition_key: Option<String>,
}

/// What a publish answers (202).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPublishAssetResponse {
    pub asset: String,
    /// `""` when the asset has no partition.
    pub partition_key: String,
    pub published_at: DateTime<Utc>,
    /// Runs this publication started, from asset triggers. Empty when none was ready, or when
    /// another publication of the same partition got there first. A listener that fails does not
    /// clear the runs other listeners started.
    pub started_runs: Vec<Uuid>,
}

/// One publication of a partition: the newest of each partition (a republish updates it).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtAssetPartitionDto {
    pub partition_key: String,
    pub published_at: DateTime<Utc>,
    /// The user or service account that published it through the API; `null` when a pipeline run
    /// did.
    pub published_by: Option<Uuid>,
    /// The run that published it; `null` for an external publication.
    pub run_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtAssetPartitionList {
    pub items: Vec<DbtAssetPartitionDto>,
}

/// How far a `wait_asset` condition is: the leaves the environment has for the run's partition
/// and the ones it lacks. Both sorted, each leaf once.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtConditionStatus {
    pub satisfied: Vec<String>,
    pub missing: Vec<String>,
}
