//! The database of an instance (design §4, §6 I3) against real servers.
//!
//! Every run: one PostgreSQL 16 container, `supplied` mode and then `managed` mode on it. With
//! `EGRET_TEST_AIRFLOW_PG_ALL=1` also `supplied` on 14 and `managed` on 18, a container each.
//!
//! The server behind `DATABASE_URL` is shared by every test and cannot be used here: the check
//! logs into every database of the server, and passing it means taking `CONNECT` on `postgres`
//! and `template1` from `PUBLIC` and making server-wide roles. Without Docker the tests fail,
//! unless `EGRET_ALLOW_DB_SKIP=1` is set.

mod postgres;

use egret_airflow::{
    check_database, instance_database_name, scram_verifier, supplied_keep_command,
    AirflowCheckState, AirflowDatabaseMode, DatabaseCheck, DatabaseError, ManagedDatabases,
    RoleLogin, CONNECTION_LIMIT,
};
use postgres::{Cut, Pooler, Proxy, Server, ADMIN, PASSWORD};
use sqlx::Connection;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[test]
fn names_hold_the_instance_id() {
    let id = Uuid::parse_str("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap();
    let name = instance_database_name(id);
    assert_eq!(name, "egret_airflow_0f8fad5bd9cb469fa16570867728950e");
    assert!(name.len() <= 63, "PostgreSQL cuts longer names");
}

/// The example exchange of RFC 7677, in the form PostgreSQL stores.
#[test]
fn the_verifier_matches_rfc_7677() {
    let salt = [
        0x5b, 0x6d, 0x99, 0x68, 0x9d, 0x12, 0x35, 0x8e, 0xec, 0xa0, 0x4b, 0x14, 0x12, 0x36, 0xfa,
        0x81,
    ];
    assert_eq!(
        scram_verifier("pencil", &salt, 4096),
        "SCRAM-SHA-256$4096:W22ZaJ0SNY7soEsUEjb6gQ==$WG5d8oPm3OtcPnkdi4Uo7BkeZkBFzpcXkuLmtbsT4qY=\
         :wfPLwcE6nTWhTAmQ7tl2KeoiWGPlZqQxSrmfPwDl2dU="
    );
}

#[test]
fn supplied_mode_shows_the_command_that_takes_login_away() {
    assert_eq!(
        supplied_keep_command("air\"flow"),
        "ALTER ROLE \"air\"\"flow\" NOLOGIN;"
    );
}

fn commands(check: &DatabaseCheck) -> Vec<String> {
    check
        .findings
        .iter()
        .filter_map(|f| f.command.clone())
        .collect()
}

#[track_caller]
fn assert_passed(check: &DatabaseCheck) {
    assert_eq!(check.state, AirflowCheckState::Passed, "{check:?}");
    assert!(check.findings.is_empty(), "{check:?}");
    assert!(check.not_checked.is_empty(), "{check:?}");
}

/// What the code under test logs.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

/// A `role` setting of the login, for all databases or for its own, does not change whose rights
/// the check reads. `login` is in no other role when this starts.
async fn memberships_under_a_role_setting<F, C>(
    server: &Server,
    login: &str,
    database: &str,
    check: F,
) where
    F: Fn() -> C,
    C: std::future::Future<Output = DatabaseCheck>,
{
    server
        .run(&format!(
            "CREATE ROLE group_a; CREATE ROLE group_b; GRANT group_a, group_b TO {login}"
        ))
        .await;
    for scope in [String::new(), format!(" IN DATABASE {database}")] {
        server
            .run(&format!("ALTER ROLE {login}{scope} SET role = 'group_a'"))
            .await;
        let found = check().await;
        assert_eq!(found.state, AirflowCheckState::Failed, "{scope}: {found:?}");
        assert_eq!(found.findings.len(), 2, "{scope}: {found:?}");
        for group in ["group_a", "group_b"] {
            let revoke = format!("REVOKE \"{group}\" FROM \"{login}\"");
            assert!(
                commands(&found).iter().any(|c| c.starts_with(&revoke)),
                "{scope}: {found:?}"
            );
        }
        server
            .run(&format!("ALTER ROLE {login}{scope} RESET role"))
            .await;
    }
    server.run("DROP ROLE group_a, group_b").await;
    assert_passed(&check().await);
}

/// Exactly one finding, whose command holds `part`; running it must make the check pass.
async fn one_finding_fixed_by(
    server: &Server,
    managed: &ManagedDatabases,
    id: Uuid,
    part: &str,
) -> String {
    let check = managed.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::Failed, "{check:?}");
    assert_eq!(check.findings.len(), 1, "{check:?}");
    let command = check.findings[0].command.clone().expect("a command");
    assert!(command.contains(part), "{command} lacks {part}");
    server.run(&command).await;
    assert_passed(&managed.check(id, PASSWORD).await);
    check.findings[0].problem.clone()
}

