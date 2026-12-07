//! The sequence lock of a space. The row of the space is the lock.
//! See `design/data-model#storage`.

use std::time::Duration;

use bembel_core::time::Timestamp;

use crate::pool::Conn;

/// The held sequence lock of one space in one transaction. It gives the
/// `seq` and the time of each event, history row and audit row.
#[derive(Debug)]
pub struct SeqLock {
    space: i16,
    last_seq: i64,
    taken: i64,
    at: Timestamp,
    words_version: i64,
}

impl SeqLock {
    /// Takes the lock. It waits at most `wait`; then the error has the
    /// SQLSTATE `55P03`, which maps to `409 space.busy`.
    pub async fn acquire(conn: &mut Conn, space: i16, wait: Duration) -> Result<Self, sqlx::Error> {
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(format!("{}ms", wait.as_millis()))
            .execute(&mut *conn)
            .await?;
        let (last_seq, at, words_version): (i64, Timestamp, i64) = sqlx::query_as(
            "UPDATE space \
             SET last_at = greatest(clock_timestamp(), last_at + interval '1 microsecond') \
             WHERE id = $1 RETURNING last_seq, last_at, words_version",
        )
        .bind(space)
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query("SELECT set_config('lock_timeout', '0', true)")
            .execute(&mut *conn)
            .await?;
        Ok(Self {
            space,
            last_seq,
            taken: 0,
            at,
            words_version,
        })
    }

    pub fn space(&self) -> i16 {
        self.space
    }

    /// The time of all rows of this transaction. It grows with `seq`.
    pub fn at(&self) -> Timestamp {
        self.at
    }

    /// The `seq` of the last event, with the numbers that this lock gave.
    pub fn head(&self) -> i64 {
        self.last_seq + self.taken
    }

    /// The words version of the space when the lock was taken.
    pub fn words_version(&self) -> i64 {
        self.words_version
    }

    /// Gives the next `seq`.
    pub fn next_seq(&mut self) -> i64 {
        self.taken += 1;
        self.head()
    }

    /// Opens a gap in the `seq` of the space, after a restore.
    pub fn skip(&mut self, gap: i64) {
        self.taken += gap.max(0);
    }

    /// Writes the new `last_seq`. Call it before the commit.
    pub async fn finish(self, conn: &mut Conn) -> Result<i64, sqlx::Error> {
        let head = self.head();
        if self.taken > 0 {
            sqlx::query("UPDATE space SET last_seq = $2 WHERE id = $1")
                .bind(self.space)
                .bind(head)
                .execute(&mut *conn)
                .await?;
        }
        Ok(head)
    }
}
