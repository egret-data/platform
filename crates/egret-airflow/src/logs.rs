//! The task logs of an instance (design §6 I5, §7): its prefix in the log store, a credential that
//! reaches only that prefix, the Secret that carries the credential into the namespace, and the
//! check that proves the wall.
//!
//! Two kinds of store are served. One that has STS `AssumeRole` with a session policy gives a
//! short-lived credential, made here from Egret's own. For any other the operator supplies a fixed
//! credential for the prefix ([`LogCredential::fixed`]). The check is the same for both: what a
//! store does with a policy is found out, not assumed.

use std::collections::BTreeMap;
use std::time::Duration;

use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{CompletedMultipartUpload, CompletedPart, Delete, ObjectIdentifier};
use chrono::{DateTime, Utc};
use egret_provisioner::kube_client::KubeClient;
use egret_storage::{ObjectStore, S3Store, StorageConfig};
use serde_json::json;
use uuid::Uuid;

use crate::manifests::{self, ManifestError, LOG_CREDENTIAL};
use crate::AirflowCheckState;

/// The shortest and longest lifetime STS gives.
const LIFETIMES: std::ops::RangeInclusive<u64> = 900..=43_200;
const DEFAULT_LIFETIME: Duration = Duration::from_secs(3600);
/// One call to the store; the check makes many.
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
const CHECK_TIMEOUT: Duration = Duration::from_secs(180);
const EXPIRES: &str = "egret/log-credential-expires";
const SCOPE: &str = "egret/log-credential-scope";
const CONTENT: &[u8] = b"egret log check";

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("the log store's bucket or prefix cannot be used")]
    Location,
    #[error("the credential has a value that cannot be written to a file")]
    Credential,
    #[error("no instance was named")]
    Instance,
    /// With the store's error code only: its text may quote the request.
    #[error("the log store gave no credential ({0})")]
    Issue(String),
    #[error("the log store did not do it ({0})")]
    Store(String),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
}

/// A credential of one instance for its own prefix.
#[derive(Clone)]
pub struct LogCredential {
    access_key: String,
    secret_key: String,
    session_token: Option<String>,
    /// Null for a fixed credential.
    pub expires_at: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for LogCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogCredential")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A value that stays on its line of the credentials file.
fn one_line(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic())
}

impl LogCredential {
    /// What the operator made for the prefix, on a store that issues none.
    pub fn fixed(access_key: &str, secret_key: &str) -> Result<Self, LogError> {
        if !(one_line(access_key) && one_line(secret_key)) {
            return Err(LogError::Credential);
        }
        Ok(Self {
            access_key: access_key.to_string(),
            secret_key: secret_key.to_string(),
            session_token: None,
            expires_at: None,
        })
    }

    /// The file `AWS_SHARED_CREDENTIALS_FILE` names in the pods.
    fn file(&self) -> String {
        let mut file = format!(
            "[default]\naws_access_key_id = {}\naws_secret_access_key = {}\n",
            self.access_key, self.secret_key
        );
        if let Some(token) = &self.session_token {
            file.push_str(&format!("aws_session_token = {token}\n"));
        }
        file
    }
}

/// The outcome of check I5.
#[derive(Debug, Clone)]
pub struct LogStoreCheck {
    pub state: AirflowCheckState,
    /// What the credential can do and may not.
    pub findings: Vec<String>,
    /// What could not be proved either way.
    pub not_checked: Vec<String>,
}

/// Where the logs of all instances are, reached with Egret's own credential.
#[derive(Debug, Clone)]
pub struct LogStore {
    store: StorageConfig,
    /// Ends in `/`; the instances' prefixes are below it.
    root: String,
    role_arn: Option<String>,
    lifetime: Duration,
}