/// A new server accepts every role on `postgres` and `template1`. The check says so, changes
/// neither, and its commands close them.
async fn a_new_instance(server: &Server, managed: &ManagedDatabases) -> Uuid {
    let id = Uuid::new_v4();
    let name = instance_database_name(id);
    // Making the role, and repeating it, writes no verifier to Egret's own log, at any level.
    let log = Captured::default();
    {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(log.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        managed.ensure(id, PASSWORD).await.expect("ensure");
        managed.ensure(id, PASSWORD).await.expect("ensure again");
        tracing::trace!("the capture works");
    }
    let log = String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    assert!(log.contains("the capture works"), "{log}");
    assert!(!log.contains("SCRAM-SHA-256"), "{log}");
    // Before any check has had the chance to close it.
    assert!(!server.public_can_connect(&name).await);

    let open = managed.check(id, PASSWORD).await;
    assert_eq!(open.state, AirflowCheckState::Failed, "{open:?}");
    assert_eq!(open.findings.len(), 2, "{open:?}");
    assert!(server.public_can_connect("postgres").await, "not changed");
    assert!(server.public_can_connect("template1").await, "not changed");
    // The command for the administrator's database keeps the administrator in, also when the
    // step before the check did not get through.
    let proxy = Proxy::start(server, "pg_advisory_lock", Cut::Before).await;
    let cut_off = proxy.managed().check(id, PASSWORD).await;
    assert!(proxy.cut_happened());
    let keeps = format!("GRANT CONNECT ON DATABASE \"postgres\" TO \"{ADMIN}\";\n");
    assert!(
        commands(&cut_off).iter().any(|c| c.starts_with(&keeps)),
        "{cut_off:?}"
    );
    // The names are the server's, not those of the URL: a pooler may give others.
    let pooler = Pooler::start(server).await;
    let pooled = ManagedDatabases::new(&pooler.url).expect("url");
    let pooled = pooled.check(id, PASSWORD).await;
    assert!(
        commands(&pooled).iter().any(|c| c.starts_with(&keeps)),
        "{pooled:?}"
    );
    for command in commands(&open) {
        server.run(&command).await;
    }
    assert_passed(&managed.check(id, PASSWORD).await);
    // The command for the administrator's own database kept the administrator in.
    managed.ensure(id, PASSWORD).await.expect("ensure again");

    let attributes: (bool, bool, bool, bool, bool, i32, bool) = sqlx::query_as(
        "SELECT rolsuper, rolcreatedb, rolcreaterole, rolreplication, rolbypassrls, rolconnlimit, \
         rolcanlogin FROM pg_roles WHERE rolname = $1",
    )
    .bind(&name)
    .fetch_one(&mut server.superuser("postgres").await)
    .await
    .expect("role");
    assert_eq!(
        attributes,
        (false, false, false, false, false, CONNECTION_LIMIT, true)
    );
    assert_eq!(server.owner_of(&name).await.as_deref(), Some(name.as_str()));
    let stored: String = server
        .scalar(
            "SELECT rolpassword FROM pg_authid WHERE rolname = $1",
            &name,
        )
        .await;
    assert!(stored.starts_with("SCRAM-SHA-256$"), "{stored}");
    // The administrator is not left holding the role's rights.
    let held: i64 = server
        .scalar(
            "SELECT count(*) FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid \
             JOIN pg_roles a ON a.oid = m.member \
             WHERE r.rolname = $1 AND a.rolname = 'egret_admin' AND (m.inherit_option OR m.set_option)",
            &name,
        )
        .await;
    assert_eq!(held, 0);
    assert!(
        !server.log().await.contains(PASSWORD),
        "the password reached the server's log"
    );
    id
}

async fn each_forbidden_attribute(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    for attribute in [
        "SUPERUSER",
        "CREATEDB",
        "CREATEROLE",
        "REPLICATION",
        "BYPASSRLS",
    ] {
        server.run(&format!("ALTER ROLE {name} {attribute}")).await;
        // Repeating the steps with a role that can do too much leaves it to the check.
        managed.ensure(id, PASSWORD).await.expect("ensure");
        one_finding_fixed_by(server, managed, id, &format!("NO{attribute}")).await;
    }
    server
        .run(&format!("ALTER ROLE {name} CONNECTION LIMIT -1"))
        .await;
    one_finding_fixed_by(server, managed, id, "CONNECTION LIMIT 50").await;
}

async fn memberships(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    server
        .run(&format!(
            "CREATE ROLE \"mid \"\"role\"\"\"; CREATE ROLE far_role; \
             GRANT far_role TO \"mid \"\"role\"\"\"; GRANT \"mid \"\"role\"\"\" TO {name}"
        ))
        .await;
    let problem = one_finding_fixed_by(server, managed, id, "REVOKE \"mid \"\"role\"\"\"").await;
    assert!(problem.contains("far_role"), "{problem}");

    server
        .run(&format!("GRANT pg_read_all_data TO {name}"))
        .await;
    one_finding_fixed_by(server, managed, id, "pg_read_all_data").await;
    server.run("DROP ROLE \"mid \"\"role\"\"\", far_role").await;

    memberships_under_a_role_setting(server, &name, &name, || managed.check(id, PASSWORD)).await;
}

async fn owned_elsewhere(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    // A database the role owns, which nobody else may enter.
    server.run("CREATE DATABASE theirs").await;
    server
        .run("REVOKE CONNECT ON DATABASE theirs FROM PUBLIC")
        .await;
    server
        .run(&format!("ALTER DATABASE theirs OWNER TO {name}"))
        .await;
    let check = managed.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::Failed);
    assert!(
        commands(&check)
            .iter()
            .any(|c| c.contains("ALTER DATABASE \"theirs\" OWNER TO")),
        "{check:?}"
    );
    server
        .run("ALTER DATABASE theirs OWNER TO CURRENT_USER")
        .await;
    assert_passed(&managed.check(id, PASSWORD).await);

    // A table in a database the role cannot even enter.
    server
        .run_in(
            "theirs",
            &format!("CREATE TABLE t (); ALTER TABLE t OWNER TO {name}"),
        )
        .await;
    let check = managed.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::Failed);
    assert_eq!(check.findings.len(), 1, "{check:?}");
    assert!(check.findings[0].problem.contains("theirs"), "{check:?}");
    // The command names the database to run it in, and gives the instance its own database back.
    let command = check.findings[0].command.clone().expect("command");
    assert!(command.contains("REASSIGN OWNED BY"), "{command}");
    server.run_in("theirs", &command).await;
    assert_passed(&managed.check(id, PASSWORD).await);
    assert_eq!(server.owner_of(&name).await.as_deref(), Some(name.as_str()));
    server.run("DROP DATABASE theirs").await;
}

