//! #961: egret's mTLS client against the REAL session server (`dbt-image/`), started through the
//! subprocess launcher with a certificate issued by egret's CA. Needs `python3`; skipped
//! (loudly) without it. No database.

use egret_dbt::tls::{DbtCa, TlsRoute};
use egret_dbt::{DbtSessionLauncher, LaunchSpec, SubprocessDbtLauncher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const BEARER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const GIT_BEARER: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

fn launcher(data: PathBuf) -> SubprocessDbtLauncher {
    let image = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dbt-image");
    let image = image.canonicalize().expect("dbt-image/");
    SubprocessDbtLauncher::new(
        vec![
            "env".into(),
            format!("PYTHONPATH={}", image.display()),
            format!(
                "EGRET_DBT_OVERRIDES={}",
                image.join("packages/egret_overrides").display()
            ),
            "python3".into(),
            "-m".into(),
            "egret_dbt_server".into(),
        ],
        data,
        Duration::from_secs(30),
    )
}

#[tokio::test]
async fn egret_and_the_real_session_server_speak_mtls() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("python3 missing; skipped");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("egret-dbt-tls-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let ca = DbtCa::generate(chrono::Duration::hours(72)).unwrap();
    let session = Uuid::new_v4();
    let pod = ca.issue_pod(session).unwrap();
    let l = Arc::new(launcher(tmp.clone()));
    let spec = LaunchSpec {
        session_id: session,
        volume_key: "k1".into(),
        bearer: BEARER.into(),
        git_bearer: GIT_BEARER.into(),
        tls: Some(pod.clone()),
        dbt_version: "1.10".into(),
    };
    let up = l.launch(&spec).await.expect("the server starts with TLS");
    assert!(up.endpoint.starts_with("https://dbt-s-"), "{}", up.endpoint);
    assert!(up.git_endpoint.starts_with("https://dbt-s-"));
    let route: TlsRoute = up.tls.clone().expect("a TLS route");
    let port: u16 = up.endpoint.rsplit(':').next().unwrap().parse().unwrap();
    let git_port: u16 = up.git_endpoint.rsplit(':').next().unwrap().parse().unwrap();

    // The key file is private to egret's user.
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(tmp.join(format!("{session}.tls/key.pem"))).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }

    let c = ca.client_for(&route, port).unwrap();
    let ok = c
        .get(format!("{}/healthz", up.endpoint))
        .send()
        .await
        .expect("mTLS handshake with the real server");
    assert_eq!(ok.status(), 200);
    // The bearer still decides: right one passes, wrong one is 401.
    let r = c
        .get(format!("{}/files", up.endpoint))
        .bearer_auth("nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // The git sidecar needs the same client certificate.
    let g = ca.client_for(&route, git_port).unwrap();
    assert!(g
        .get(format!("{}/healthz", up.git_endpoint))
        .send()
        .await
        .is_ok());

    // No client certificate, a client from another CA, and plain HTTP all fail.
    let bare = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(reqwest::Certificate::from_pem(pod.ca_pem.as_bytes()).unwrap())
        .resolve(&route.host, std::net::SocketAddr::new(route.ip, port))
        .build()
        .unwrap();
    assert!(bare
        .get(format!("{}/healthz", up.endpoint))
        .send()
        .await
        .is_err());
    let stranger = DbtCa::generate(chrono::Duration::hours(72)).unwrap();
    let sc = stranger.client_for(&route, port).unwrap();
    assert!(sc
        .get(format!("{}/healthz", up.endpoint))
        .send()
        .await
        .is_err());
    let plain = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    assert!(plain
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await
        .is_err());

    l.stop(&up.pod_ref).await.unwrap();
    // The pod's private key does not outlive the pod.
    assert!(!tmp.join(format!("{session}.tls")).exists());
    let _ = std::fs::remove_dir_all(&tmp);
}
