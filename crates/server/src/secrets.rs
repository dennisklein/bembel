//! The reload of the database credentials without a restart. See
//! `design/operations#secret-files`.
//!
//! Each replica reads `db.user_file` and `db.password_file` every 30 s.
//! After a change the pool opens its new connections with the new
//! credentials. Open connections stay: PostgreSQL keeps a session when the
//! password of its role changes.

use std::time::Duration;

use bembel_core::config::{DbConfig, read_secret};
use bembel_store::Pool;
use bembel_store::pool::connect_options;
use tokio_util::sync::CancellationToken;

use crate::state::AppState;

/// The time between two reads of the credential files.
pub const CHECK_EVERY: Duration = Duration::from_secs(30);

/// The user name and the password, as the files hold them.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials(String, String);

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Credentials(..)")
    }
}

/// Reads the credential files.
pub fn read(db: &DbConfig) -> Option<Credentials> {
    match (read_secret(&db.user_file), read_secret(&db.password_file)) {
        (Ok(user), Ok(password)) => Some(Credentials(user, password)),
        (Err(error), _) | (_, Err(error)) => {
            tracing::warn!(%error, "a database credential file does not read");
            None
        }
    }
}

/// Gives the pool the credentials of the files when they differ from
/// `last`. True when the pool got new credentials.
pub fn reload(pool: &Pool, db: &DbConfig, last: &mut Option<Credentials>) -> bool {
    let Some(now) = read(db) else {
        return false;
    };
    if last.as_ref() == Some(&now) {
        return false;
    }
    match connect_options(db) {
        Ok(options) => {
            pool.set_connect_options(options);
            *last = Some(now);
            tracing::info!("the database credentials changed; new connections use them");
            true
        }
        Err(error) => {
            tracing::warn!(%error, "the new database credentials do not load");
            false
        }
    }
}

/// Reloads the credentials every [`CHECK_EVERY`] until `stop`.
pub async fn watch_db(state: AppState, stop: CancellationToken) {
    let db = state.config().db.clone();
    let mut last = read(&db);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
        reload(state.pool(), &db, &mut last);
    }
}