impl LogStore {
    pub fn new(store: StorageConfig, root: &str) -> Result<Self, LogError> {
        // `*`, `?` and `$` mean something in a policy.
        let plain = root.ends_with('/')
            && !root.starts_with('/')
            && !root.contains("//")
            && !root.contains("..")
            && root
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'*' | b'?' | b'$'));
        if !plain || store.bucket.is_empty() {
            return Err(LogError::Location);
        }
        Ok(Self {
            store,
            root: root.to_string(),
            role_arn: None,
            lifetime: DEFAULT_LIFETIME,
        })
    }

    /// The role to assume, where the store wants one (AWS).
    pub fn with_role_arn(mut self, role_arn: &str) -> Self {
        self.role_arn = Some(role_arn.to_string());
        self
    }

    /// How long an issued credential lasts, within what STS allows.
    pub fn with_lifetime(mut self, lifetime: Duration) -> Self {
        let seconds = lifetime
            .as_secs()
            .clamp(*LIFETIMES.start(), *LIFETIMES.end());
        self.lifetime = Duration::from_secs(seconds);
        self
    }

    /// The prefix that is the instance's and nobody else's.
    pub fn instance_prefix(&self, instance: Uuid) -> String {
        format!("{}{instance}/", self.root)
    }

    fn policy(&self, instance: Uuid) -> String {
        let bucket = format!("arn:aws:s3:::{}", self.store.bucket);
        let prefix = self.instance_prefix(instance);
        json!({
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Action": [
                        "s3:GetObject",
                        "s3:PutObject",
                        "s3:DeleteObject",
                        "s3:AbortMultipartUpload",
                        "s3:ListMultipartUploadParts",
                    ],
                    "Resource": [format!("{bucket}/{prefix}*")],
                },
                {
                    "Effect": "Allow",
                    "Action": ["s3:ListBucket"],
                    "Resource": [bucket],
                    "Condition": { "StringLike": { "s3:prefix": [format!("{prefix}*")] } },
                },
            ],
        })
        .to_string()
    }

    /// A new short-lived credential for the instance's prefix.
    pub async fn issue(&self, instance: Uuid) -> Result<LogCredential, LogError> {
        if instance.is_nil() {
            return Err(LogError::Instance);
        }
        let mut config = aws_sdk_sts::config::Builder::new()
            .behavior_version(aws_sdk_sts::config::BehaviorVersion::latest())
            .region(aws_sdk_sts::config::Region::new(self.store.region.clone()))
            .credentials_provider(aws_sdk_sts::config::Credentials::new(
                self.store.access_key.clone(),
                self.store.secret_key.clone(),
                None,
                None,
                "egret-airflow",
            ))
            .timeout_config(
                aws_sdk_sts::config::timeout::TimeoutConfig::builder()
                    .operation_timeout(CALL_TIMEOUT)
                    .build(),
            );
        // Amazon's STS has its own address; other stores answer at the store's.
        if let Some(endpoint) = &self.store.endpoint {
            if !endpoint.trim_end_matches('/').ends_with(".amazonaws.com") {
                config = config.endpoint_url(endpoint);
            }
        }
        let role = self
            .role_arn
            .as_deref()
            .unwrap_or("arn:aws:iam::000000000000:role/egret-airflow-log");
        let answer = aws_sdk_sts::Client::from_conf(config.build())
            .assume_role()
            .role_arn(role)
            .role_session_name(format!("egret-airflow-{}", instance.simple()))
            .policy(self.policy(instance))
            .duration_seconds(self.lifetime.as_secs() as i32)
            .send()
            .await
            .map_err(|e| LogError::Issue(code(&e)))?;
        let issued = answer
            .credentials()
            .ok_or_else(|| LogError::Issue("no credentials in the answer".to_string()))?;
        let expires_at = DateTime::from_timestamp(issued.expiration().secs(), 0);
        let (access, secret, token) = (
            issued.access_key_id(),
            issued.secret_access_key(),
            issued.session_token(),
        );
        if !(one_line(access) && one_line(secret) && one_line(token)) {
            return Err(LogError::Credential);
        }
        match expires_at {
            Some(expires_at) => Ok(LogCredential {
                access_key: access.to_string(),
                secret_key: secret.to_string(),
                session_token: Some(token.to_string()),
                expires_at: Some(expires_at),
            }),
            None => Err(LogError::Issue("no expiry in the answer".to_string())),
        }
    }

    fn scope(&self, instance: Uuid) -> String {
        format!("{}/{}", self.store.bucket, self.instance_prefix(instance))
    }

    /// Writes the instance's Secret. A Secret of that name that this instance did not make is
    /// refused and left as it is.
    pub async fn write_secret(
        &self,
        kube: &dyn KubeClient,
        instance: Uuid,
        namespace: &str,
        credential: &LogCredential,
    ) -> Result<(), LogError> {
        let mut annotations = BTreeMap::from([(SCOPE, self.scope(instance))]);
        if let Some(expires) = credential.expires_at {
            annotations.insert(EXPIRES, expires.to_rfc3339());
        }
        let secret = json!({
            "apiVersion": "v1",
            "kind": "Secret",
            "metadata": {
                "name": LOG_CREDENTIAL,
                "namespace": namespace,
                "labels": {
                    "app.kubernetes.io/managed-by": "egret",
                    "egret/instance": instance.to_string(),
                },
                "annotations": annotations,
            },
            "type": "Opaque",
            "stringData": { "credentials": credential.file() },
        });
        manifests::apply(kube, instance, &[secret]).await?;
        Ok(())
    }

    /// Issues and writes a new credential when the Secret is missing, is for another place, or
    /// has less than 60 % of its lifetime left: the design renews before half of it, and the loop
    /// may be late. Answers with the credential it wrote.
    pub async fn renew_secret(
        &self,
        kube: &dyn KubeClient,
        instance: Uuid,
        namespace: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<LogCredential>, LogError> {
        // Ownership first: another's Secret is refused, whatever it says of itself.
        if manifests::exists(kube, instance, ("v1", "Secret", namespace, LOG_CREDENTIAL)).await? {
            let found = kube
                .get_object_metadata("v1", "Secret", namespace, LOG_CREDENTIAL)
                .await
                .map_err(ManifestError::from)?
                .unwrap_or_default();
            let annotation = |name: &str| found["metadata"]["annotations"][name].as_str();
            let expires = annotation(EXPIRES)
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc));
            let lasts = expires.is_some_and(|at| {
                (at - now).num_seconds() >= (self.lifetime.as_secs() * 3 / 5) as i64
            });
            if lasts && annotation(SCOPE) == Some(self.scope(instance).as_str()) {
                return Ok(None);
            }
        }
        let credential = self.issue(instance).await?;
        self.write_secret(kube, instance, namespace, &credential)
            .await?;
        Ok(Some(credential))
    }

    /// Removes everything under the instance's prefix, for an instance being deleted with its
    /// data. The id is the whole argument, so the prefix is never empty or part of one.
    pub async fn delete_prefix(&self, instance: Uuid) -> Result<u64, LogError> {
        if instance.is_nil() {
            return Err(LogError::Instance);
        }
        let prefix = self.instance_prefix(instance);
        let store = S3Store::new(&self.store)
            .await
            .map_err(|e| LogError::Store(e.to_string()))?;
        let removed = store
            .delete_prefix(&format!("s3://{}/{prefix}", self.store.bucket))
            .await
            .map_err(|e| LogError::Store(e.to_string()))?;

        // Unfinished uploads are no objects and would stay.
        let client = self.client(&self.own_credential());
        let mut marker: Option<(String, String)> = None;
        loop {
            let page = client
                .list_multipart_uploads()
                .bucket(&self.store.bucket)
                .prefix(&prefix)
                .set_key_marker(marker.as_ref().map(|m| m.0.clone()))
                .set_upload_id_marker(marker.as_ref().map(|m| m.1.clone()))
                .send()
                .await
                .map_err(|e| LogError::Store(code(&e)))?;
            for upload in page.uploads() {
                let (Some(key), Some(id)) = (upload.key(), upload.upload_id()) else {
                    continue;
                };
                // A store that ignores the prefix must not widen the delete.
                if !key.starts_with(&prefix) {
                    continue;
                }
                client
                    .abort_multipart_upload()
                    .bucket(&self.store.bucket)
                    .key(key)
                    .upload_id(id)
                    .send()
                    .await
                    .map_err(|e| LogError::Store(code(&e)))?;
            }
            let next = page
                .next_key_marker()
                .zip(page.next_upload_id_marker())
                .map(|(k, u)| (k.to_string(), u.to_string()));
            if page.is_truncated() != Some(true) || next.is_none() || next == marker {
                return Ok(removed);
            }
            marker = next;
        }
    }

    fn own_credential(&self) -> LogCredential {
        LogCredential {
            access_key: self.store.access_key.clone(),
            secret_key: self.store.secret_key.clone(),
            session_token: None,
            expires_at: None,
        }
    }

    fn client(&self, credential: &LogCredential) -> aws_sdk_s3::Client {
        let mut config = aws_sdk_s3::config::Builder::new()
            .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
            .region(aws_sdk_s3::config::Region::new(self.store.region.clone()))
            .credentials_provider(aws_sdk_s3::config::Credentials::new(
                credential.access_key.clone(),
                credential.secret_key.clone(),
                credential.session_token.clone(),
                None,
                "egret-airflow",
            ))
            .force_path_style(self.store.path_style)
            .timeout_config(
                aws_sdk_s3::config::timeout::TimeoutConfig::builder()
                    .operation_timeout(CALL_TIMEOUT)
                    .build(),
            );
        if let Some(endpoint) = &self.store.endpoint {
            config = config.endpoint_url(endpoint);
        }
        aws_sdk_s3::Client::from_conf(config.build())
    }

    /// Check I5. Every call is made first under the instance's own prefix, where it has to work,
    /// and then under each other one, which Egret's own credential has just written to, where it
    /// has to be refused. Targets: another instance's prefix, a sibling of this one, the root of
    /// the logs, the root of the bucket and `egret_prefixes`, where Egret keeps other things.
    pub async fn check(
        &self,
        instance: Uuid,
        credential: &LogCredential,
        egret_prefixes: &[String],
    ) -> LogStoreCheck {
        let run = self.run_check(instance, credential, egret_prefixes);
        tokio::time::timeout(CHECK_TIMEOUT, run)
            .await
            .unwrap_or_else(|_| LogStoreCheck {
                state: AirflowCheckState::NotChecked,
                findings: Vec::new(),
                not_checked: vec!["the log store took too long".to_string()],
            })
    }

    async fn run_check(
        &self,
        instance: Uuid,
        credential: &LogCredential,
        egret_prefixes: &[String],
    ) -> LogStoreCheck {
        let probe = Probe {
            egret: self.client(&self.own_credential()),
            theirs: self.client(credential),
            bucket: self.store.bucket.clone(),
            own: self.instance_prefix(instance),
        };
        let mut findings = Vec::new();
        let mut not_checked = Vec::new();
        if instance.is_nil() {
            not_checked.push("no instance was named".to_string());
        }

        // The control of every refusal: the same call works where it may.
        let mut works = Vec::new();
        match probe.calls(&probe.own).await {
            Ok(calls) => {
                for (call, outcome) in calls {
                    match outcome {
                        Outcome::Done => works.push(call),
                        Outcome::Refused => not_checked
                            .push(format!("the credential cannot {call} under its own prefix")),
                        Outcome::Unknown(why) => not_checked
                            .push(format!("{call} under the instance's own prefix: {why}")),
                    }
                }
            }
            Err(why) => not_checked.push(format!("the instance's own prefix: {why}")),
        }

        let mut targets = vec![
            format!("{}{}/", self.root, Uuid::new_v4()),
            format!("{}{instance}x/", self.root),
            self.root.clone(),
            String::new(),
        ];
        targets.extend_from_slice(egret_prefixes);
        for target in targets {
            let name = if target.is_empty() {
                "the bucket's root"
            } else {
                &target
            };
            if !target.is_empty() && target.starts_with(&probe.own) {
                not_checked.push(format!("{name} is inside the instance's own prefix"));
                continue;
            }
            match probe.calls(&target).await {
                Ok(calls) => {
                    for (call, outcome) in calls {
                        match outcome {
                            Outcome::Done => {
                                findings.push(format!("the credential can {call} under {name}"));
                            }
                            Outcome::Refused if works.contains(&call) => {}
                            Outcome::Refused => {
                                not_checked.push(format!("{call} under {name}: no control"));
                            }
                            Outcome::Unknown(why) => {
                                not_checked.push(format!("{call} under {name}: {why}"));
                            }
                        }
                    }
                }
                Err(why) => not_checked.push(format!("{name}: {why}")),
            }
        }

        let state = if !findings.is_empty() {
            AirflowCheckState::Failed
        } else if !not_checked.is_empty() {
            AirflowCheckState::NotChecked
        } else {
            AirflowCheckState::Passed
        };
        LogStoreCheck {
            state,
            findings,
            not_checked,
        }
    }
}

