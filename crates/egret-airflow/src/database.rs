//! The PostgreSQL database of an instance and the wall around it (design §4, §6 I3 and "The
//! database has two modes").
//!
//! This code holds an administrator account of a server that may carry other people's databases,
//! so it keeps two rules:
//!
//! - It changes or drops only the role and database whose name holds this instance's id, and only
//!   when the role carries Egret's mark and owns the database.
//! - What is wrong with anything else is returned as a command for a person to run. It is never run.

use std::future::Future;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use rand::RngCore as _;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{AssertSqlSafe, ConnectOptions, Connection};
use uuid::Uuid;

use crate::types::{AirflowCheckState, AirflowDatabaseMode};

/// Connections the instance's role may hold at once. An instance was measured at 4 idle and 15
/// after load (design §12, K-1).
pub const CONNECTION_LIMIT: i32 = 50;

/// `managed` mode creates databases from this version on.
const MANAGED_VERSION: i32 = 160_000;
const ITERATIONS: u32 = 4096;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// One step of `ensure`, `keep` or `delete`, and the catalog reads of a check.
const OPERATION_TIMEOUT: Duration = Duration::from_secs(120);

/// The name of the role, and of the database, that `managed` mode makes for an instance.
pub fn instance_database_name(instance: Uuid) -> String {
    format!("{PREFIX}{}", instance.simple())
}

const PREFIX: &str = "egret_airflow_";

