//! The connection pool. See `design/operations#scaling-and-workers`.

use std::str::FromStr;
use std::time::Duration;

use bembel_core::config::{ConfigError, DbConfig, read_secret};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};

/// The pool of one server process.
pub type Pool = sqlx::PgPool;
/// One open transaction.
pub type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;
/// One connection. A `&mut Tx` derefs to it.
pub type Conn = sqlx::PgConnection;

/// The connect options of the `db` section. It reads the secret files.
pub fn connect_options(db: &DbConfig) -> Result<PgConnectOptions, ConfigError> {
    let invalid = |key: &str, message: String| ConfigError::Invalid {
        key: key.to_owned(),
        message,
    };
    let ssl_mode =
        PgSslMode::from_str(&db.ssl_mode).map_err(|e| invalid("db.ssl_mode", e.to_string()))?;
    let mut options = PgConnectOptions::new()
        .host(&db.host)
        .port(db.port)
        .database(&db.name)
        .username(&read_secret(&db.user_file)?)
        .password(&read_secret(&db.password_file)?)
        .ssl_mode(ssl_mode)
        .application_name("bembel")
        .options([(
            "statement_timeout",
            db.statement_timeout.as_millis().to_string(),
        )]);
    if matches!(ssl_mode, PgSslMode::VerifyCa | PgSslMode::VerifyFull) {
        options = options.ssl_root_cert(&db.ssl_root_cert_file);
    }
    Ok(options)
}

/// Opens the pool of the server with `db.max_conns` connections.
pub async fn connect(db: &DbConfig) -> Result<Pool, ConfigError> {
    let options = connect_options(db)?;
    PgPoolOptions::new()
        .max_connections(db.max_conns)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .map_err(|e| ConfigError::Invalid {
            key: "db".into(),
            message: e.to_string(),
        })
}

/// Opens a pool from a URL. Tests and the helpers use it.
pub async fn connect_url(url: &str, max_conns: u32) -> Result<Pool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_conns)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await
}
