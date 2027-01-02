//! Egret's keys and tokens against the real image's package. Opt-in, because it needs Docker
//! and the image of `airflow-image/build.sh`:
//!
//! `EGRET_AIRFLOW_TEST_IMAGE=egret-airflow:3.4.1 cargo nextest run -p egret-airflow --test package_token --no-capture`

use std::net::IpAddr;
use std::process::Command;
use std::time::{Duration, Instant};

use egret_airflow::{ApiClient, InstanceService, KeyStore, Operation, TokenRequest};
use egret_metastore::Db;
use egret_secrets::{Crypto, SecretStore};
use uuid::Uuid;

/// Run inside the image: Airflow loads the instance's keys, and the package accepts the token
/// with the instance's clock 30 s behind and 30 s ahead, and not 100 s ahead.
const INSIDE: &str = r#"
import datetime, os, sys, time
import jwt.api_jwt
from cryptography.fernet import Fernet
from airflow.api_fastapi.auth.tokens import get_signing_args
from egret_airflow import config, tokens

Fernet(os.environ["AIRFLOW__CORE__FERNET_KEY"]).encrypt(b"x")
get_signing_args()
instance, workspace, keys = config.identity()
real_time, real_datetime = time.time, datetime.datetime
for offset, accepted in ((0, True), (-30, True), (30, True), (100, False)):
    tokens.time.time = lambda: real_time() + offset
    class Clock(real_datetime):
        @classmethod
        def now(cls, tz=None):
            return real_datetime.now(tz) + datetime.timedelta(seconds=offset)
    jwt.api_jwt.datetime = Clock
    try:
        tokens.verify(sys.argv[1], keys, instance, workspace)
        result = True
    except jwt.InvalidTokenError:
        result = False
    assert result == accepted, f"clock {offset} s off: accepted={result}"
print("inside-ok")
"#;

fn docker(args: &[&str]) -> (bool, String) {
    let out = Command::new("docker").args(args).output().expect("docker");
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).into())
}

/// Removes the container also when the test fails.
struct Container(String);

impl Drop for Container {
    fn drop(&mut self) {
        docker(&["rm", "-vf", &self.0]);
    }
}

fn image() -> Option<String> {
    let Ok(image) = std::env::var("EGRET_AIRFLOW_TEST_IMAGE") else {
        eprintln!("SKIPPED: set EGRET_AIRFLOW_TEST_IMAGE to test the token against the image");
        return None;
    };
    if !docker(&["image", "inspect", "--format", "{{.Id}}", &image]).0 {
        eprintln!("SKIPPED: there is no image {image} (build it with airflow-image/build.sh)");
        return None;
    }
    Some(image)
}

fn keystore(db: &Db) -> KeyStore {
    let crypto = Crypto::new(&[7; 32]).expect("crypto");
    KeyStore::new(db.clone(), SecretStore::new(db.clone(), Some(crypto)))
}

