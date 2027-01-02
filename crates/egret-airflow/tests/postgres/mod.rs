//! A PostgreSQL server of the test's own, and a proxy that drops a connection at a chosen
//! statement.

use egret_airflow::ManagedDatabases;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use testcontainers::core::WaitFor;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const ADMIN: &str = "egret_admin";
pub const PASSWORD: &str = "instance-Passw0rd-never-in-a-log";

pub struct Server {
    /// Dropping it removes the container, also when a test fails.
    container: ContainerAsync<GenericImage>,
    host: String,
    port: u16,
}

impl Server {
    pub async fn start(version: &str) -> Option<Self> {
        let started = GenericImage::new("postgres", version)
            .with_wait_for(WaitFor::message_on_stdout(
                "PostgreSQL init process complete",
            ))
            .with_env_var("POSTGRES_PASSWORD", "postgres")
            .with_cmd(["postgres", "-c", "fsync=off", "-c", "log_statement=all"])
            .with_startup_timeout(Duration::from_secs(180))
            .start()
            .await;
        let container = match started {
            Ok(c) => c,
            Err(e) if std::env::var("EGRET_ALLOW_DB_SKIP").as_deref() == Ok("1") => {
                eprintln!("SKIPPED: no PostgreSQL {version} container: {e}");
                return None;
            }
            Err(e) => panic!("a PostgreSQL {version} container (Docker): {e}"),
        };
        // `localhost` may try `::1` first, where the container does not listen.
        let host = container.get_host().await.expect("host").to_string();
        let host = if host == "localhost" {
            "127.0.0.1".to_string()
        } else {
            host
        };
        let port = container.get_host_port_ipv4(5432).await.expect("port");
        let server = Self {
            container,
            host,
            port,
        };
        // The entrypoint restarts the server after init.
        for _ in 0..300 {
            if PgConnection::connect_with(
                &server.options().username("postgres").password("postgres"),
            )
            .await
            .is_ok()
            {
                return Some(server);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("PostgreSQL {version} did not answer");
    }

    pub fn options(&self) -> PgConnectOptions {
        PgConnectOptions::new()
            .host(&self.host)
            .port(self.port)
            .ssl_mode(PgSslMode::Disable)
    }

    pub fn url(&self, user: &str, password: &str, database: &str) -> String {
        format!(
            "postgres://{user}:{password}@{}:{}/{database}?sslmode=disable",
            self.host, self.port
        )
    }

    /// The account the operator would give: it may create roles and databases, and no more.
    pub async fn admin(&self) {
        self.run("CREATE ROLE egret_admin LOGIN CREATEDB CREATEROLE PASSWORD 'admin'")
            .await;
    }

    pub async fn superuser(&self, database: &str) -> PgConnection {
        let options = self
            .options()
            .username("postgres")
            .password("postgres")
            .database(database);
        PgConnection::connect_with(&options).await.expect("connect")
    }

    pub async fn role(&self, role: &str, database: &str) -> Result<PgConnection, sqlx::Error> {
        let options = self
            .options()
            .username(role)
            .password(PASSWORD)
            .database(database);
        PgConnection::connect_with(&options).await
    }

    pub async fn run(&self, sql: &str) {
        self.run_in("postgres", sql).await;
    }

    /// One statement at a time, as `psql` runs a pasted command.
    pub async fn run_in(&self, database: &str, sql: &str) {
        let mut connection = self.superuser(database).await;
        for statement in statements(sql) {
            sqlx::raw_sql(AssertSqlSafe(statement.clone()))
                .execute(&mut connection)
                .await
                .unwrap_or_else(|e| panic!("{statement}: {e}"));
        }
        connection.close().await.expect("close");
    }

    pub async fn scalar<T>(&self, sql: &'static str, name: &str) -> T
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(sql)
            .bind(name)
            .fetch_one(&mut self.superuser("postgres").await)
            .await
            .expect("query")
    }

    pub async fn owner_of(&self, database: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT pg_get_userbyid(datdba)::text FROM pg_database WHERE datname = $1",
        )
        .bind(database)
        .fetch_optional(&mut self.superuser("postgres").await)
        .await
        .expect("owner")
    }

    pub async fn public_can_connect(&self, database: &str) -> bool {
        self.scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_database d, \
             aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a \
             WHERE d.datname = $1 AND a.grantee = 0 AND a.privilege_type = 'CONNECT')",
            database,
        )
        .await
    }

    pub async fn can_login(&self, role: &str) -> bool {
        self.scalar("SELECT rolcanlogin FROM pg_roles WHERE rolname = $1", role)
            .await
    }

    pub async fn log(&self) -> String {
        let bytes = self.container.stderr_to_vec().await.expect("log");
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// Splits at `;` outside quoted names; lines starting with `--` are comments.
fn statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut chars = sql.chars().peekable();
    while let Some(c) = chars.next() {
        if quote.is_none() && c == '-' && chars.peek() == Some(&'-') {
            for c in chars.by_ref() {
                if c == '\n' {
                    break;
                }
            }
            continue;
        }
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ';' => {
                out.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    out.push(current);
    out.retain(|s| !s.trim().is_empty());
    out
}

#[derive(Debug, Clone, Copy)]
pub enum Cut {
    /// The server never gets the statement.
    Before,
    /// The server gets it, and its answer is lost.
    After,
}

/// A pooler in front of the server: its clients name a user and a database of its own.
pub struct Pooler {
    pub url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Pooler {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Pooler {
    pub const USER: &str = "egret_admin.tenant";
    pub const DATABASE: &str = "pooled";

    pub async fn start(server: &Server) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let upstream = format!("{}:{}", server.host, server.port);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut server) = TcpStream::connect(&upstream).await else {
                    return;
                };
                tokio::spawn(async move {
                    // Without TLS the first message is the startup message: its length, the
                    // protocol, and names and values ended by a zero byte.
                    let mut length = [0u8; 4];
                    client.read_exact(&mut length).await.ok()?;
                    let size = (u32::from_be_bytes(length) as usize).checked_sub(4)?;
                    let mut body = vec![0u8; size];
                    client.read_exact(&mut body).await.ok()?;
                    let mut renamed = body.get(..4)?.to_vec();
                    for part in body.get(4..)?.split_inclusive(|b| *b == 0) {
                        renamed.extend_from_slice(match part {
                            b"egret_admin.tenant\0" => b"egret_admin\0",
                            b"pooled\0" => b"postgres\0",
                            other => other,
                        });
                    }
                    let length = (renamed.len() as u32 + 4).to_be_bytes();
                    server.write_all(&length).await.ok()?;
                    server.write_all(&renamed).await.ok()?;
                    tokio::io::copy_bidirectional(&mut client, &mut server)
                        .await
                        .ok()
                });
            }
        });
        Self {
            url: format!(
                "postgres://{}:admin@127.0.0.1:{port}/{}?sslmode=disable",
                Self::USER,
                Self::DATABASE
            ),
            task,
        }
    }
}