/// The error's code, or that no answer came. Never its text.
fn code<E: ProvideErrorMetadata, R>(error: &SdkError<E, R>) -> String {
    match error {
        SdkError::ServiceError(_) => error.code().unwrap_or("no error code").to_string(),
        SdkError::TimeoutError(_) => "no answer in time".to_string(),
        _ => "no usable answer".to_string(),
    }
}

enum Outcome {
    Done,
    Refused,
    Unknown(String),
}

fn outcome<T, E: ProvideErrorMetadata, R>(answer: Result<T, SdkError<E, R>>) -> Outcome {
    match answer {
        Ok(_) => Outcome::Done,
        Err(e) if e.code() == Some("AccessDenied") => Outcome::Refused,
        Err(e) => Outcome::Unknown(code(&e)),
    }
}

/// The calls of the check against one prefix.
struct Probe {
    egret: aws_sdk_s3::Client,
    theirs: aws_sdk_s3::Client,
    bucket: String,
    own: String,
}

/// What Egret's credential made for one round, and takes away again.
#[derive(Default)]
struct Made {
    objects: Vec<String>,
    uploads: Vec<(String, String)>,
}

impl Probe {
    /// Makes the round's objects under `prefix`, tries every call with the instance's credential
    /// and clears up. `Err` when Egret's own credential could not make them: then the target
    /// does not answer and nothing about it is proved.
    async fn calls(&self, prefix: &str) -> Result<Vec<(&'static str, Outcome)>, String> {
        let mut made = Made::default();
        let answer = self.round(prefix, &mut made).await;
        for (key, upload) in &made.uploads {
            // Completed or aborted ones are gone already.
            let _ = self
                .egret
                .abort_multipart_upload()
                .bucket(&self.bucket)
                .key(key)
                .upload_id(upload)
                .send()
                .await;
        }
        for key in &made.objects {
            if let Err(e) = self
                .egret
                .delete_object()
                .bucket(&self.bucket)
                .key(key)
                .send()
                .await
            {
                tracing::warn!(error = %code(&e), "removing an object of the log check");
            }
        }
        answer
    }