/// `CONNECT` on somebody else's database, given to `PUBLIC` or to the role, with a name that has
/// quotes in it.
async fn open_databases_of_others(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    let odd = "odd \"name\"; DROP DATABASE postgres; --'\n\\q";
    let quoted = format!("\"{}\"", odd.replace('"', "\"\""));
    server.run(&format!("CREATE DATABASE {quoted}")).await;
    let check = managed.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::Failed);
    assert_eq!(check.findings.len(), 1, "{check:?}");
    assert!(server.public_can_connect(odd).await, "shown, never run");
    let command = check.findings[0].command.clone().expect("command");
    assert!(!command.contains('\n'), "one line: {command:?}");
    server.run(&command).await;
    assert_passed(&managed.check(id, PASSWORD).await);

    server
        .run(&format!("GRANT CONNECT ON DATABASE {quoted} TO {name}"))
        .await;
    one_finding_fixed_by(server, managed, id, &format!("FROM \"{name}\"")).await;
    server.run(&format!("DROP DATABASE {quoted}")).await;
}

async fn the_own_database_and_neighbours(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    server.run("CREATE ROLE stranger").await;
    let grant = format!(
        "GRANT CONNECT ON DATABASE {name} TO PUBLIC; GRANT CONNECT ON DATABASE {name} TO stranger"
    );

    // `supplied` mode changes nothing and shows the commands.
    server.run(&grant).await;
    let login = managed.login(id);
    let check = check_database(&login, PASSWORD, AirflowDatabaseMode::Supplied, &[]).await;
    assert_eq!(check.state, AirflowCheckState::Failed, "{check:?}");
    assert_eq!(check.findings.len(), 2, "{check:?}");
    assert!(server.public_can_connect(&name).await);
    // `managed` mode takes the grants on the instance's own database away.
    assert_passed(&managed.check(id, PASSWORD).await);
    assert!(!server.public_can_connect(&name).await);

    // Another instance's open database is that instance's failure.
    let other = Uuid::new_v4();
    let theirs = instance_database_name(other);
    managed.ensure(other, PASSWORD).await.expect("neighbour");
    server
        .run(&format!("GRANT CONNECT ON DATABASE {theirs} TO PUBLIC"))
        .await;
    let check = managed.check(id, PASSWORD).await;
    assert_passed(&check);
    assert_eq!(check.open_neighbours, vec![theirs.clone()]);
    assert!(
        server.public_can_connect(&theirs).await,
        "not ours to change"
    );
    let neighbours_own = check_database(
        &managed.login(other),
        PASSWORD,
        AirflowDatabaseMode::Supplied,
        &[],
    )
    .await;
    assert_eq!(neighbours_own.state, AirflowCheckState::Failed);
    assert_passed(&managed.check(other, PASSWORD).await);

    // A database that only looks like an instance's is somebody else's.
    let fake = instance_database_name(Uuid::new_v4());
    server.run(&format!("CREATE DATABASE {fake}")).await;
    let check = managed.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::Failed, "{check:?}");
    server.run(&format!("DROP DATABASE {fake}")).await;
    server.run("DROP ROLE stranger").await;
    managed.delete(other).await.expect("delete neighbour");
}

