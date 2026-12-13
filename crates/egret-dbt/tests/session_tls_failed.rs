//! #961: a pod egret cannot complete the TLS handshake with answers 503 `session_tls_failed`,
//! fails the session (error starts with `session_tls_failed:`) and says nothing about the
//! certificates. A plain network failure keeps its own code.

mod common;
use axum::http::StatusCode;
use common::rig::*;
use egret_dbt::tls::DbtCa;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;

fn der(pem: &str) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(pem.as_bytes())
        .map(|c| c.unwrap())
        .collect()
}

/// A TLS 1.3 "pod" that presents a certificate from `ca` (not egret's) and answers `{}`.
async fn foreign_pod(ca: &DbtCa) -> u16 {
    let _ = tokio_rustls::rustls::crypto::ring::default_provider().install_default();
    let pod = ca.issue_pod(uuid::Uuid::new_v4()).unwrap();
    let key: PrivateKeyDer<'static> =
        PrivateKeyDer::from_pem_slice(pod.key_pem.as_bytes()).unwrap();
    let cfg =
        ServerConfig::builder_with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(der(&pod.cert_pem), key)
            .unwrap();
    let acc = TlsAcceptor::from(Arc::new(cfg));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let acc = acc.clone();
            tokio::spawn(async move {
                if let Ok(mut t) = acc.accept(s).await {
                    let mut b = [0u8; 1024];
                    let _ = t.read(&mut b).await;
                    let _ = t
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")
                        .await;
                }
            });
        }
    });
    port
}

fn tls_launcher(port: u16) -> FakeLauncher {
    let l = FakeLauncher::default();
    *l.tls_port.lock().unwrap() = Some(port);
    l
}

#[tokio::test]
async fn a_pod_signed_by_another_ca_is_a_503_session_tls_failed_and_fails_the_session() {
    let (mine, theirs) = (
        Arc::new(DbtCa::generate(chrono::Duration::hours(72)).unwrap()),
        DbtCa::generate(chrono::Duration::hours(72)).unwrap(),
    );
    let port = foreign_pod(&theirs).await;
    let r = rig_with(tls_launcher(port), false, "ranger").await;
    r.fx.studio.as_ref().unwrap().set_ca(mine);
    r.start(&r.dev).await;
    // The clone at ready (#1172) is the first call into the pod, so the TLS failure now fails
    // the session by itself shortly after it became ready, with no user call needed.
    let mut sess = r.settle(&r.dev).await;
    for _ in 0..200 {
        if sess["state"] != "ready" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        sess = r.get(&r.dev).await.1;
    }
    assert_eq!(sess["state"], "failed", "{sess}");

    // Whoever calls into the pod first gets 503 `session_tls_failed`; a later call finds the
    // session over. Either way nothing about the certificates reaches the client.
    let path = format!("/projects/{}/session/files", r.project);
    let (s, b) = r.fx.send_json("GET", &path, Some(&r.dev), false, "").await;
    assert!(
        (s == StatusCode::SERVICE_UNAVAILABLE && b["code"] == "session_tls_failed")
            || (s == StatusCode::CONFLICT && b["code"] == "session_not_ready"),
        "{s} {b}"
    );
    for msg in [&b["error"], &sess["error"]] {
        let msg = msg.as_str().unwrap_or_default().to_lowercase();
        for leak in [
            "certificate",
            "unknownissuer",
            "x509",
            "rustls",
            "127.0.0.1",
        ] {
            assert!(!msg.contains(leak), "{msg}");
        }
    }

    let (_, sess) = r.get(&r.dev).await;
    assert_eq!(sess["state"], "failed", "{sess}");
    assert!(
        sess["error"]
            .as_str()
            .unwrap()
            .starts_with("session_tls_failed:"),
        "{sess}"
    );
    assert!(
        !r.launcher.stops.lock().unwrap().is_empty(),
        "the pod is stopped"
    );
}

#[tokio::test]
async fn a_plain_network_failure_is_not_session_tls_failed() {
    let mine = Arc::new(DbtCa::generate(chrono::Duration::hours(72)).unwrap());
    // A TLS route to a port nothing listens on.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let r = rig_with(tls_launcher(port), false, "ranger").await;
    r.fx.studio.as_ref().unwrap().set_ca(mine);
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
    let path = format!("/projects/{}/session/files", r.project);
    let (s, b) = r.fx.send_json("GET", &path, Some(&r.dev), false, "").await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "session_not_ready");
    let (_, sess) = r.get(&r.dev).await;
    assert!(
        !sess["error"]
            .as_str()
            .unwrap_or("")
            .starts_with("session_tls_failed"),
        "{sess}"
    );
}
