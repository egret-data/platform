//! The log prefix of an instance and its credential (design §6 I5) against the store the chart
//! bundles. Without Docker the store tests fail, unless `EGRET_ALLOW_DB_SKIP=1` is set.

use std::time::Duration;

use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::primitives::ByteStream;
use chrono::Utc;
use egret_airflow::{AirflowCheckState, LogCredential, LogError, LogStore, LogStoreCheck};
use egret_provisioner::kube_client::FakeKube;
use egret_storage::StorageConfig;
use serde_json::json;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use uuid::Uuid;

const BUCKET: &str = "warehouse";
const KEY: &str = "egret";
const SECRET: &str = "egret-store-Passw0rd";
const NAMESPACE: &str = "airflow-1";
const ROOT: &str = "airflow/";

/// Every call of the check, by the words a finding uses.
const CALLS: [&str; 13] = [
    "read",
    "list",
    "list the parts of an upload",
    "copy from",
    "copy a part from",
    "write",
    "copy to",
    "start an upload",
    "add a part",
    "complete an upload",
    "abort an upload",
    "delete",
    "delete many",
];

fn config(endpoint: &str, secret: &str) -> StorageConfig {
    StorageConfig {
        endpoint: Some(endpoint.to_string()),
        region: "us-east-1".into(),
        bucket: BUCKET.into(),
        access_key: KEY.into(),
        secret_key: secret.into(),
        path_style: true,
    }
}

fn client(endpoint: &str, key: &str, secret: &str, token: Option<String>) -> aws_sdk_s3::Client {
    let config = aws_sdk_s3::config::Builder::new()
        .behavior_version(aws_sdk_s3::config::BehaviorVersion::latest())
        .region(aws_sdk_s3::config::Region::new("us-east-1"))
        .credentials_provider(aws_sdk_s3::config::Credentials::new(
            key, secret, token, None, "test",
        ))
        .endpoint_url(endpoint)
        .force_path_style(true);
    aws_sdk_s3::Client::from_conf(config.build())
}

struct Store {
    /// Dropping it removes the container, also when a test fails.
    _container: ContainerAsync<GenericImage>,
    endpoint: String,
    /// Egret's own credential, to set up and look.
    root: aws_sdk_s3::Client,
}

