//! The certificates egret issues (rcgen) against the real pod listener (`dbt-image`, Python's
//! `ssl`): the pair has to agree on SAN, key usage and the client subject, or no session opens.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::Arc;

use egret_dbt::pki::{build_client, host_for, Ca, PodDns, LEAF_TTL};

const SCRIPT: &str = r#"
import sys
sys.path.insert(0, sys.argv[3])
from egret_dbt_server import server, tls
srv = server.serve("127.0.0.1", 0, sys.argv[2], "bearer-token-0123456789abcdef", tls=tls.server_context(sys.argv[1]))
print(srv.server_address[1], flush=True)
srv.serve_forever()
"#;

struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &std::path::Path, ws: &std::path::Path) -> (Child, u16) {
    let image = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dbt-image");
    let mut c = Command::new("python3")
        .args(["-c", SCRIPT])
        .arg(dir)
        .arg(ws)
        .arg(image.canonicalize().unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("python3 is needed for this test");
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line.trim().parse().expect("the server prints its port");
    (Child(c), port)
}

fn write_pod_files(dir: &std::path::Path, ca: &Ca, host: &str) {
    let leaf = ca.issue_server(host, LEAF_TTL).unwrap();
    std::fs::write(dir.join("tls.crt"), &leaf.cert_pem).unwrap();
    std::fs::write(dir.join("tls.key"), &leaf.key_pem).unwrap();
    std::fs::write(dir.join("ca.crt"), &ca.cert_pem).unwrap();
}

fn load(c: (Ca, String)) -> Arc<Ca> {
    Arc::new(Ca::load(c.0.id, &c.0.cert_pem, &c.1).unwrap())
}

#[tokio::test]
async fn egrets_client_gets_through_the_pods_python_listener_and_a_foreign_one_does_not() {
    let tmp = std::env::temp_dir().join(format!("egret-pki-interop-{}", uuid::Uuid::new_v4()));
    let (certs, ws) = (tmp.join("tls"), tmp.join("ws"));
    std::fs::create_dir_all(&certs).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let ca = load(Ca::generate().unwrap());
    let host = host_for("dbt-s-0123456789abcdef");
    write_pod_files(&certs, &ca, &host);
    let (_pod, port) = start(&certs, &ws);

    let dns = Arc::new(PodDns::default());
    dns.set(&host, "127.0.0.1".parse().unwrap());
    let url = format!("https://{host}:{port}/healthz");

    // egret's own client: handshake and request go through (the bearer is the second layer).
    let ok = build_client(ca.clone(), dns.clone()).unwrap();
    let r = ok
        .get(&url)
        .bearer_auth("bearer-token-0123456789abcdef")
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());

    // Another CA's client certificate never reaches the application: the pod refuses the
    // handshake (the other CA's roots do not even trust the pod, so it fails on either side).
    let foreign = load(Ca::generate().unwrap());
    let bad = build_client(foreign, dns).unwrap();
    assert!(bad
        .get(&url)
        .bearer_auth("bearer-token-0123456789abcdef")
        .send()
        .await
        .is_err());
    let _ = std::fs::remove_dir_all(&tmp);
}