/// Whether a name is one `instance_database_name` makes.
fn is_instance_name(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// A name as a quoted identifier, on one line whatever it holds.
fn quote_ident(name: &str) -> String {
    let quoted = name.replace('"', "\"\"");
    if !name.chars().any(char::is_control) {
        return format!("\"{quoted}\"");
    }
    let mut out = String::from("U&\"");
    for c in quoted.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A string as a literal that reads the same whatever `standard_conforming_strings` is.
fn quote_literal(value: &str) -> String {
    let quoted = value.replace('\'', "''");
    if value.contains('\\') {
        format!("E'{}'", quoted.replace('\\', "\\\\"))
    } else {
        format!("'{quoted}'")
    }
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    // HMAC takes a key of any length.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC key");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// The `SCRAM-SHA-256` verifier PostgreSQL stores for a password, so that no statement holds the
/// password itself.
///
/// PostgreSQL prepares a password with SASLprep first, which leaves printable ASCII as it is; the
/// password must be that.
pub fn scram_verifier(password: &str, salt: &[u8], iterations: u32) -> String {
    // PBKDF2 with one block, which is all 32 bytes need.
    let mut block = hmac(password.as_bytes(), &[salt, &1u32.to_be_bytes()].concat());
    let mut salted = block;
    for _ in 1..iterations {
        block = hmac(password.as_bytes(), &block);
        for (s, b) in salted.iter_mut().zip(block) {
            *s ^= b;
        }
    }
    let stored: [u8; 32] = Sha256::digest(hmac(&salted, b"Client Key")).into();
    format!(
        "SCRAM-SHA-256${iterations}:{}${}:{}",
        BASE64.encode(salt),
        BASE64.encode(stored),
        BASE64.encode(hmac(&salted, b"Server Key"))
    )
}

/// What `supplied` mode shows when an instance is removed and its data kept.
pub fn supplied_keep_command(role: &str) -> String {
    format!("ALTER ROLE {} NOLOGIN;", quote_ident(role))
}

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    /// The server did not answer, or the connection ended before it did.
    #[error("the database server cannot be reached")]
    Unreachable,
    #[error("the database server is too old: Egret creates databases on PostgreSQL 16 and later")]
    TooOld,
    #[error("the database administrator account needs CREATEROLE and CREATEDB")]
    AdminRights,
    /// A role or database has the instance's name, and Egret did not make it.
    #[error("the {0} with this instance's name was not made by Egret; it is left as it is")]
    NotOurs(&'static str),
    #[error("the password must be 16 or more printable ASCII characters")]
    Password,
    #[error("the administrator URL is not a PostgreSQL URL")]
    AdminUrl,
    /// The instance's database is gone, and other things on the server still name its role. The
    /// commands let go of them; Egret does not run them.
    #[error("the role cannot be dropped: other things on the server still depend on it")]
    RoleHeld(Vec<String>),
    #[error("the database server refused: {message} ({code})")]
    Server { code: String, message: String },
}

impl From<sqlx::Error> for DatabaseError {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::Database(db) => {
                let code = db.code().unwrap_or_default().into_owned();
                // The connection failed, or the server is shutting down or starting.
                if code.starts_with("08") || code.starts_with("57P") {
                    Self::Unreachable
                } else {
                    Self::Server {
                        code,
                        message: db.message().to_string(),
                    }
                }
            }
            sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => Self::Server {
                code: "decode".into(),
                message: "an answer could not be read".into(),
            },
            _ => Self::Unreachable,
        }
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, DatabaseError>>,
) -> Result<T, DatabaseError> {
    tokio::time::timeout(limit, work)
        .await
        .unwrap_or(Err(DatabaseError::Unreachable))
}

/// A session whose statements mean what they say: the role, or whoever holds its password, can
/// set a `search_path` of its own, and this replaces it.
async fn connect(options: &PgConnectOptions) -> Result<PgConnection, DatabaseError> {
    within(CONNECT_TIMEOUT, async {
        let mut connection = PgConnection::connect_with(options).await?;
        sqlx::raw_sql("SET search_path = pg_catalog")
            .execute(&mut connection)
            .await?;
        Ok(connection)
    })
    .await
}

/// A statement that takes no parameters. Its names and literals are quoted by the caller.
async fn run(connection: &mut PgConnection, sql: String) -> Result<(), DatabaseError> {
    sqlx::raw_sql(AssertSqlSafe(sql))
        .execute(connection)
        .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseFinding {
    pub problem: String,
    /// What a person can run to fix it. Egret never runs it.
    pub command: Option<String>,
}

/// The outcome of check I3.
#[derive(Debug, Clone)]
pub struct DatabaseCheck {
    pub state: AirflowCheckState,
    pub findings: Vec<DatabaseFinding>,
    /// Why something could not be looked at.
    pub not_checked: Vec<String>,
    /// Databases of other instances that accept this role. They fail their own instance's check,
    /// not this one.
    pub open_neighbours: Vec<String>,
}

/// How the instance's role reaches its database. The password is passed on its own.
#[derive(Clone)]
pub struct RoleLogin {
    pub server: PgConnectOptions,
    pub role: String,
    pub database: String,
}

/// Check I3, the same in both modes. `other_instances` names the databases of other instances that
/// their names do not give away (`supplied` mode).
///
/// It changes nothing: it reads the catalogs as the role itself, and logs in with the role to
/// every database that allows connections.
pub async fn check_database(
    login: &RoleLogin,
    password: &str,
    mode: AirflowDatabaseMode,
    other_instances: &[String],
) -> DatabaseCheck {
    let mut check = DatabaseCheck {
        state: AirflowCheckState::Passed,
        findings: Vec::new(),
        not_checked: Vec::new(),
        open_neighbours: Vec::new(),
    };
    if let Err(why) = inspect(login, password, mode, other_instances, &mut check).await {
        check
            .not_checked
            .push(format!("the check did not finish: {why}"));
    }
    // A wall found open is a failure, whatever else could not be looked at.
    check.state = if !check.findings.is_empty() {
        AirflowCheckState::Failed
    } else if !check.not_checked.is_empty() {
        AirflowCheckState::NotChecked
    } else {
        AirflowCheckState::Passed
    };
    check
}

impl DatabaseCheck {
    fn find(&mut self, problem: impl Into<String>, command: Option<String>) {
        self.findings.push(DatabaseFinding {
            problem: problem.into(),
            command,
        });
    }
}

enum Login {
    Accepted(PgConnection),
    /// The server answered with this SQLSTATE and sentence.
    Refused(String, String),
    NoAnswer,
}

async fn log_in(login: &RoleLogin, password: &str, database: &str) -> Login {
    let options = login
        .server
        .clone()
        .username(&login.role)
        .password(password)
        .database(database);
    let mut attempt = 0;
    loop {
        match tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options)).await {
            Ok(Ok(connection)) => return Login::Accepted(connection),
            Ok(Err(sqlx::Error::Database(e))) => {
                let code = e.code().unwrap_or_default().into_owned();
                // A session just closed may still count against a limit.
                if code == "53300" && attempt < 5 {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                return Login::Refused(code, e.message().to_string());
            }
            _ => return Login::NoAnswer,
        }
    }
}

/// The session in the instance's own database, or what stands in its way.
async fn own_session(
    login: &RoleLogin,
    password: &str,
    check: &mut DatabaseCheck,
) -> Result<Option<PgConnection>, DatabaseError> {
    let role = quote_ident(&login.role);
    let database = quote_ident(&login.database);
    match log_in(login, password, &login.database).await {
        Login::Accepted(mut connection) => {
            // The login may carry a `role` setting, which would make every read below answer for
            // that role instead.
            run(&mut connection, "SET ROLE NONE".into()).await?;
            run(&mut connection, "SET search_path = pg_catalog".into()).await?;
            return Ok(Some(connection));
        }
        Login::NoAnswer => return Err(DatabaseError::Unreachable),
        Login::Refused(code, message) => match code.as_str() {
            "28P01" => check.find(
                "the server does not accept the role's password",
                Some(format!("\\password {role}")),
            ),
            // `28000` is also a `pg_hba.conf` rule, which may treat the instance otherwise.
            "28000" if message.contains("not permitted to log in") => check.find(
                "the role may not log in",
                Some(format!("ALTER ROLE {role} LOGIN;")),
            ),
            "42501" => check.find(
                "the role may not connect to its own database",
                Some(format!("GRANT CONNECT ON DATABASE {database} TO {role};")),
            ),
            "3D000" => check.find("the instance's database does not exist", None),
            _ => check
                .not_checked
                .push(format!("the role could not log in: {message} ({code})")),
        },
    }
    Ok(None)
}

/// A database other than the instance's own.
#[derive(sqlx::FromRow)]
struct Other {
    name: String,
    owner: String,
    may_connect: bool,
    owned: bool,
    public: bool,
    direct: bool,
}

async fn inspect(
    login: &RoleLogin,
    password: &str,
    mode: AirflowDatabaseMode,
    other_instances: &[String],
    check: &mut DatabaseCheck,
) -> Result<(), DatabaseError> {
    let Some(mut own) = own_session(login, password, check).await? else {
        return Ok(());
    };
    let (superuser, members, others) = within(OPERATION_TIMEOUT, async {
        let superuser = attributes(&mut own, check).await?;
        let members = memberships(&mut own, check).await?;
        owned_elsewhere(&mut own, check).await?;
        own_database_grants(&mut own, mode, check).await?;
        let others: Vec<Other> = sqlx::query_as(
            "SELECT d.datname::text AS name, pg_get_userbyid(d.datdba)::text AS owner, \
             has_database_privilege(d.oid, 'CONNECT') AS may_connect, \
             d.datdba = current_user::regrole AS owned, \
             EXISTS (SELECT 1 FROM aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a \
                     WHERE a.grantee = 0 AND a.privilege_type = 'CONNECT') AS public, \
             EXISTS (SELECT 1 FROM aclexplode(d.datacl) a \
                     WHERE a.grantee = current_user::regrole AND a.privilege_type = 'CONNECT') \
                 AS direct \
             FROM pg_database d \
             WHERE d.datallowconn AND d.datconnlimit <> -2 AND d.datname <> current_database() \
             ORDER BY d.datname",
        )
        .fetch_all(&mut own)
        .await?;
        Ok((superuser, members, others))
    })
    .await?;
    let _ = own.close().await;
    // A superuser enters every database; the finding about the attribute says it all.
    if superuser {
        return Ok(());
    }

    let role = quote_ident(&login.role);
    for other in others {
        let database = quote_ident(&other.name);
        let neighbour = (is_instance_name(&other.name) && other.owner == other.name)
            || other_instances.contains(&other.name);
        // The catalog answers for every address; `pg_hba.conf` may answer Egret and the instance
        // differently.
        let accepted = other.may_connect
            || match log_in(login, password, &other.name).await {
                Login::Accepted(connection) => {
                    let _ = connection.close().await;
                    true
                }
                // Refused by the database's rights, or gone meanwhile.
                Login::Refused(code, _) if ["42501", "3D000", "55000"].contains(&code.as_str()) => {
                    false
                }
                Login::Refused(code, message) => {
                    check
                        .not_checked
                        .push(format!("database {database}: {message} ({code})"));
                    false
                }
                Login::NoAnswer => return Err(DatabaseError::Unreachable),
            };
        if !accepted {
            continue;
        }
        if neighbour {
            check.open_neighbours.push(other.name);
            continue;
        }
        let mut commands = Vec::new();
        if other.public {
            commands.push(format!(
                "REVOKE CONNECT ON DATABASE {database} FROM PUBLIC;"
            ));
        }
        if other.direct && !other.owned {
            commands.push(format!(
                "REVOKE CONNECT ON DATABASE {database} FROM {role};"
            ));
        }
        // Ownership and memberships have findings of their own, with their commands.
        if commands.is_empty() && (other.owned || members) {
            continue;
        }
        let problem = if other.public {
            format!(
                "database {database} accepts the role: PUBLIC may connect. Others who rely on \
                 that need a grant of their own"
            )
        } else {
            format!("database {database} accepts the role")
        };
        check.find(problem, (!commands.is_empty()).then(|| commands.join("\n")));
    }
    Ok(())
}

/// Returns whether the role is a superuser.
async fn attributes(
    own: &mut PgConnection,
    check: &mut DatabaseCheck,
) -> Result<bool, DatabaseError> {
    let (name, superuser, createdb, createrole, replication, bypassrls, limit): (
        String,
        bool,
        bool,
        bool,
        bool,
        bool,
        i32,
    ) = sqlx::query_as(
        "SELECT rolname::text, rolsuper, rolcreatedb, rolcreaterole, rolreplication, \
         rolbypassrls, rolconnlimit FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(own)
    .await?;
    let role = quote_ident(&name);
    for (has, attribute) in [
        (superuser, "SUPERUSER"),
        (createdb, "CREATEDB"),
        (createrole, "CREATEROLE"),
        (replication, "REPLICATION"),
        (bypassrls, "BYPASSRLS"),
    ] {
        if has {
            check.find(
                format!("the role has {attribute}"),
                Some(format!("ALTER ROLE {role} NO{attribute};")),
            );
        }
    }
    if limit < 0 {
        check.find(
            "the role has no connection limit",
            Some(format!(
                "ALTER ROLE {role} CONNECTION LIMIT {CONNECTION_LIMIT};"
            )),
        );
    }
    Ok(superuser)
}

#[derive(sqlx::FromRow)]
struct Membership {
    role: String,
    group_name: String,
    grantor: Option<String>,
    /// What the group is itself a member of.
    beyond: Vec<String>,
    names_grantor: bool,
}

/// One finding for each role the instance's role is a member of. Returns whether there is any.
async fn memberships(
    own: &mut PgConnection,
    check: &mut DatabaseCheck,
) -> Result<bool, DatabaseError> {
    let direct: Vec<Membership> = sqlx::query_as(
        "SELECT current_user::text AS role, g.rolname::text AS group_name, \
         b.rolname::text AS grantor, \
         ARRAY(WITH RECURSIVE up(id) AS ( \
                   SELECT m2.roleid FROM pg_auth_members m2 WHERE m2.member = g.oid \
                   UNION SELECT m3.roleid FROM pg_auth_members m3 JOIN up ON m3.member = up.id) \
               SELECT r.rolname::text FROM up JOIN pg_roles r ON r.oid = up.id ORDER BY 1) \
             AS beyond, \
         current_setting('server_version_num')::int >= 160000 AS names_grantor \
         FROM pg_auth_members m JOIN pg_roles g ON g.oid = m.roleid \
         LEFT JOIN pg_roles b ON b.oid = m.grantor \
         WHERE m.member = current_user::regrole ORDER BY 2, 3",
    )
    .fetch_all(own)
    .await?;
    let found = !direct.is_empty();
    for Membership {
        role,
        group_name: group,
        grantor,
        beyond,
        names_grantor,
    } in direct
    {
        let mut problem = format!("the role is a member of {}", quote_ident(&group));
        if !beyond.is_empty() {
            let beyond: Vec<String> = beyond.iter().map(|r| quote_ident(r)).collect();
            problem.push_str(&format!(" and, through it, of {}", beyond.join(", ")));
        }
        // From PostgreSQL 16 a membership is revoked in the name of who granted it.
        let by = grantor
            .filter(|_| names_grantor)
            .map(|g| format!(" GRANTED BY {}", quote_ident(&g)))
            .unwrap_or_default();
        check.find(
            problem,
            Some(format!(
                "REVOKE {} FROM {}{by};",
                quote_ident(&group),
                quote_ident(&role)
            )),
        );
    }
    Ok(found)
}

/// Something `pg_shdepend` says the role owns.
#[derive(sqlx::FromRow)]
struct Owned {
    role: String,
    kind: String,
    database: Option<String>,
    tablespace: Option<String>,
    own_database: String,
    owns_own: bool,
}

/// Databases, tablespaces and objects in other databases that the role owns. `pg_shdepend` is
/// shared by all databases, so it also covers those the role cannot enter.
async fn owned_elsewhere(
    own: &mut PgConnection,
    check: &mut DatabaseCheck,
) -> Result<(), DatabaseError> {
    let owned: Vec<Owned> = sqlx::query_as(
        "SELECT DISTINCT current_user::text AS role, \
             CASE WHEN s.dbid <> 0 THEN 'objects' \
                  WHEN s.classid = 'pg_database'::regclass THEN 'database' \
                  WHEN s.classid = 'pg_tablespace'::regclass THEN 'tablespace' \
                  ELSE 'other' END AS kind, \
             d.datname::text AS database, t.spcname::text AS tablespace, \
             current_database()::text AS own_database, \
             (SELECT datdba = current_user::regrole FROM pg_database \
              WHERE datname = current_database()) AS owns_own \
             FROM pg_shdepend s \
             LEFT JOIN pg_database d ON d.oid = CASE \
                 WHEN s.dbid <> 0 THEN s.dbid \
                 WHEN s.classid = 'pg_database'::regclass THEN s.objid END \
             LEFT JOIN pg_tablespace t \
                 ON s.classid = 'pg_tablespace'::regclass AND t.oid = s.objid \
             WHERE s.refclassid = 'pg_authid'::regclass AND s.refobjid = current_user::regrole \
             AND s.deptype = 'o' AND d.datname IS DISTINCT FROM current_database() \
             ORDER BY 2, 3, 4",
    )
    .fetch_all(own)
    .await?;
    for Owned {
        role,
        kind,
        database,
        tablespace,
        own_database,
        owns_own,
    } in owned
    {
        let role = quote_ident(&role);
        match (kind.as_str(), database, tablespace) {
            ("database", Some(database), _) => {
                let database = quote_ident(&database);
                check.find(
                    format!("the role owns database {database}"),
                    Some(format!("ALTER DATABASE {database} OWNER TO CURRENT_USER;")),
                );
            }
            ("tablespace", _, Some(tablespace)) => {
                let tablespace = quote_ident(&tablespace);
                check.find(
                    format!("the role owns tablespace {tablespace}"),
                    Some(format!(
                        "ALTER TABLESPACE {tablespace} OWNER TO CURRENT_USER;"
                    )),
                );
            }
            ("objects", Some(database), _) => {
                let database = quote_ident(&database);
                let mut command = format!(
                    "-- connected to database {database}\nREASSIGN OWNED BY {role} TO CURRENT_USER;"
                );
                // `REASSIGN OWNED` also takes the role's databases, its own among them.
                if owns_own {
                    command.push_str(&format!(
                        "\nALTER DATABASE {} OWNER TO {role};",
                        quote_ident(&own_database)
                    ));
                }
                check.find(
                    format!("the role owns objects in database {database}"),
                    Some(command),
                );
            }
            _ => check.find("the role owns something outside its database", None),
        }
    }
    Ok(())
}

/// Roles other than its owner and superusers that the instance's database lets in.
async fn own_database_grants(
    own: &mut PgConnection,
    mode: AirflowDatabaseMode,
    check: &mut DatabaseCheck,
) -> Result<(), DatabaseError> {
    let grants: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
        "SELECT current_user::text, d.datname::text, r.rolname::text, \
         d.datdba <> current_user::regrole AND NOT EXISTS ( \
             SELECT 1 FROM aclexplode(d.datacl) m \
             WHERE m.grantee = current_user::regrole AND m.privilege_type = 'CONNECT') \
         FROM pg_database d \
         CROSS JOIN LATERAL aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a \
         LEFT JOIN pg_roles r ON r.oid = a.grantee \
         WHERE d.datname = current_database() AND a.privilege_type = 'CONNECT' \
         AND a.grantee <> d.datdba AND a.grantee <> current_user::regrole \
         AND r.rolsuper IS NOT TRUE ORDER BY 3 NULLS FIRST",
    )
    .fetch_all(own)
    .await?;
    for (role, database, grantee, relies_on_public) in grants {
        let database = quote_ident(&database);
        let who = grantee
            .as_deref()
            .map_or_else(|| "PUBLIC".to_string(), quote_ident);
        let mut command = format!("REVOKE CONNECT ON DATABASE {database} FROM {who};");
        if grantee.is_none() && relies_on_public {
            command = format!(
                "GRANT CONNECT ON DATABASE {database} TO {};\n{command}",
                quote_ident(&role)
            );
        }
        let by = match mode {
            AirflowDatabaseMode::Managed => "Egret could not take the grant away",
            AirflowDatabaseMode::Supplied => "the database must accept its own role only",
        };
        check.find(
            format!("the instance's database accepts {who}: {by}"),
            Some(command),
        );
    }
    Ok(())
}

/// `managed` mode: Egret makes the role and database with the operator's administrator account.
#[derive(Clone)]
pub struct ManagedDatabases {
    admin: PgConnectOptions,
}

/// What the server holds under an instance's name.
struct Found {
    role: Option<Role>,
    database: Option<Database>,
}

struct Role {
    oid: sqlx::postgres::types::Oid,
    /// An attribute that only a superuser can change, or that stops the administrator from
    /// acting as the role.
    beyond_us: bool,
}

struct Database {
    /// A drop that was interrupted leaves a database nobody can connect to.
    invalid: bool,
}

/// The role must carry Egret's mark and the database must be owned by it; anything else under
/// the name is somebody else's.
async fn find(connection: &mut PgConnection, instance: Uuid) -> Result<Found, DatabaseError> {
    let name = instance_database_name(instance);
    let role: Option<(sqlx::postgres::types::Oid, Option<String>, bool)> = sqlx::query_as(
        "SELECT oid, shobj_description(oid, 'pg_authid'), \
         rolsuper OR rolreplication OR rolbypassrls FROM pg_roles WHERE rolname = $1",
    )
    .bind(&name)
    .fetch_optional(&mut *connection)
    .await?;
    let role = match role {
        Some((_, mark, _)) if mark.as_deref() != Some(mark_of(instance).as_str()) => {
            return Err(DatabaseError::NotOurs("role"))
        }
        role => role.map(|(oid, _, beyond_us)| Role { oid, beyond_us }),
    };
    let database: Option<(sqlx::postgres::types::Oid, bool)> =
        sqlx::query_as("SELECT datdba, datconnlimit = -2 FROM pg_database WHERE datname = $1")
            .bind(&name)
            .fetch_optional(connection)
            .await?;
    let database = match database {
        Some((owner, _)) if role.as_ref().map(|r| r.oid) != Some(owner) => {
            return Err(DatabaseError::NotOurs("database"))
        }
        database => database.map(|(_, invalid)| Database { invalid }),
    };
    Ok(Found { role, database })
}

fn mark_of(instance: Uuid) -> String {
    format!("Egret Airflow instance {instance}")
}

/// Gives the administrator the role's rights, which owning and dropping its database need.
async fn take_rights(connection: &mut PgConnection, role: &str) -> Result<(), DatabaseError> {
    // Below 16 there are no options to a membership.
    let options = if version(connection).await? >= MANAGED_VERSION {
        " WITH INHERIT TRUE, SET TRUE"
    } else {
        ""
    };
    run(
        connection,
        format!("GRANT {} TO CURRENT_USER{options}", quote_ident(role)),
    )
    .await
}

async fn give_rights_back(connection: &mut PgConnection, role: &str) -> Result<(), DatabaseError> {
    run(
        connection,
        format!("REVOKE {} FROM CURRENT_USER", quote_ident(role)),
    )
    .await
}

async fn version(connection: &mut PgConnection) -> Result<i32, DatabaseError> {
    Ok(
        sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(connection)
            .await?,
    )
}

/// Whom the instance's database lets in besides its role: `None` is `PUBLIC`.
async fn grantees(
    connection: &mut PgConnection,
    database: &str,
) -> Result<Vec<Option<String>>, DatabaseError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT r.rolname::text FROM pg_database d \
         CROSS JOIN LATERAL aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a \
         LEFT JOIN pg_roles r ON r.oid = a.grantee \
         WHERE d.datname = $1 AND a.grantee <> d.datdba",
    )
    .bind(database)
    .fetch_all(connection)
    .await?)
}

