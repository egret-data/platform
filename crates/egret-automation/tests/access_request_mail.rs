//! KI-210: the notifier that turns an access-request mail into an SMTP message
//! through the workspace's own settings. A tiny in-process SMTP server records
//! what arrives, so "no mail when unconfigured" and "failure is contained" are
//! observed on the wire, not assumed.

use egret_automation::deliver::access_request_mail::{MailOutcome, SmtpAccessRequestNotifier};
use egret_automation::deliver::smtp_config::{SmtpConfigBody, SmtpConfigRepo, TlsMode};
use egret_workspace::notify::{AccessRequestMail, AccessRequestNotifier};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

/// Minimal SMTP: accepts everything, records RCPT addresses and the DATA text.
async fn fake_smtp() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let (r, mut w) = sock.into_split();
                let mut r = BufReader::new(r);
                let _ = w.write_all(b"220 fake ready\r\n").await;
                let mut in_data = false;
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if in_data {
                        if line == ".\r\n" {
                            in_data = false;
                            let _ = w.write_all(b"250 queued\r\n").await;
                        } else {
                            log.lock()
                                .unwrap()
                                .push(format!("DATA {}", line.trim_end()));
                        }
                        continue;
                    }
                    let up = line.to_ascii_uppercase();
                    let reply: &[u8] = if up.starts_with("EHLO") || up.starts_with("HELO") {
                        b"250 fake\r\n"
                    } else if up.starts_with("DATA") {
                        in_data = true;
                        b"354 go\r\n"
                    } else if up.starts_with("QUIT") {
                        let _ = w.write_all(b"221 bye\r\n").await;
                        return;
                    } else {
                        if up.starts_with("RCPT") {
                            log.lock().unwrap().push(line.trim_end().to_string());
                        }
                        b"250 ok\r\n"
                    };
                    let _ = w.write_all(reply).await;
                }
            });
        }
    });
    (port, seen)
}

async fn workspace(pool: &sqlx::PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, 'W') RETURNING id")
        .bind(format!("w-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .unwrap()
}

fn repo(pool: &sqlx::PgPool) -> SmtpConfigRepo {
    let db = egret_metastore::Db { pool: pool.clone() };
    SmtpConfigRepo::new(
        db.clone(),
        egret_secrets::SecretStore::new(db, Some(egret_secrets::Crypto::new(&[3u8; 32]).unwrap())),
    )
}

fn mail(ws: Uuid, to: &[&str]) -> AccessRequestMail {
    AccessRequestMail {
        workspace_id: ws,
        to: to.iter().map(|s| s.to_string()).collect(),
        subject: "[Egret] test".into(),
        body: "hello from the test".into(),
    }
}

async fn configure(r: &SmtpConfigRepo, ws: Uuid, port: u16) {
    r.upsert(
        ws,
        &SmtpConfigBody {
            host: "127.0.0.1".into(),
            port: port as i32,
            username: None,
            from_address: "egret@example.test".into(),
            from_name: None,
            tls_mode: TlsMode::None,
            password: None,
        },
        None,
    )
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn mail_goes_out_through_the_workspace_smtp_settings(pool: sqlx::PgPool) {
    let ws = workspace(&pool).await;
    let r = repo(&pool);
    let (port, seen) = fake_smtp().await;
    configure(&r, ws, port).await;
    let n = SmtpAccessRequestNotifier::new(r);
    let out = n.deliver(&mail(ws, &["a@x.test", "b@x.test"])).await;
    assert_eq!(out, MailOutcome::Sent);
    let log = seen.lock().unwrap().join("\n");
    assert!(
        log.contains("a@x.test") && log.contains("b@x.test"),
        "{log}"
    );
    assert!(log.contains("hello from the test"), "{log}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn no_smtp_settings_means_no_mail_and_no_error(pool: sqlx::PgPool) {
    let ws = workspace(&pool).await;
    let other = workspace(&pool).await;
    let r = repo(&pool);
    let (port, seen) = fake_smtp().await;
    // Another workspace's relay must not be borrowed.
    configure(&r, other, port).await;
    let n = SmtpAccessRequestNotifier::new(r);
    assert_eq!(
        n.deliver(&mail(ws, &["a@x.test"])).await,
        MailOutcome::NotConfigured
    );
    n.notify(mail(ws, &["a@x.test"])).await; // must return normally
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing may reach another workspace's relay"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_unreachable_relay_is_contained(pool: sqlx::PgPool) {
    let ws = workspace(&pool).await;
    let r = repo(&pool);
    // A port nobody listens on: bind then drop.
    let dead = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    configure(&r, ws, dead).await;
    let n = SmtpAccessRequestNotifier::new(r);
    assert!(matches!(
        n.deliver(&mail(ws, &["a@x.test"])).await,
        MailOutcome::Failed(_)
    ));
    n.notify(mail(ws, &["a@x.test"])).await; // logs, does not panic
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_empty_recipient_list_sends_nothing(pool: sqlx::PgPool) {
    let ws = workspace(&pool).await;
    let r = repo(&pool);
    let (port, seen) = fake_smtp().await;
    configure(&r, ws, port).await;
    let n = SmtpAccessRequestNotifier::new(r);
    let _ = n.deliver(&mail(ws, &[])).await;
    assert!(seen.lock().unwrap().is_empty());
}

/// `#[sqlx::test]` resolves `DATABASE_URL` through dotenvy, so an unexported
/// variable does not skip these tests — it silently points them at the database
/// `.env` names, which is the DEV one. See
/// `egret_test_db::assert_database_url_is_exported`.
#[test]
fn database_url_is_exported_rather_than_read_from_dotenv() {
    egret_test_db::assert_database_url_is_exported();
}
