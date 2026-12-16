// SPDX-License-Identifier: Apache-2.0

//! The adapter's connections.
//!
//! A PostgreSQL connection runs one statement at a time, so the adapter
//! opens `connections` of them when it is created and an op borrows one
//! for the length of its execution. A prepared statement belongs to the
//! connection that prepared it, so each connection keeps its own
//! statements, prepared on first use from the text and parameter types
//! the op settled in `map_op`.
//!
//! A connection goes back to the pool only when the op that borrowed it
//! saw its statement end ([`Lease::completed`]). One whose statement
//! was abandoned (a timeout) is closed and a new one is opened in its
//! place when next needed: a server that does not act on the cancel
//! request would otherwise make the next op on that connection wait for
//! the abandoned statement, and charge it the wait.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::Semaphore;
use tokio_postgres::types::Type;
use tokio_postgres::{Client, NoTls, Statement};

use crate::config::PgConfig;

/// One open connection and the statements prepared on it.
pub struct Conn {
    pub client: Client,
    statements: HashMap<usize, Statement>,
}

impl Conn {
    async fn open(config: &PgConfig) -> Result<Self, String> {
        let (client, connection) = config.driver_config().connect(NoTls).await.map_err(|e| {
            format!(
                "pg: cannot connect to {}:{} as {} (database {}): {}",
                config.host,
                config.port,
                config.username,
                config.dbname,
                crate::dispense::describe(&e)
            )
        })?;
        tokio::spawn(async move {
            if let Err(e) = connection.await {
                nmbrs_runtime::diag!(
                    nmbrs_runtime::observer::LogLevel::Error,
                    "pg: a connection closed: {}",
                    crate::dispense::describe(&e)
                );
            }
        });
        Ok(Self {
            client,
            statements: HashMap::new(),
        })
    }

    /// The statement `id`, prepared on this connection on first use.
    pub async fn statement(
        &mut self,
        id: usize,
        text: &str,
        types: &[Type],
    ) -> Result<Statement, tokio_postgres::Error> {
        if let Some(statement) = self.statements.get(&id) {
            return Ok(statement.clone());
        }
        let statement = self.client.prepare_typed(text, types).await?;
        self.statements.insert(id, statement.clone());
        Ok(statement)
    }
}

/// At most `connections` connections, lent one at a time.
pub struct Pool {
    config: PgConfig,
    idle: Mutex<Vec<Conn>>,
    permits: Semaphore,
}

impl Pool {
    /// Open `config.connections` connections, so a server that cannot
    /// be reached fails the run before the first cycle.
    pub async fn connect(config: &PgConfig) -> Result<Self, String> {
        let size = config.connections;
        assert!(size > 0, "PgConfig guarantees at least one connection");
        let mut conns = Vec::with_capacity(size);
        for _ in 0..size {
            conns.push(Conn::open(config).await?);
        }
        Ok(Self {
            config: config.clone(),
            idle: Mutex::new(conns),
            permits: Semaphore::new(size),
        })
    }

    pub fn size(&self) -> usize {
        self.config.connections
    }

    /// Borrow a connection, waiting for one when all are in use and
    /// opening one in place of a connection that was closed.
    pub async fn get(self: &Arc<Self>) -> Result<Lease, String> {
        let permit = self
            .permits
            .acquire()
            .await
            .expect("the pool never closes its semaphore");
        permit.forget();
        let idle = self.idle.lock().expect("pool lock poisoned").pop();
        let conn = match idle {
            Some(conn) if !conn.client.is_closed() => conn,
            _ => match Conn::open(&self.config).await {
                Ok(conn) => conn,
                Err(e) => {
                    self.permits.add_permits(1);
                    return Err(e);
                }
            },
        };
        Ok(Lease {
            pool: Arc::clone(self),
            conn: Some(conn),
            reusable: false,
        })
    }
}

/// A borrowed connection.
pub struct Lease {
    pool: Arc<Pool>,
    conn: Option<Conn>,
    reusable: bool,
}

impl Lease {
    /// The statement this op sent has ended (with a result or an
    /// error), so the connection can serve another op.
    pub fn completed(&mut self) {
        self.reusable = true;
    }
}

impl std::ops::Deref for Lease {
    type Target = Conn;
    fn deref(&self) -> &Conn {
        self.conn.as_ref().expect("present until drop")
    }
}

impl std::ops::DerefMut for Lease {
    fn deref_mut(&mut self) -> &mut Conn {
        self.conn.as_mut().expect("present until drop")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && self.reusable
        {
            self.pool
                .idle
                .lock()
                .expect("pool lock poisoned")
                .push(conn);
        }
        self.pool.permits.add_permits(1);
    }
}