/// Forwards to the server until a client sends `needle` for the first time; that connection ends.
pub struct Proxy {
    port: u16,
    cut: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Proxy {
    pub async fn start(server: &Server, needle: &'static str, cut: Cut) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let done = Arc::new(AtomicBool::new(false));
        let upstream = format!("{}:{}", server.host, server.port);
        let flag = done.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else {
                    return;
                };
                let Ok(server) = TcpStream::connect(&upstream).await else {
                    return;
                };
                tokio::spawn(forward(client, server, needle, cut, flag.clone()));
            }
        });
        Self {
            port,
            cut: done,
            task,
        }
    }

    pub fn managed(&self) -> ManagedDatabases {
        ManagedDatabases::new(&format!(
            "postgres://{ADMIN}:admin@127.0.0.1:{}/postgres?sslmode=disable",
            self.port
        ))
        .expect("url")
    }

    pub fn cut_happened(&self) -> bool {
        self.cut.load(Ordering::SeqCst)
    }
}

async fn forward(
    mut client: TcpStream,
    mut server: TcpStream,
    needle: &str,
    cut: Cut,
    done: Arc<AtomicBool>,
) {
    let mut from_client = [0u8; 16384];
    let mut from_server = [0u8; 16384];
    loop {
        tokio::select! {
            read = client.read(&mut from_client) => {
                let Ok(n @ 1..) = read else { return };
                let bytes = &from_client[..n];
                let hit = bytes.windows(needle.len()).any(|w| w == needle.as_bytes())
                    && !done.swap(true, Ordering::SeqCst);
                if hit && matches!(cut, Cut::Before) {
                    return;
                }
                if server.write_all(bytes).await.is_err() {
                    return;
                }
                if hit {
                    // Wait for the answer, so that the server has run it, and lose it.
                    let _ = server.read(&mut from_server).await;
                    return;
                }
            }
            read = server.read(&mut from_server) => {
                let Ok(n @ 1..) = read else { return };
                if client.write_all(&from_server[..n]).await.is_err() {
                    return;
                }
            }
        }
    }
}