async fn made_by_someone_else(server: &Server, managed: &ManagedDatabases) {
    // A database with our name, before we ever ran.
    let id = Uuid::new_v4();
    let name = instance_database_name(id);
    server.run(&format!("CREATE DATABASE {name}")).await;
    let err = managed.ensure(id, PASSWORD).await.expect_err("not ours");
    assert!(matches!(err, DatabaseError::NotOurs("database")), "{err}");
    let err = managed.delete(id).await.expect_err("not ours");
    assert!(matches!(err, DatabaseError::NotOurs("database")), "{err}");
    assert!(server.owner_of(&name).await.is_some(), "left as it was");
    assert!(server.public_can_connect(&name).await, "left as it was");
    server.run(&format!("DROP DATABASE {name}")).await;

    // A role with our name.
    let id = Uuid::new_v4();
    let name = instance_database_name(id);
    server
        .run(&format!("CREATE ROLE {name} LOGIN PASSWORD 'theirs'"))
        .await;
    for result in [
        managed.ensure(id, PASSWORD).await,
        managed.keep(id).await,
        managed.delete(id).await,
    ] {
        let err = result.expect_err("not ours");
        assert!(matches!(err, DatabaseError::NotOurs("role")), "{err}");
    }
    assert!(server.can_login(&name).await, "left as it was");
    assert!(server.owner_of(&name).await.is_none());
    server.run(&format!("DROP ROLE {name}")).await;
}