#[tokio::test]
async fn the_image_accepts_egrets_token_and_refuses_it_for_another_instance() {
    let Some(image) = image() else { return };
    let own = egret_test_db::fresh().await.expect("test database");
    let db = Db::connect(own.url(), 4).await.expect("connect");
    let keys = keystore(&db);

    let slug = format!("pkg{}", Uuid::new_v4().simple());
    let workspace: Uuid =
        sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(&slug)
            .fetch_one(&db.pool)
            .await
            .expect("workspace");
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO airflow.instances \
         (name, workspace_id, workspace_name, tier, namespace, max_task_pods) \
         VALUES ('pkg', $1, 'pkg', 'production', 'pkg', 1) RETURNING id",
    )
    .bind(workspace)
    .fetch_one(&db.pool)
    .await
    .expect("instance");

    keys.ensure_instance_keys(instance).await.expect("keys");
    let secrets = keys.instance_keys(instance).await.expect("keys");
    keys.ensure_own_key().await.expect("own key");
    let next = keys.publish_next().await.expect("next key");

    // World readable: the image runs as a user of its own.
    let dir = std::env::temp_dir().join(format!("egret-a3-keys-{}", Uuid::new_v4().simple()));
    std::fs::create_dir(&dir).expect("dir");
    let jwks = keys.jwks().await.expect("jwks").to_string();
    std::fs::write(dir.join("jwks.json"), jwks).expect("jwks file");
    std::fs::write(dir.join("signing.pem"), &secrets.exec_signing.private_pem).expect("key file");

    let container = Container(format!("egret-a3-keys-{}", Uuid::new_v4().simple()));
    let env = [
        format!("EGRET_AIRFLOW_INSTANCE_ID={instance}"),
        format!("EGRET_AIRFLOW_WORKSPACE_ID={workspace}"),
        "EGRET_AIRFLOW_PUBLIC_KEYS=/keys/jwks.json".into(),
        format!("AIRFLOW__CORE__FERNET_KEY={}", secrets.fernet),
        format!("AIRFLOW__API__SECRET_KEY={}", secrets.api_secret),
        "AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH=/keys/signing.pem".into(),
        format!("AIRFLOW__API_AUTH__JWT_KID={}", secrets.exec_signing.kid),
        "AIRFLOW__CORE__LOAD_EXAMPLES=false".into(),
    ];
    let volume = format!("{}:/keys:ro", dir.display());
    let mut args = vec![
        "run",
        "-d",
        "--name",
        &container.0,
        "--memory",
        "2g",
        "-v",
        &volume,
    ];
    for value in &env {
        args.extend(["-e", value]);
    }
    args.extend([
        "--entrypoint",
        "bash",
        &image,
        "-c",
        "airflow db migrate && exec timeout 900 airflow api-server --workers 1",
    ]);
    let (ok, out) = docker(&args);
    assert!(ok, "{out}");
    let (ok, out) = docker(&[
        "inspect",
        "--format",
        "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
        &container.0,
    ]);
    assert!(ok, "{out}");
    let address: IpAddr = out.trim().parse().expect("container address");
    let service = InstanceService::new("test", "api").expect("labels");
    let api = ApiClient::resolving(&service, address).expect("client");

    let end = Instant::now() + Duration::from_secs(400);
    let health = loop {
        match api.health().await {
            Ok(health) => break health,
            Err(e) if Instant::now() > end => {
                panic!(
                    "no answer: {e}\n{}",
                    docker(&["logs", "--tail", "40", &container.0]).1
                )
            }
            Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    };
    assert_eq!(health.metadatabase.expect("database").status, "healthy");
    assert_eq!(api.version().await.expect("version").version, "3.4.1");

    let request = TokenRequest {
        instance,
        workspace,
        sub: "user-1",
        op: Operation::Read,
        read_extra: &[],
    };
    let token = keys.api_token(request).await.expect("token");
    assert_eq!(
        api.accepts(&token).await,
        Ok(true),
        "made for this instance"
    );
    let (ok, out) = docker(&["exec", &container.0, "python", "-c", INSIDE, token.expose()]);
    assert!(ok && out.contains("inside-ok"), "{out}");

    for (name, other) in [
        (
            "another instance",
            TokenRequest {
                instance: Uuid::new_v4(),
                ..request
            },
        ),
        (
            "another workspace",
            TokenRequest {
                workspace: Uuid::new_v4(),
                ..request
            },
        ),
    ] {
        let token = keys.api_token(other).await.expect("token");
        assert_eq!(api.accepts(&token).await, Ok(false), "{name}");
    }

    // The next key was in the file the instance read, so it may sign now.
    keys.activate_next(&next).await.expect("activate");
    let token = keys.api_token(request).await.expect("token");
    assert_eq!(
        api.accepts(&token).await,
        Ok(true),
        "signed by the next key"
    );
    // A key the instance has not read is refused until a restart.
    keys.replace_own_key().await.expect("replace");
    let token = keys.api_token(request).await.expect("token");
    assert_eq!(api.accepts(&token).await, Ok(false), "a key it never read");

    std::fs::remove_dir_all(&dir).ok();
}