/// Takes every right on the instance's database away from everybody but its owner.
async fn close_database(connection: &mut PgConnection, name: &str) -> Result<(), DatabaseError> {
    for grantee in grantees(connection, name).await? {
        let who = grantee
            .as_deref()
            .map_or_else(|| "PUBLIC".to_string(), quote_ident);
        run(
            connection,
            format!(
                "REVOKE ALL ON DATABASE {} FROM {who} CASCADE",
                quote_ident(name)
            ),
        )
        .await?;
    }
    Ok(())
}

async fn end_sessions(connection: &mut PgConnection, role: &str) -> Result<(), DatabaseError> {
    sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = $1")
        .bind(role)
        .execute(connection)
        .await?;
    Ok(())
}

/// How to let go of what still names a role, database by database. Objects are handed to whoever
/// runs the command before the role's rights are dropped, so nothing is lost.
async fn holds(connection: &mut PgConnection, name: &str) -> Result<Vec<String>, DatabaseError> {
    let holds: Vec<(Option<String>, Option<String>, bool)> = sqlx::query_as(
        "SELECT DISTINCT \
         CASE WHEN s.dbid <> 0 THEN (SELECT datname::text FROM pg_database WHERE oid = s.dbid) \
         END, \
         CASE WHEN s.dbid = 0 AND s.classid = 'pg_database'::regclass \
             THEN (SELECT datname::text FROM pg_database WHERE oid = s.objid) END, \
         s.deptype = 'o' \
         FROM pg_shdepend s JOIN pg_roles r ON r.oid = s.refobjid \
         WHERE s.refclassid = 'pg_authid'::regclass AND r.rolname = $1 ORDER BY 1, 2, 3",
    )
    .bind(name)
    .fetch_all(connection)
    .await?;
    let role = quote_ident(name);
    let mut commands: Vec<String> = holds
        .into_iter()
        .map(|hold| match hold {
            (Some(database), _, _) => format!(
                "-- connected to database {}\nREASSIGN OWNED BY {role} TO CURRENT_USER;\n\
                 DROP OWNED BY {role};",
                quote_ident(&database)
            ),
            (None, Some(database), true) => format!(
                "ALTER DATABASE {} OWNER TO CURRENT_USER;",
                quote_ident(&database)
            ),
            (None, Some(database), false) => format!(
                "REVOKE ALL ON DATABASE {} FROM {role};",
                quote_ident(&database)
            ),
            // A tablespace or another shared object: `REASSIGN OWNED` moves what the role owns,
            // `DROP OWNED` takes what it was only granted.
            (None, None, _) => {
                format!("REASSIGN OWNED BY {role} TO CURRENT_USER;\nDROP OWNED BY {role};")
            }
        })
        .collect();
    commands.dedup();
    Ok(commands)
}

