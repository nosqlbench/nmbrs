// SPDX-License-Identifier: Apache-2.0

//! A pool of Bolt connections that grows to the activity's
//! concurrency.
//!
//! A Bolt connection carries one request at a time, so every fiber
//! with an op in flight holds one. The pool keeps idle connections on
//! a stack and opens a new one when none is idle; its size therefore
//! settles at the largest number of ops in flight at once, which is
//! the activity's concurrency. `max_connections` caps it, and a fiber
//! that finds the cap reached waits for a connection to be returned.
//!
//! A connection goes back on the stack only through
//! [`PooledConnection::release`], and only when it is still reusable.
//! One dropped without release (its op was cancelled, or timed out
//! mid-exchange) may have a half-read reply on its stream, so it is
//! closed instead.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::connection::{BoltError, ConnectConfig, Connection};

/// Counters a pool keeps, for the adapter's status line.
#[derive(Debug, Default)]
pub struct PoolCounters {
    /// Connections opened over the pool's life.
    pub opened: AtomicU64,
    /// Connections closed because they could not be reused.
    pub discarded: AtomicU64,
}

pub struct Pool {
    config: ConnectConfig,
    idle: Mutex<Vec<Connection>>,
    /// `Some` when `max_connections` caps the pool.
    limit: Option<Arc<Semaphore>>,
    counters: PoolCounters,
}

/// A connection taken from the pool. Return it with
/// [`PooledConnection::release`]; dropping it closes it.
pub struct PooledConnection {
    pool: Arc<Pool>,
    connection: Option<Connection>,
    _permit: Option<OwnedSemaphorePermit>,
}

impl Pool {
    pub fn new(config: ConnectConfig, max_connections: Option<usize>) -> Arc<Pool> {
        Arc::new(Pool {
            config,
            idle: Mutex::new(Vec::new()),
            limit: max_connections.map(|n| Arc::new(Semaphore::new(n))),
            counters: PoolCounters::default(),
        })
    }

    pub fn counters(&self) -> &PoolCounters {
        &self.counters
    }

    /// Put an already-open connection on the idle stack (the one the
    /// adapter opens at startup to prove the server is reachable).
    pub fn seed(&self, connection: Connection) {
        self.idle_stack().push(connection);
    }

    /// An idle connection, or a new one when none is idle.
    pub async fn acquire(self: &Arc<Self>) -> Result<PooledConnection, BoltError> {
        let permit = match &self.limit {
            Some(limit) => Some(limit.clone().acquire_owned().await.map_err(|_| {
                BoltError::Connect("the connection pool was closed while waiting".into())
            })?),
            None => None,
        };
        let idle = self.idle_stack().pop();
        let connection = match idle {
            Some(connection) => connection,
            None => {
                let connection = Connection::open(&self.config).await?;
                self.counters.opened.fetch_add(1, Ordering::Relaxed);
                connection
            }
        };
        Ok(PooledConnection {
            pool: self.clone(),
            connection: Some(connection),
            _permit: permit,
        })
    }

    /// Take every idle connection, for shutdown.
    pub fn drain(&self) -> Vec<Connection> {
        std::mem::take(&mut *self.idle_stack())
    }

    /// The idle stack. A panic while it was held leaves a plain vector
    /// of connections behind, which is still consistent, so a poisoned
    /// lock is taken over rather than propagated.
    fn idle_stack(&self) -> std::sync::MutexGuard<'_, Vec<Connection>> {
        self.idle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl PooledConnection {
    pub fn connection(&mut self) -> &mut Connection {
        self.connection
            .as_mut()
            .expect("a pooled connection holds its connection until release or drop")
    }

    /// Return the connection to the pool, or close it if it cannot be
    /// reused.
    pub fn release(mut self) {
        let connection = self
            .connection
            .take()
            .expect("a pooled connection is released once");
        if connection.is_reusable() {
            self.pool.idle_stack().push(connection);
        } else {
            self.pool.counters.discarded.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for PooledConnection {
    fn drop(&mut self) {
        // Not released: the exchange did not finish, so the stream's
        // state is unknown. The connection is dropped, which closes the
        // socket, and counted.
        if self.connection.take().is_some() {
            self.pool.counters.discarded.fetch_add(1, Ordering::Relaxed);
        }
    }
}