async fn an_administrator_without_rights(server: &Server) {
    server
        .run("CREATE ROLE weak LOGIN CREATEDB PASSWORD 'weak'")
        .await;
    server
        .run("GRANT CONNECT ON DATABASE postgres TO weak")
        .await;
    let weak = ManagedDatabases::new(&server.url("weak", "weak", "postgres")).expect("url");
    let id = Uuid::new_v4();
    let err = weak.ensure(id, PASSWORD).await.expect_err("no CREATEROLE");
    assert!(matches!(err, DatabaseError::AdminRights), "{err}");
    assert!(server.owner_of(&instance_database_name(id)).await.is_none());
    let roles: i64 = server
        .scalar(
            "SELECT count(*) FROM pg_roles WHERE rolname = $1",
            &instance_database_name(id),
        )
        .await;
    assert_eq!(roles, 0);
    server
        .run("REVOKE CONNECT ON DATABASE postgres FROM weak")
        .await;
    server.run("DROP ROLE weak").await;
}

async fn not_checked(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    // Nothing listens there.
    let gone = ManagedDatabases::new("postgres://egret_admin:admin@127.0.0.1:1/postgres").unwrap();
    let check = gone.check(id, PASSWORD).await;
    assert_eq!(check.state, AirflowCheckState::NotChecked, "{check:?}");
    assert!(check.findings.is_empty() && !check.not_checked.is_empty());
    assert!(matches!(
        gone.ensure(id, PASSWORD).await,
        Err(DatabaseError::Unreachable)
    ));

    // The server goes away in the middle of the check; `template1` is in the login to it.
    for needle in [
        "pg_auth_members",
        "pg_shdepend",
        "has_database_privilege",
        "template1",
    ] {
        let proxy = Proxy::start(server, needle, Cut::Before).await;
        let check = proxy.managed().check(id, PASSWORD).await;
        assert!(proxy.cut_happened(), "{needle} was never sent");
        assert_eq!(
            check.state,
            AirflowCheckState::NotChecked,
            "{needle}: {check:?}"
        );
    }

    // A wrong password is an answer, not silence.
    let check = managed.check(id, "another-password-entirely").await;
    assert_eq!(check.state, AirflowCheckState::Failed, "{check:?}");
    assert!(
        commands(&check).iter().any(|c| c.starts_with("\\password")),
        "{check:?}"
    );
}

async fn keep_and_delete(server: &Server, managed: &ManagedDatabases, id: Uuid) {
    let name = instance_database_name(id);
    let neighbour = Uuid::new_v4();
    managed
        .ensure(neighbour, PASSWORD)
        .await
        .expect("neighbour");

    let mut session = server.role(&name, &name).await.expect("session");
    managed.keep(id).await.expect("keep");
    managed.keep(id).await.expect("keep again");
    assert!(!server.can_login(&name).await);
    assert!(session.ping().await.is_err(), "the session was ended");
    assert!(server.owner_of(&name).await.is_some(), "the data stays");
    let check = managed.check(id, PASSWORD).await;
    assert!(
        commands(&check).iter().any(|c| c.contains("LOGIN")),
        "{check:?}"
    );
    managed.ensure(id, PASSWORD).await.expect("start again");
    assert_passed(&managed.check(id, PASSWORD).await);

    let mut session = server.role(&name, &name).await.expect("session");
    managed.delete(id).await.expect("delete");
    managed.delete(id).await.expect("delete again");
    managed.keep(id).await.expect("nothing to keep");
    assert!(session.ping().await.is_err(), "the session was ended");
    assert!(server.owner_of(&name).await.is_none());
    let roles: i64 = server
        .scalar("SELECT count(*) FROM pg_roles WHERE rolname = $1", &name)
        .await;
    assert_eq!(roles, 0);
    assert_passed(&managed.check(neighbour, PASSWORD).await);
    managed.delete(neighbour).await.expect("delete");
}