impl ManagedDatabases {
    pub fn new(admin_url: &str) -> Result<Self, DatabaseError> {
        // The parse error could quote the URL, and with it the password.
        let admin: PgConnectOptions = admin_url.parse().map_err(|_| DatabaseError::AdminUrl)?;
        // `CREATE ROLE` and `ALTER ROLE` carry the verifier, and sqlx logs statement text.
        Ok(Self {
            admin: admin.disable_statement_logging(),
        })
    }

    pub fn login(&self, instance: Uuid) -> RoleLogin {
        RoleLogin {
            server: self.admin.clone(),
            role: instance_database_name(instance),
            database: instance_database_name(instance),
        }
    }

    /// An administrator's session that holds the lock of this instance until it ends.
    async fn locked(&self, instance: Uuid) -> Result<PgConnection, DatabaseError> {
        let mut connection = connect(&self.admin).await?;
        let (high, _) = instance.as_u64_pair();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(high as i64)
            .execute(&mut connection)
            .await?;
        Ok(connection)
    }

    /// Makes the role and database, or finishes making them. Every step may be repeated.
    pub async fn ensure(&self, instance: Uuid, password: &str) -> Result<(), DatabaseError> {
        if password.len() < 16 || !password.bytes().all(|b| (b' '..=b'~').contains(&b)) {
            return Err(DatabaseError::Password);
        }
        within(OPERATION_TIMEOUT, self.make(instance, password)).await
    }

