//! The binary from the outside: help, `config check` and `migrate`.

use std::path::Path;
use std::process::{Command, Output};

use sqlx::PgPool;

fn bembel(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bembel"))
        .args(args)
        .env_remove("BEMBEL_CONFIG")
        .output()
        .expect("run bembel")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A configuration for the database of a test.
fn config_file(dir: &Path, database: &str) -> String {
    std::fs::write(dir.join("username"), "bembel\n").expect("write");
    std::fs::write(dir.join("password"), "bembel\n").expect("write");
    let file = dir.join("bembel.yaml");
    let yaml = format!(
        "instance: dc1\npublic_url: https://bembel.example.org\ndb:\n  host: localhost\n  \
         name: {database}\n  user_file: {dir}/username\n  password_file: {dir}/password\n  \
         ssl_mode: disable\n",
        dir = dir.display()
    );
    std::fs::write(&file, yaml).expect("write");
    file.display().to_string()
}

#[test]
fn help_lists_the_subcommands() {
    let output = bembel(&["--help"]);
    assert!(output.status.success());
    let help = text(&output.stdout);
    for name in [
        "server", "migrate", "login", "puller", "config", "admin", "lint", "import", "exports",
    ] {
        assert!(help.contains(name), "{name} in:\n{help}");
    }
    assert!(text(&bembel(&["admin", "--help"]).stdout).contains("restore-finish"));
    assert!(text(&bembel(&["puller", "--help"]).stdout).contains("rollback"));
}

#[test]
fn exit_codes() {
    assert_eq!(bembel(&["no-such-command"]).status.code(), Some(2));
    assert_eq!(bembel(&["import", "csv"]).status.code(), Some(2));
    let missing = [
        "import",
        "csv",
        "--map",
        "/nonexistent/map.yaml",
        "racks.csv",
    ];
    assert_eq!(bembel(&missing).status.code(), Some(1));
}

#[test]
fn config_check_offline() {
    let dir = tempfile::tempdir().expect("dir");
    let good = config_file(dir.path(), "bembel");
    let output = bembel(&["config", "check", "--offline", "--config", &good]);
    assert!(output.status.success(), "{}", text(&output.stderr));

    let bad = dir.path().join("bad.yaml");
    std::fs::write(&bad, "instance: DC1\n").expect("write");
    let output = bembel(&[
        "config",
        "check",
        "--offline",
        "--config",
        &bad.display().to_string(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("instance"));

    // The check reads the secret files.
    std::fs::remove_file(dir.path().join("password")).expect("remove");
    let output = bembel(&["config", "check", "--offline", "--config", &good]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("password"));
}

#[sqlx::test(migrations = false)]
async fn migrate_up_and_status(pool: PgPool) {
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .expect("database name");
    let dir = tempfile::tempdir().expect("dir");
    let config = config_file(dir.path(), &database);

    let pending = bembel(&["migrate", "status", "--config", &config]);
    assert_eq!(pending.status.code(), Some(1), "{}", text(&pending.stderr));
    assert!(text(&pending.stdout).contains("pending"));

    let up = bembel(&["migrate", "up", "--wait-db", "10m", "--config", &config]);
    assert!(up.status.success(), "{}", text(&up.stderr));
    let bad = bembel(&["migrate", "up", "--wait-db", "soon", "--config", &config]);
    assert_eq!(bad.status.code(), Some(2));

    let applied = bembel(&["migrate", "status", "--config", &config]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
    assert!(!text(&applied.stdout).contains("pending"));

    let check = bembel(&["config", "check", "--config", &config]);
    assert!(check.status.success(), "{}", text(&check.stderr));
}

#[test]
fn import_ona_reads_table_files() {
    // The helper reads the dumped tables; it has no database flag.
    let help = text(&bembel(&["import", "ona", "--help"]).stdout);
    assert!(help.contains("--tables"), "{help}");
    assert!(!help.contains("--dsn"), "{help}");
    let output = bembel(&["import", "ona", "--map", "ona-map.yaml"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("--tables"));
    let dsn = [
        "import",
        "ona",
        "--map",
        "ona-map.yaml",
        "--dsn",
        "mysql://ona.example.org/ona",
    ];
    assert_eq!(bembel(&dsn).status.code(), Some(2));
}
