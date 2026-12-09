//! The reload of the database credentials: after a change of the files,
//! new connections of the pool use the new password.

use bembel_core::config::DbConfig;
use bembel_server::secrets;
use bembel_store::MIGRATOR;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

#[sqlx::test(migrator = "MIGRATOR")]
async fn new_connections_take_the_new_password(pool: PgPool) {
    let role = format!("rotate_{}", uuid::Uuid::new_v4().simple());
    let options = pool.connect_options();
    let database = options.get_database().unwrap_or("bembel").to_owned();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN PASSWORD 'first-password'"
    )))
    .execute(&pool)
    .await
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let user_file = dir.path().join("user");
    let password_file = dir.path().join("password");
    std::fs::write(&user_file, format!("{role}\n")).unwrap();
    std::fs::write(&password_file, "first-password\n").unwrap();
    let db = DbConfig {
        host: options.get_host().to_owned(),
        port: options.get_port(),
        name: database,
        user_file: user_file.display().to_string(),
        password_file: password_file.display().to_string(),
        ssl_mode: "disable".into(),
        max_conns: 1,
        ..DbConfig::default()
    };
    let rotated = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(bembel_store::pool::connect_options(&db).unwrap())
        .await
        .unwrap();
    let mut last = secrets::read(&db);
    assert!(!secrets::reload(&rotated, &db, &mut last));

    // The password of the role changes, then the file.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER ROLE {role} PASSWORD 'second-password'"
    )))
    .execute(&pool)
    .await
    .unwrap();
    std::fs::write(&password_file, "second-password\n").unwrap();
    assert!(secrets::reload(&rotated, &db, &mut last));
    assert!(!secrets::reload(&rotated, &db, &mut last));

    // A new connection opens with the new password.
    let conn = rotated.acquire().await.unwrap();
    conn.close().await.unwrap();
    let (who,): (String,) = sqlx::query_as("SELECT current_user::text")
        .fetch_one(&rotated)
        .await
        .unwrap();
    assert_eq!(who, role);

    // A file that does not read keeps the last credentials.
    std::fs::remove_file(&password_file).unwrap();
    assert!(!secrets::reload(&rotated, &db, &mut last));
    rotated.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&pool)
        .await
        .unwrap();
}