    async fn make(&self, instance: Uuid, password: &str) -> Result<(), DatabaseError> {
        let mut connection = self.locked(instance).await?;
        if version(&mut connection).await? < MANAGED_VERSION {
            return Err(DatabaseError::TooOld);
        }
        let may: bool = sqlx::query_scalar(
            "SELECT rolsuper OR (rolcreaterole AND rolcreatedb) FROM pg_roles \
             WHERE rolname = current_user",
        )
        .fetch_one(&mut connection)
        .await?;
        if !may {
            return Err(DatabaseError::AdminRights);
        }

        let name = instance_database_name(instance);
        let role = quote_ident(&name);
        let found = find(&mut connection, instance).await?;
        // The server stores the verifier as it is, so no statement holds the password.
        let mut salt = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let secret = quote_literal(&scram_verifier(password, &salt, ITERATIONS));
        match &found.role {
            None => {
                let mut tx = connection.begin().await?;
                run(
                    &mut tx,
                    format!(
                        "CREATE ROLE {role} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE \
                         NOREPLICATION NOBYPASSRLS NOINHERIT \
                         CONNECTION LIMIT {CONNECTION_LIMIT} PASSWORD {secret}"
                    ),
                )
                .await?;
                run(
                    &mut tx,
                    format!(
                        "COMMENT ON ROLE {role} IS {}",
                        quote_literal(&mark_of(instance))
                    ),
                )
                .await?;
                tx.commit().await?;
            }
            // The check reports what the role may not have, with the command.
            Some(found_role) if found_role.beyond_us => {
                if found.database.is_some() {
                    return Ok(());
                }
            }
            Some(_) => {
                run(
                    &mut connection,
                    format!(
                        "ALTER ROLE {role} LOGIN CONNECTION LIMIT {CONNECTION_LIMIT} \
                         PASSWORD {secret}"
                    ),
                )
                .await?;
            }
        }

        take_rights(&mut connection, &name).await?;
        if found.database.as_ref().is_some_and(|d| d.invalid) {
            run(&mut connection, format!("DROP DATABASE {role}")).await?;
        }
        if found.database.as_ref().is_none_or(|d| d.invalid) {
            // `template0` takes no connections, so nothing can hold it while it is copied.
            run(
                &mut connection,
                format!("CREATE DATABASE {role} OWNER {role} TEMPLATE template0 ENCODING 'UTF8'"),
            )
            .await?;
        }
        close_database(&mut connection, &name).await?;
        give_rights_back(&mut connection, &name).await
    }