/// Things elsewhere that keep the role from being dropped: delete shows how to let go of them,
/// and touches none.
async fn a_role_that_cannot_be_dropped(server: &Server, managed: &ManagedDatabases) {
    let id = Uuid::new_v4();
    let name = instance_database_name(id);
    managed.ensure(id, PASSWORD).await.expect("ensure");
    server.run("CREATE DATABASE theirs").await;
    server
        .run_in(
            "theirs",
            &format!("CREATE TABLE t (); ALTER TABLE t OWNER TO {name}"),
        )
        .await;
    server
        .run(&format!("GRANT CONNECT ON DATABASE theirs TO {name}"))
        .await;

    let err = managed.delete(id).await.expect_err("held");
    let DatabaseError::RoleHeld(commands) = err else {
        panic!("{err}");
    };
    assert!(
        server.owner_of(&name).await.is_none(),
        "its own database went"
    );
    assert_eq!(commands.len(), 2, "{commands:?}");
    for command in &commands {
        let database = if command.starts_with("--") {
            "theirs"
        } else {
            "postgres"
        };
        server.run_in(database, command).await;
    }
    managed.delete(id).await.expect("delete");
    // The other database's table is still there.
    server.run_in("theirs", "SELECT * FROM t").await;
    server.run("DROP DATABASE theirs").await;

    // A right on a shared object that is no database, with nothing else left: no change of owner
    // takes it away, and no other command is there to do it.
    let id = Uuid::new_v4();
    let name = instance_database_name(id);
    managed.ensure(id, PASSWORD).await.expect("ensure");
    server
        .run(&format!("GRANT CREATE ON TABLESPACE pg_default TO {name}"))
        .await;
    let err = managed.delete(id).await.expect_err("held");
    let DatabaseError::RoleHeld(commands) = err else {
        panic!("{err}");
    };
    for command in &commands {
        server.run(command).await;
    }
    managed.delete(id).await.expect("delete");
}

/// The connection ends at each statement, before the server has it or before its answer arrives,
/// and the step is run again.
async fn a_dropped_connection_at_each_step(server: &Server, managed: &ManagedDatabases) {
    for needle in [
        "search_path",
        "pg_advisory_lock",
        "CREATE ROLE",
        "COMMENT ON ROLE",
        "COMMIT",
        "GRANT \"",
        "CREATE DATABASE",
        "REVOKE ALL ON DATABASE",
        "REVOKE \"",
    ] {
        for cut in [Cut::Before, Cut::After] {
            let id = Uuid::new_v4();
            let proxy = Proxy::start(server, needle, cut).await;
            let first = proxy.managed().ensure(id, PASSWORD).await;
            assert!(proxy.cut_happened(), "{needle} was never sent");
            assert!(
                matches!(first, Err(DatabaseError::Unreachable)),
                "{needle} {cut:?}: {first:?}"
            );
            managed
                .ensure(id, PASSWORD)
                .await
                .unwrap_or_else(|e| panic!("{needle} {cut:?}: {e}"));
            let check = managed.check(id, PASSWORD).await;
            assert_passed(&check);
            managed.delete(id).await.expect("delete");
        }
    }
    for (needle, delete) in [
        ("NOLOGIN", false),
        ("pg_terminate_backend", false),
        ("NOLOGIN", true),
        ("pg_terminate_backend", true),
        ("DROP DATABASE", true),
        ("DROP ROLE", true),
    ] {
        for cut in [Cut::Before, Cut::After] {
            let id = Uuid::new_v4();
            managed.ensure(id, PASSWORD).await.expect("ensure");
            let proxy = Proxy::start(server, needle, cut).await;
            let cut_off = proxy.managed();
            let first = if delete {
                cut_off.delete(id).await
            } else {
                cut_off.keep(id).await
            };
            assert!(proxy.cut_happened(), "{needle} was never sent");
            assert!(
                matches!(first, Err(DatabaseError::Unreachable)),
                "{needle} {cut:?}: {first:?}"
            );
            let again = if delete {
                managed.delete(id).await
            } else {
                managed.keep(id).await
            };
            again.unwrap_or_else(|e| panic!("{needle} {cut:?}: {e}"));
            if !delete {
                managed.delete(id).await.expect("delete");
            }
            assert!(server.owner_of(&instance_database_name(id)).await.is_none());
        }
    }
}