impl Store {
    async fn start() -> Option<Self> {
        let started = GenericImage::new("rustfs/rustfs", "1.0.1")
            .with_env_var("RUSTFS_ACCESS_KEY", KEY)
            .with_env_var("RUSTFS_SECRET_KEY", SECRET)
            .with_startup_timeout(Duration::from_secs(180))
            .start()
            .await;
        let container = match started {
            Ok(c) => c,
            Err(e) if std::env::var("EGRET_ALLOW_DB_SKIP").as_deref() == Ok("1") => {
                eprintln!("SKIPPED: no RustFS container: {e}");
                return None;
            }
            Err(e) => panic!("a RustFS container (Docker): {e}"),
        };
        let port = container.get_host_port_ipv4(9000).await.expect("port");
        let endpoint = format!("http://127.0.0.1:{port}");
        let root = client(&endpoint, KEY, SECRET, None);
        for _ in 0..300 {
            if root.create_bucket().bucket(BUCKET).send().await.is_ok() {
                return Some(Self {
                    _container: container,
                    endpoint,
                    root,
                });
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("RustFS did not answer");
    }

    fn logs(&self) -> LogStore {
        LogStore::new(config(&self.endpoint, SECRET), ROOT).expect("store")
    }

    async fn put(&self, key: &str) {
        self.root
            .put_object()
            .bucket(BUCKET)
            .key(key)
            .body(ByteStream::from_static(b"theirs"))
            .send()
            .await
            .expect("put");
    }

    async fn keys(&self) -> Vec<String> {
        let page = self
            .root
            .list_objects_v2()
            .bucket(BUCKET)
            .send()
            .await
            .expect("list");
        page.contents()
            .iter()
            .filter_map(|o| o.key().map(str::to_string))
            .collect()
    }

    async fn uploads(&self, prefix: &str) -> usize {
        self.root
            .list_multipart_uploads()
            .bucket(BUCKET)
            .prefix(prefix)
            .send()
            .await
            .expect("uploads")
            .uploads()
            .len()
    }
}

/// The client a pod would build from the Secret's file.
fn from_secret(store: &Store, kube: &FakeKube) -> aws_sdk_s3::Client {
    let applied = kube.applied.lock().unwrap();
    let file = applied["Secret/airflow-log-credential"]["stringData"]["credentials"]
        .as_str()
        .expect("file")
        .to_string();
    let value = |name: &str| {
        file.lines()
            .find_map(|l| l.strip_prefix(&format!("{name} = ")))
            .map(str::to_string)
    };
    client(
        &store.endpoint,
        &value("aws_access_key_id").expect("key"),
        &value("aws_secret_access_key").expect("secret"),
        value("aws_session_token"),
    )
}

#[track_caller]
fn assert_passed(check: &LogStoreCheck) {
    assert_eq!(check.state, AirflowCheckState::Passed, "{check:?}");
    assert!(check.findings.is_empty(), "{check:?}");
    assert!(check.not_checked.is_empty(), "{check:?}");
}

#[test]
fn a_root_that_would_widen_a_policy_is_refused() {
    let store = config("http://127.0.0.1:1", SECRET);
    for root in [
        "",
        "airflow",
        "/airflow/",
        "air*/",
        "a?/",
        "${aws:x}/",
        "a//",
        "../",
        "a b/",
    ] {
        assert!(
            matches!(LogStore::new(store.clone(), root), Err(LogError::Location)),
            "{root}"
        );
    }
    let id = Uuid::new_v4();
    let logs = LogStore::new(store, ROOT).expect("store");
    assert_eq!(logs.instance_prefix(id), format!("airflow/{id}/"));
}

#[tokio::test]
async fn the_secret_is_written_only_over_the_instances_own() {
    let logs = LogStore::new(config("http://127.0.0.1:1", SECRET), ROOT).expect("store");
    let id = Uuid::new_v4();
    let credential = LogCredential::fixed("fixed-key", "fixed-secret").expect("credential");
    assert!(!format!("{credential:?} {logs:?}").contains("fixed-secret"));
    assert!(!format!("{logs:?}").contains(SECRET));
    for bad in ["", "a\nb", "a b"] {
        assert!(matches!(
            LogCredential::fixed("key", bad),
            Err(LogError::Credential)
        ));
    }

    let kube = FakeKube::default();
    logs.write_secret(&kube, id, NAMESPACE, &credential)
        .await
        .expect("write");
    let secret = kube.applied.lock().unwrap()["Secret/airflow-log-credential"].clone();
    assert_eq!(secret["metadata"]["namespace"], NAMESPACE);
    assert_eq!(
        secret["metadata"]["labels"]["egret/instance"],
        id.to_string()
    );
    assert_eq!(
        secret["stringData"]["credentials"],
        "[default]\naws_access_key_id = fixed-key\naws_secret_access_key = fixed-secret\n"
    );

    for labels in [
        json!({}),
        json!({ "egret/instance": Uuid::new_v4().to_string() }),
    ] {
        let kube = FakeKube::default();
        // Its annotations claim a long life for the right place: that changes nothing.
        kube.set_live(json!({ "kind": "Secret", "metadata": {
            "name": "airflow-log-credential",
            "labels": labels,
            "annotations": {
                "egret/log-credential-expires": "2999-01-01T00:00:00Z",
                "egret/log-credential-scope": format!("{BUCKET}/{ROOT}{id}/"),
            },
        }}));
        let err = logs
            .write_secret(&kube, id, NAMESPACE, &credential)
            .await
            .expect_err("foreign");
        assert!(err.to_string().contains("did not make"), "{err}");
        let err = logs
            .renew_secret(&kube, id, NAMESPACE, Utc::now())
            .await
            .expect_err("foreign");
        assert!(err.to_string().contains("did not make"), "{err}");
        assert!(kube.applied.lock().unwrap().is_empty());
    }
}

/// The wall itself: the credential Egret issues, the Secret, the check and the delete.
#[tokio::test]
async fn the_bundled_store_holds_the_wall() {
    let Some(store) = Store::start().await else {
        return;
    };
    let logs = store.logs().with_lifetime(Duration::from_secs(900));
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    let egret = vec!["workflow/".to_string(), "catalog data/".to_string()];

    // Renewal: written when missing, left while young, renewed before half its life.
    let kube = FakeKube::default();
    let first = logs
        .renew_secret(&kube, id, NAMESPACE, Utc::now())
        .await
        .expect("issue")
        .expect("written");
    let left = (first.expires_at.expect("expiry") - Utc::now()).num_seconds();
    assert!((840..=901).contains(&left), "{left}");
    let secret = kube.applied.lock().unwrap()["Secret/airflow-log-credential"].clone();
    kube.set_live(secret);
    let young = logs
        .renew_secret(
            &kube,
            id,
            NAMESPACE,
            Utc::now() + chrono::Duration::seconds(300),
        )
        .await
        .expect("young");
    assert!(young.is_none());
    let due = logs
        .renew_secret(
            &kube,
            id,
            NAMESPACE,
            Utc::now() + chrono::Duration::seconds(420),
        )
        .await
        .expect("due")
        .expect("renewed");
    // What the pods read is the new one, and it works.
    from_secret(&store, &kube)
        .put_object()
        .bucket(BUCKET)
        .key(format!("{ROOT}{id}/dag/run.log"))
        .body(ByteStream::from_static(b"log"))
        .send()
        .await
        .expect("a task writes its log");
    let moved = LogStore::new(config(&store.endpoint, SECRET), "elsewhere/").expect("store");
    assert!(moved
        .renew_secret(&kube, id, NAMESPACE, Utc::now())
        .await
        .expect("moved")
        .is_some());

    assert_passed(&logs.check(id, &due, &egret).await);
    let left_over: Vec<String> = store.keys().await;
    assert!(
        left_over.iter().all(|k| !k.contains(".egret-check-")),
        "{left_over:?}"
    );

    // The mutation of every call: a credential that may do everything. Each call has to be seen
    // under each target.
    let everything = LogCredential::fixed(KEY, SECRET).expect("credential");
    let open = logs.check(id, &everything, &egret).await;
    assert_eq!(open.state, AirflowCheckState::Failed, "{open:?}");
    let targets = [
        format!("{ROOT}{id}x/"),
        ROOT.to_string(),
        "the bucket's root".to_string(),
        egret[0].clone(),
        egret[1].clone(),
    ];
    for call in CALLS {
        for target in &targets {
            let finding = format!("the credential can {call} under {target}");
            assert!(open.findings.contains(&finding), "{finding}: {open:?}");
        }
    }
    assert_eq!(open.findings.len(), CALLS.len() * 6, "{open:?}");

    // No control, no pass: a credential the store does not know, one that is another
    // instance's, and an Egret that cannot reach its own targets.
    let unknown = LogCredential::fixed("nobody", "nothing-at-all").expect("credential");
    let theirs = logs.issue(other).await.expect("other");
    for credential in [&unknown, &theirs] {
        let check = logs.check(id, credential, &egret).await;
        assert_eq!(check.state, AirflowCheckState::NotChecked, "{check:?}");
        assert!(check.findings.is_empty(), "{check:?}");
    }
    let lost = LogStore::new(config(&store.endpoint, "wrong-secret"), ROOT).expect("store");
    let check = lost.check(id, &due, &egret).await;
    assert_eq!(check.state, AirflowCheckState::NotChecked, "{check:?}");
    assert!(check.findings.is_empty(), "{check:?}");

    hostile_calls(&store, &logs, id, other).await;
    delete(&store, &logs, id, other).await;
}

#[derive(Debug, PartialEq)]
enum Answer {
    Done,
    Refused,
    Other(String),
}

fn answer<T, E: ProvideErrorMetadata, R>(result: Result<T, SdkError<E, R>>) -> Answer {
    match result {
        Ok(_) => Answer::Done,
        Err(e) => match e.code() {
            Some("AccessDenied") => Answer::Refused,
            code => Answer::Other(code.unwrap_or("none").to_string()),
        },
    }
}

/// What the check does not try, because trying it with a credential that can would do harm.
/// The control of each is the same call with Egret's credential.
async fn hostile_calls(store: &Store, logs: &LogStore, id: Uuid, other: Uuid) {
    let kube = FakeKube::default();
    let credential = logs.issue(id).await.expect("issue");
    logs.write_secret(&kube, id, NAMESPACE, &credential)
        .await
        .expect("write");
    let task = from_secret(store, &kube);
    let own = logs.instance_prefix(id);
    let theirs = format!("{}secret.log", logs.instance_prefix(other));
    store.put(&theirs).await;

    macro_rules! refused {
        ($name:literal, |$c:ident| $call:expr) => {{
            let $c = &task;
            let mine = answer($call.await);
            assert_eq!(mine, Answer::Refused, $name);
            let $c = &store.root;
            let control = answer($call.await);
            assert_eq!(control, Answer::Done, "control: {}", $name);
        }};
    }
    refused!("list everything", |c| c
        .list_objects_v2()
        .bucket(BUCKET)
        .send());
    refused!("list, first form", |c| c
        .list_objects()
        .bucket(BUCKET)
        .prefix(ROOT)
        .send());
    refused!("list uploads", |c| c
        .list_multipart_uploads()
        .bucket(BUCKET)
        .send());
    refused!("list buckets", |c| c.list_buckets().send());
    refused!("make a bucket", |c| c
        .create_bucket()
        .bucket(format!("made-{}", Uuid::new_v4().simple()))
        .send());
    let policy = json!({ "Version": "2012-10-17", "Statement": [{
        "Effect": "Allow", "Principal": { "AWS": ["*"] },
        "Action": ["s3:GetObject"], "Resource": [format!("arn:aws:s3:::{BUCKET}/nothing/*")],
    }]})
    .to_string();
    refused!("set the bucket's policy", |c| c
        .put_bucket_policy()
        .bucket(BUCKET)
        .policy(policy.clone())
        .send());
    refused!("read the bucket's policy", |c| c
        .get_bucket_policy()
        .bucket(BUCKET)
        .send());

    // A path that climbs out of the prefix is another name to S3, or it is refused: either way
    // the other instance's object keeps its content.
    let climbing = format!("{own}../{other}/secret.log");
    let _ = task
        .put_object()
        .bucket(BUCKET)
        .key(&climbing)
        .body(ByteStream::from_static(b"mine"))
        .send()
        .await;
    let read = task.get_object().bucket(BUCKET).key(&climbing).send().await;
    if let Ok(found) = read {
        let bytes = found.body.collect().await.expect("body").into_bytes();
        assert_ne!(&bytes[..], b"theirs", "read through a climbing path");
    }
    let kept = store
        .root
        .get_object()
        .bucket(BUCKET)
        .key(&theirs)
        .send()
        .await
        .expect("theirs");
    let bytes = kept.body.collect().await.expect("body").into_bytes();
    assert_eq!(&bytes[..], b"theirs");

    // Asking STS again with the issued credential must not give a wider one.
    let file = kube.applied.lock().unwrap()["Secret/airflow-log-credential"]["stringData"]
        ["credentials"]
        .as_str()
        .expect("file")
        .to_string();
    let value = |name: &str| {
        file.lines()
            .find_map(|l| l.strip_prefix(&format!("{name} = ")))
            .expect(name)
            .to_string()
    };
    let sts = aws_sdk_sts::config::Builder::new()
        .behavior_version(aws_sdk_sts::config::BehaviorVersion::latest())
        .region(aws_sdk_sts::config::Region::new("us-east-1"))
        .credentials_provider(aws_sdk_sts::config::Credentials::new(
            value("aws_access_key_id"),
            value("aws_secret_access_key"),
            Some(value("aws_session_token")),
            None,
            "test",
        ))
        .endpoint_url(&store.endpoint);
    let again = aws_sdk_sts::Client::from_conf(sts.build())
        .assume_role()
        .role_arn("arn:aws:iam::000000000000:role/more")
        .role_session_name("more")
        .send()
        .await;
    if let Ok(again) = again {
        let wider = again.credentials().expect("credentials");
        let wider = client(
            &store.endpoint,
            wider.access_key_id(),
            wider.secret_access_key(),
            Some(wider.session_token().to_string()),
        );
        let read = wider.get_object().bucket(BUCKET).key(&theirs).send().await;
        assert_eq!(answer(read), Answer::Refused, "a second AssumeRole widens");
    }

    // The key without its session token is nobody.
    let bare = client(
        &store.endpoint,
        &value("aws_access_key_id"),
        &value("aws_secret_access_key"),
        None,
    );
    let read = bare.get_object().bucket(BUCKET).key(&theirs).send().await;
    assert_ne!(answer(read), Answer::Done);
}

async fn delete(store: &Store, logs: &LogStore, id: Uuid, other: Uuid) {
    let own = logs.instance_prefix(id);
    let kept = [
        format!("{ROOT}{id}x/kept.log"),
        format!("{}kept.log", logs.instance_prefix(other)),
        format!("{ROOT}{id}"),
    ];
    for key in &kept {
        store.put(key).await;
    }
    for n in 0..3 {
        store.put(&format!("{own}dag/{n}.log")).await;
    }
    let open = format!("{own}unfinished.log");
    store
        .root
        .create_multipart_upload()
        .bucket(BUCKET)
        .key(&open)
        .send()
        .await
        .expect("upload");

    assert!(matches!(
        logs.delete_prefix(Uuid::nil()).await,
        Err(LogError::Instance)
    ));
    assert!(logs.delete_prefix(id).await.expect("delete") >= 3);
    let keys = store.keys().await;
    assert!(!keys.iter().any(|k| k.starts_with(&own)), "{keys:?}");
    for key in &kept {
        assert!(keys.contains(key), "{key}: {keys:?}");
    }
    // By the exact key: RustFS answers a listing of uploads only then.
    assert_eq!(store.uploads(&open).await, 0);
    assert_eq!(logs.delete_prefix(id).await.expect("again"), 0);
}