    /// Closes the instance's own database to others, and answers with the administrator's
    /// database and user as the server names them.
    async fn close_own(&self, instance: Uuid) -> Result<(String, String), DatabaseError> {
        let mut connection = self.locked(instance).await?;
        let admin = sqlx::query_as("SELECT current_database()::text, current_user::text")
            .fetch_one(&mut connection)
            .await?;
        let name = instance_database_name(instance);
        let found = find(&mut connection, instance).await?;
        if found.database.is_some() && !grantees(&mut connection, &name).await?.is_empty() {
            take_rights(&mut connection, &name).await?;
            close_database(&mut connection, &name).await?;
            give_rights_back(&mut connection, &name).await?;
        }
        Ok(admin)
    }

    /// Check I3, after taking away the grants on the instance's own database.
    pub async fn check(&self, instance: Uuid, password: &str) -> DatabaseCheck {
        // If this fails, the check finds what is still open, or cannot reach the server either.
        let closed = within(OPERATION_TIMEOUT, self.close_own(instance)).await;
        if let Err(e) = &closed {
            tracing::warn!(%instance, error = %e, "closing the instance's database");
        }
        let mut check = check_database(
            &self.login(instance),
            password,
            AirflowDatabaseMode::Managed,
            &[],
        )
        .await;
        // The command that closes the administrator's database to PUBLIC must not close it to
        // the administrator. The server's names are the right ones: a pooler may give others in
        // the URL, which serves only when no server answered.
        let (database, user) = closed.unwrap_or_else(|_| {
            let user = self.admin.get_username();
            let database = self.admin.get_database().unwrap_or(user);
            (database.to_string(), user.to_string())
        });
        let database = quote_ident(&database);
        let revoke = format!("REVOKE CONNECT ON DATABASE {database} FROM PUBLIC;");
        for finding in &mut check.findings {
            if let Some(command) = &mut finding.command {
                if command.starts_with(&revoke) {
                    *command = format!(
                        "GRANT CONNECT ON DATABASE {database} TO {};\n{command}",
                        quote_ident(&user)
                    );
                }
            }
        }
        check
    }

