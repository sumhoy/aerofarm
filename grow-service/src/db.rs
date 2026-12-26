//! The per-request transaction for mutating requests. The activity middleware opens it, the handler writes
//! through it, then the middleware appends the `activity_log` row in the same transaction and commits. If
//! the log row can't be written, everything is rolled back and the caller gets 500 with nothing saved.
//!
//! Handlers take `Extension(tx): Extension<Tx>`, then `let mut db = tx.lock().await;` and use `&mut *db`
//! as the executor. `db.begin()` (with `sqlx::Connection` in scope) opens a savepoint inside it.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use sqlx::{PgConnection, Postgres, Transaction};
use tokio::sync::{Mutex, MutexGuard};

type Inner = Option<Transaction<'static, Postgres>>;

#[derive(Clone)]
pub struct Tx(Arc<Mutex<Inner>>);

pub struct TxGuard<'a>(MutexGuard<'a, Inner>);

impl Tx {
    pub fn new(t: Transaction<'static, Postgres>) -> Self {
        Self(Arc::new(Mutex::new(Some(t))))
    }
    pub async fn lock(&self) -> TxGuard<'_> {
        TxGuard(self.0.lock().await)
    }
    /// Take the transaction back (middleware, after the handler returned).
    pub async fn take(&self) -> Inner {
        self.0.lock().await.take()
    }
}

impl Deref for TxGuard<'_> {
    type Target = PgConnection;
    fn deref(&self) -> &PgConnection {
        self.0.as_deref().expect("request transaction already finished")
    }
}

impl DerefMut for TxGuard<'_> {
    fn deref_mut(&mut self) -> &mut PgConnection {
        self.0.as_deref_mut().expect("request transaction already finished")
    }
}