async fn managed_mode(server: &Server) {
    server.admin().await;
    let managed = ManagedDatabases::new(&server.url(ADMIN, "admin", "postgres")).expect("url");
    assert!(matches!(
        managed.ensure(Uuid::new_v4(), "short").await,
        Err(DatabaseError::Password)
    ));

    let id = a_new_instance(server, &managed).await;
    each_forbidden_attribute(server, &managed, id).await;
    memberships(server, &managed, id).await;
    owned_elsewhere(server, &managed, id).await;
    open_databases_of_others(server, &managed, id).await;
    the_own_database_and_neighbours(server, &managed, id).await;
    made_by_someone_else(server, &managed).await;
    an_administrator_without_rights(server).await;
    not_checked(server, &managed, id).await;
    keep_and_delete(server, &managed, id).await;
    a_role_that_cannot_be_dropped(server, &managed).await;
    a_dropped_connection_at_each_step(server, &managed).await;
}

/// The versions beside 16 run only when asked, so that an ordinary run pulls no further image.
async fn server_if_all_versions(version: &str) -> Option<Server> {
    if std::env::var("EGRET_TEST_AIRFLOW_PG_ALL").as_deref() != Ok("1") {
        eprintln!("SKIPPED: PostgreSQL {version} runs only with EGRET_TEST_AIRFLOW_PG_ALL=1");
        return None;
    }
    Server::start(version).await
}

#[tokio::test]
async fn both_modes_on_postgresql_16() {
    let Some(server) = Server::start("16").await else {
        return;
    };
    supplied_mode(&server).await;
    // `managed` starts from a new server.
    server.run("DROP DATABASE airflow_db").await;
    server.run("DROP DATABASE other_db").await;
    server.run("DROP ROLE airflow").await;
    server.run("DROP ROLE other").await;
    server
        .run("GRANT CONNECT ON DATABASE postgres, template1 TO PUBLIC")
        .await;
    managed_mode(&server).await;
}

#[tokio::test]
async fn managed_mode_on_postgresql_18() {
    let Some(server) = server_if_all_versions("18").await else {
        return;
    };
    managed_mode(&server).await;
}

#[tokio::test]
async fn supplied_mode_on_postgresql_14() {
    let Some(server) = server_if_all_versions("14").await else {
        return;
    };
    supplied_mode(&server).await;
    managed_mode_is_too_old(&server).await;
}

/// The operator types this one into SQL, so it is in the server's log. It is not `PASSWORD`,
/// which `managed_mode` looks for in that log, on the same server.
const OPERATOR_PASSWORD: &str = "operator-Passw0rd";