    /// Keeps the data and takes `LOGIN` away.
    pub async fn keep(&self, instance: Uuid) -> Result<(), DatabaseError> {
        within(OPERATION_TIMEOUT, async {
            let mut connection = self.locked(instance).await?;
            if find(&mut connection, instance).await?.role.is_none() {
                return Ok(());
            }
            let name = instance_database_name(instance);
            run(
                &mut connection,
                format!("ALTER ROLE {} NOLOGIN", quote_ident(&name)),
            )
            .await?;
            take_rights(&mut connection, &name).await?;
            end_sessions(&mut connection, &name).await?;
            give_rights_back(&mut connection, &name).await
        })
        .await
    }

    /// Ends the role's connections and drops the database and the role.
    pub async fn delete(&self, instance: Uuid) -> Result<(), DatabaseError> {
        within(OPERATION_TIMEOUT, async {
            let mut connection = self.locked(instance).await?;
            if find(&mut connection, instance).await?.role.is_none() {
                return Ok(());
            }
            let name = instance_database_name(instance);
            let role = quote_ident(&name);
            run(&mut connection, format!("ALTER ROLE {role} NOLOGIN")).await?;
            // The membership goes with the role.
            take_rights(&mut connection, &name).await?;
            end_sessions(&mut connection, &name).await?;
            run(
                &mut connection,
                format!("DROP DATABASE IF EXISTS {role} WITH (FORCE)"),
            )
            .await?;
            match run(&mut connection, format!("DROP ROLE {role}")).await {
                // `dependent_objects_still_exist`
                Err(DatabaseError::Server { code, .. }) if code == "2BP01" => Err(
                    DatabaseError::RoleHeld(holds(&mut connection, &name).await?),
                ),
                result => result,
            }
        })
        .await
    }
}
