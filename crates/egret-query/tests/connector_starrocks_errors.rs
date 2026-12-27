//! #1365: what the StarRocks connector says when the engine refuses. StarRocks answers 5203
//! both for a table the reader has no grant on and for `EXECUTE AS` without IMPERSONATE; the
//! first is the reader's missing access, the second the connection's setup.
//!
//! A fake frontend speaks just enough of the MySQL protocol, so no engine is needed. The same
//! answers from a real StarRocks are in `connector_starrocks.rs`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use egret_query::execution::connector::{build_connector, ConnSpec, Connector};
use egret_query::execution::model::Limits;
use egret_query::registry::model::{ConnOptions, Engine};
use egret_query::EngineError;
use egret_query_api::Param;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// The error every statement gets, unless `only` names the one that fails.
#[derive(Clone, Copy)]
struct Refusal {
    only: Option<&'static str>,
    code: u16,
    message: &'static str,
}

const NO_SELECT: Refusal = Refusal {
    only: Some("salaries"),
    code: 5203,
    message: "Access denied; you need the SELECT privilege(s) on TABLE salaries",
};
const NO_IMPERSONATE: Refusal = Refusal {
    only: Some("EXECUTE AS"),
    code: 5203,
    message: "Access denied; you need the IMPERSONATE privilege(s) on USER ann",
};

async fn send(s: &mut TcpStream, seq: u8, body: &[u8]) -> std::io::Result<()> {
    let len = (body.len() as u32).to_le_bytes();
    let mut packet = vec![len[0], len[1], len[2], seq];
    packet.extend_from_slice(body);
    s.write_all(&packet).await
}

async fn read(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    let mut body = vec![0u8; u32::from_le_bytes([head[0], head[1], head[2], 0]) as usize];
    s.read_exact(&mut body).await?;
    Ok(body)
}

const OK: [u8; 7] = [0, 0, 0, 2, 0, 0, 0];

async fn serve(
    mut s: TcpStream,
    refusal: Refusal,
    seen: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let mut hello = b"\x0a8.0.33\0\x01\0\0\0saltsalt\0".to_vec();
    // LONG_PASSWORD, CONNECT_WITH_DB, PROTOCOL_41, TRANSACTIONS, SECURE_CONNECTION; PLUGIN_AUTH.
    hello.extend_from_slice(&0xA209u16.to_le_bytes());
    hello.extend_from_slice(&[33, 2, 0]);
    hello.extend_from_slice(&0x0008u16.to_le_bytes());
    hello.push(21);
    hello.extend_from_slice(&[0; 10]);
    hello.extend_from_slice(b"saltsaltsalt\0mysql_native_password\0");
    send(&mut s, 0, &hello).await?;
    read(&mut s).await?;
    send(&mut s, 2, &OK).await?;
    loop {
        let command = read(&mut s).await?;
        // COM_QUERY and COM_STMT_PREPARE carry a statement; anything else ends the talk.
        if !matches!(command.first(), Some(0x03 | 0x16)) {
            return Ok(());
        }
        let sql = String::from_utf8_lossy(&command[1..]).into_owned();
        seen.lock().unwrap().push(sql.clone());
        if refusal.only.is_none_or(|part| sql.contains(part)) {
            let mut e = vec![0xff];
            e.extend_from_slice(&refusal.code.to_le_bytes());
            e.extend_from_slice(b"#42000");
            e.extend_from_slice(refusal.message.as_bytes());
            send(&mut s, 1, &e).await?;
        } else {
            send(&mut s, 1, &OK).await?;
        }
    }
}

/// A connector that logs in as the service user and runs as `ann`, and the statements sent.
async fn connector(refusal: Refusal) -> (Box<dyn Connector>, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = i32::from(l.local_addr().unwrap().port());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            tokio::spawn(serve(s, refusal, log.clone()));
        }
    });
    let c = build_connector(&ConnSpec {
        engine: Engine::StarRocks,
        host: "127.0.0.1".into(),
        port,
        options: ConnOptions {
            user: Some("svc".into()),
            impersonate: Some(true),
            ..Default::default()
        },
        secret: None,
        session_user: Some("ann".into()),
        bearer_token: None,
    });
    (c, seen)
}

/// The error of each way the connector runs a statement: text, prepared, and both describes.
async fn all_verbs(c: &dyn Connector) -> Vec<(&'static str, EngineError)> {
    let limits = Limits {
        max_rows: 10,
        timeout: Duration::from_secs(10),
    };
    let t = Duration::from_secs(10);
    let one = [Param::I64(1)];
    let cancel = CancellationToken::new;
    let plain = "SELECT * FROM salaries";
    let bound = "SELECT * FROM salaries WHERE id = ?";
    vec![
        (
            "execute",
            c.execute(plain, &limits, cancel()).await.unwrap_err(),
        ),
        (
            "execute_with_params",
            c.execute_with_params(bound, &one, &limits, cancel())
                .await
                .unwrap_err(),
        ),
        ("describe", c.describe(plain, t).await.unwrap_err()),
        (
            "describe_with_params",
            c.describe_with_params(bound, 1, t).await.unwrap_err(),
        ),
    ]
}

#[tokio::test]
async fn a_refused_table_keeps_the_engines_code_on_every_verb() {
    let (c, seen) = connector(NO_SELECT).await;
    for (verb, e) in all_verbs(&*c).await {
        match e {
            EngineError::EngineCode { code, message } => {
                assert_eq!(code, "5203", "{verb}");
                assert!(message.contains("ERROR 5203 (42000)"), "{verb}: {message}");
            }
            other => panic!("{verb}: expected the engine's code, got {other:?}"),
        }
    }
    // The refusal is of the reader's own statement: every one ran as ann.
    let seen = seen.lock().unwrap();
    let switches = seen.iter().filter(|s| s.contains("EXECUTE AS `ann`"));
    assert_eq!(switches.count(), 4, "{seen:?}");
}

#[tokio::test]
async fn a_login_that_may_not_impersonate_is_a_setup_fault_on_every_verb() {
    let (c, seen) = connector(NO_IMPERSONATE).await;
    for (verb, e) in all_verbs(&*c).await {
        assert!(matches!(e, EngineError::Impersonation(_)), "{verb}: {e:?}");
        let shown = e.to_string();
        assert!(!shown.to_lowercase().contains("denied"), "{verb}: {shown}");
        assert!(shown.contains("administrator"), "{verb}: {shown}");
    }
    assert!(
        !seen.lock().unwrap().iter().any(|s| s.contains("salaries")),
        "the statement must not run as the service login"
    );
}

#[tokio::test]
async fn a_missing_table_keeps_its_own_code() {
    let (c, _) = connector(Refusal {
        only: Some("salaries"),
        code: 5502,
        message: "Unknown table 'hr.salaries'",
    })
    .await;
    for (verb, e) in all_verbs(&*c).await {
        assert!(
            matches!(&e, EngineError::EngineCode { code, .. } if code == "5502"),
            "{verb}: {e:?}"
        );
    }
}