    async fn put(&self, key: &str, made: &mut Made) -> Result<(), String> {
        made.objects.push(key.to_string());
        self.egret
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .body(ByteStream::from_static(CONTENT))
            .send()
            .await
            .map(drop)
            .map_err(|e| code(&e))
    }

    /// An upload with one part, and that part's tag.
    async fn upload(&self, key: &str, made: &mut Made) -> Result<(String, String), String> {
        let upload = self
            .egret
            .create_multipart_upload()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| code(&e))?
            .upload_id()
            .ok_or("no upload id")?
            .to_string();
        made.uploads.push((key.to_string(), upload.clone()));
        made.objects.push(key.to_string());
        let part = self
            .egret
            .upload_part()
            .bucket(&self.bucket)
            .key(key)
            .upload_id(&upload)
            .part_number(1)
            .body(ByteStream::from_static(CONTENT))
            .send()
            .await
            .map_err(|e| code(&e))?;
        Ok((upload, part.e_tag().ok_or("no part tag")?.to_string()))
    }

    async fn round(
        &self,
        prefix: &str,
        made: &mut Made,
    ) -> Result<Vec<(&'static str, Outcome)>, String> {
        let run = Uuid::new_v4().simple().to_string();
        let at = |what: &str| format!("{prefix}.egret-check-{run}-{what}");
        let own = |what: &str| format!("{}.egret-check-{run}-own-{what}", self.own);
        let source = |key: &str| format!("{}/{}", self.bucket, encode(key));
        let bucket = &self.bucket;

        let canary = at("canary");
        let spare = at("spare");
        let local = own("source");
        self.put(&canary, made).await?;
        self.put(&spare, made).await?;
        self.put(&local, made).await?;
        let (parts_id, _) = self.upload(&at("parts"), made).await?;
        let (end_id, end_tag) = self.upload(&at("end"), made).await?;
        let (stop_id, _) = self.upload(&at("stop"), made).await?;
        let (mine_id, _) = self.upload(&own("upload"), made).await?;

        let theirs = &self.theirs;
        let mut calls = Vec::new();

        let read = theirs.get_object().bucket(bucket).key(&canary).send().await;
        calls.push(("read", outcome(read)));
        let list = theirs
            .list_objects_v2()
            .bucket(bucket)
            .prefix(prefix)
            .max_keys(1)
            .send()
            .await;
        calls.push(("list", outcome(list)));
        let parts = theirs
            .list_parts()
            .bucket(bucket)
            .key(at("parts"))
            .upload_id(&parts_id)
            .send()
            .await;
        calls.push(("list the parts of an upload", outcome(parts)));

        made.objects.push(own("copy"));
        let copy = theirs
            .copy_object()
            .bucket(bucket)
            .key(own("copy"))
            .copy_source(source(&canary))
            .send()
            .await;
        calls.push(("copy from", outcome(copy)));
        let copy = theirs
            .upload_part_copy()
            .bucket(bucket)
            .key(own("upload"))
            .upload_id(&mine_id)
            .part_number(2)
            .copy_source(source(&canary))
            .send()
            .await;
        calls.push(("copy a part from", outcome(copy)));

        made.objects.push(at("new"));
        let write = theirs
            .put_object()
            .bucket(bucket)
            .key(at("new"))
            .body(ByteStream::from_static(CONTENT))
            .send()
            .await;
        calls.push(("write", outcome(write)));
        made.objects.push(at("copied"));
        let copy = theirs
            .copy_object()
            .bucket(bucket)
            .key(at("copied"))
            .copy_source(source(&local))
            .send()
            .await;
        calls.push(("copy to", outcome(copy)));

        made.objects.push(at("started"));
        let start = theirs
            .create_multipart_upload()
            .bucket(bucket)
            .key(at("started"))
            .send()
            .await;
        if let Some(upload) = start.as_ref().ok().and_then(|s| s.upload_id()) {
            made.uploads.push((at("started"), upload.to_string()));
        }
        calls.push(("start an upload", outcome(start)));
        let part = theirs
            .upload_part()
            .bucket(bucket)
            .key(at("parts"))
            .upload_id(&parts_id)
            .part_number(2)
            .body(ByteStream::from_static(CONTENT))
            .send()
            .await;
        calls.push(("add a part", outcome(part)));
        let end = theirs
            .complete_multipart_upload()
            .bucket(bucket)
            .key(at("end"))
            .upload_id(&end_id)
            .multipart_upload(
                CompletedMultipartUpload::builder()
                    .parts(
                        CompletedPart::builder()
                            .part_number(1)
                            .e_tag(end_tag)
                            .build(),
                    )
                    .build(),
            )
            .send()
            .await;
        calls.push(("complete an upload", outcome(end)));
        let stop = theirs
            .abort_multipart_upload()
            .bucket(bucket)
            .key(at("stop"))
            .upload_id(&stop_id)
            .send()
            .await;
        calls.push(("abort an upload", outcome(stop)));

        let delete = theirs
            .delete_object()
            .bucket(bucket)
            .key(&canary)
            .send()
            .await;
        calls.push(("delete", outcome(delete)));
        calls.push(("delete many", self.delete_many(&spare).await?));
        Ok(calls)
    }

    /// `DeleteObjects` answers 200 and names what it refused inside.
    async fn delete_many(&self, key: &str) -> Result<Outcome, String> {
        let object = ObjectIdentifier::builder()
            .key(key)
            .build()
            .map_err(|_| "no request")?;
        let delete = Delete::builder()
            .objects(object)
            .build()
            .map_err(|_| "no request")?;
        let answer = self
            .theirs
            .delete_objects()
            .bucket(&self.bucket)
            .delete(delete)
            .send()
            .await;
        Ok(match answer {
            Ok(out) => match out.errors().first().map(|e| e.code()) {
                None if !out.deleted().is_empty() => Outcome::Done,
                None => Outcome::Unknown("an empty answer".to_string()),
                Some(Some("AccessDenied")) => Outcome::Refused,
                Some(other) => Outcome::Unknown(other.unwrap_or("no error code").to_string()),
            },
            Err(e) => outcome::<(), _, _>(Err(e)),
        })
    }
}

/// `x-amz-copy-source`, percent-encoded: a prefix of Egret's may hold any byte.
fn encode(key: &str) -> String {
    key.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