async fn supplied_mode(server: &Server) {
    // What the operator prepares.
    server
        .run(&format!(
            "CREATE ROLE airflow LOGIN CONNECTION LIMIT 20 PASSWORD '{OPERATOR_PASSWORD}'"
        ))
        .await;
    server.run("CREATE DATABASE airflow_db OWNER airflow").await;
    server
        .run("REVOKE CONNECT ON DATABASE airflow_db FROM PUBLIC")
        .await;
    let login = RoleLogin {
        server: server.options(),
        role: "airflow".into(),
        database: "airflow_db".into(),
    };
    let check = || {
        check_database(
            &login,
            OPERATOR_PASSWORD,
            AirflowDatabaseMode::Supplied,
            &[],
        )
    };

    let open = check().await;
    assert_eq!(open.state, AirflowCheckState::Failed, "{open:?}");
    assert_eq!(open.findings.len(), 2, "postgres and template1: {open:?}");
    for command in commands(&open) {
        server.run(&command).await;
    }
    assert_passed(&check().await);

    for attribute in [
        "SUPERUSER",
        "CREATEDB",
        "CREATEROLE",
        "REPLICATION",
        "BYPASSRLS",
    ] {
        server.run(&format!("ALTER ROLE airflow {attribute}")).await;
        let found = check().await;
        assert_eq!(found.findings.len(), 1, "{attribute}: {found:?}");
        server.run(&commands(&found)[0]).await;
        assert_passed(&check().await);
    }
    server.run("GRANT pg_monitor TO airflow").await;
    let found = check().await;
    assert_eq!(found.findings.len(), 1, "{found:?}");
    server.run(&commands(&found)[0]).await;
    assert_passed(&check().await);

    memberships_under_a_role_setting(server, "airflow", "airflow_db", check).await;

    // A neighbour whose name does not say it is one: Egret names it.
    server.run("CREATE ROLE other LOGIN").await;
    server.run("CREATE DATABASE other_db OWNER other").await;
    assert_eq!(check().await.state, AirflowCheckState::Failed);
    let known = check_database(
        &login,
        OPERATOR_PASSWORD,
        AirflowDatabaseMode::Supplied,
        &["other_db".into()],
    )
    .await;
    assert_passed(&known);
    assert_eq!(known.open_neighbours, vec!["other_db".to_string()]);

    // Keeping the data is a command for the operator.
    server.run(&supplied_keep_command("airflow")).await;
    assert!(!server.can_login("airflow").await);
}

async fn managed_mode_is_too_old(server: &Server) {
    server.admin().await;
    server
        .run("GRANT CONNECT ON DATABASE postgres TO egret_admin")
        .await;
    let managed = ManagedDatabases::new(&server.url(ADMIN, "admin", "postgres")).expect("url");
    let id = Uuid::new_v4();
    let err = managed.ensure(id, PASSWORD).await.expect_err("too old");
    assert!(matches!(err, DatabaseError::TooOld), "{err}");
    assert!(server.owner_of(&instance_database_name(id)).await.is_none());
}

/// A shared server with many databases. It writes about 8 GB, so it runs only when asked:
/// `cargo nextest run -p egret-airflow --test database --run-ignored all`.
#[tokio::test]
#[ignore = "writes about 8 GB"]
async fn a_thousand_databases() {
    let Some(server) = Server::start("16").await else {
        return;
    };
    server.admin().await;
    let managed = ManagedDatabases::new(&server.url(ADMIN, "admin", "postgres")).expect("url");
    let id = Uuid::new_v4();
    managed.ensure(id, PASSWORD).await.expect("ensure");
    server
        .run("REVOKE CONNECT ON DATABASE postgres, template1 FROM PUBLIC")
        .await;
    server
        .run("GRANT CONNECT ON DATABASE postgres TO egret_admin")
        .await;
    let mut superuser = server.superuser("postgres").await;
    for n in 0..1000 {
        for sql in [
            format!("CREATE DATABASE many_{n} TEMPLATE template0"),
            format!("REVOKE CONNECT ON DATABASE many_{n} FROM PUBLIC"),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(&mut superuser)
                .await
                .expect("database");
        }
    }
    server
        .run("GRANT CONNECT ON DATABASE many_999 TO PUBLIC")
        .await;
    let started = std::time::Instant::now();
    let check = managed.check(id, PASSWORD).await;
    eprintln!("1000 databases checked in {:?}", started.elapsed());
    assert_eq!(check.findings.len(), 1, "{check:?}");
    server.run(&commands(&check)[0]).await;
    assert_passed(&managed.check(id, PASSWORD).await);
}
