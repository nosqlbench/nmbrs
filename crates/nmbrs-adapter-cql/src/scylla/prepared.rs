// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Prepared-statement dispenser.
//!
//! Used for `prepared:` / `stmt:` op fields without a `batch:`
//! param. The statement is prepared in `map_op` (the
//! dispenser-init stack frame — see
//! `nmbrs_runtime::adapter::DriverAdapter::map_op` docs) and
//! handed in already prepared so per-cycle execute has no
//! init work left to do.

use std::sync::Arc;

use nmbrs_runtime::adapter::{ExecutionError, OpDispenser, OpResult, ResultBody};
use polydat::ast::Value;
use scylla::client::session::Session;
use scylla::statement::prepared::PreparedStatement;

use super::fragments::FragmentStatements;
use super::{ScyllaResultBody, binders, format_cql_error, op_error};

pub(super) struct ScyllaPreparedDispenser {
    session: Arc<Session>,
    /// Pre-prepared statement (consistency + per-op modifiers
    /// already applied at `map_op` time). Wrapped in `Arc` so
    /// the per-fiber dispatch can share the prep result without
    /// re-preparing.
    prepared: Arc<PreparedStatement>,
    /// Statement text — retained for error diagnostics only;
    /// not used on the hot path.
    stmt_text: String,
    /// Bind-point names in `?` order, captured from the statement
    /// text at map-op time. Each cycle, we look up the value at
    /// each bind position by name through `wires`.
    bind_names: Vec<String>,
    /// The statements of an op with fragment bind points (SRD-115
    /// §4.3): one per form, all prepared at `map_op`. When present,
    /// each cycle's statement is selected by its predicate's form and
    /// its values gathered through the plan, and `prepared` is unused.
    fragments: Option<FragmentStatements>,
    /// Bind names sent as UNSET (op field `unset:`), never as a value.
    unset: Vec<String>,
    /// `paged: true`: fetch every page and return all their rows.
    paged: bool,
}

impl ScyllaPreparedDispenser {
    pub fn new(
        session: Arc<Session>,
        prepared: Arc<PreparedStatement>,
        stmt_text: String,
        bind_names: Vec<String>,
        fragments: Option<FragmentStatements>,
        unset: Vec<String>,
        paged: bool,
    ) -> Self {
        Self {
            session,
            prepared,
            stmt_text,
            bind_names,
            fragments,
            unset,
            paged,
        }
    }
}

impl OpDispenser for ScyllaPreparedDispenser {
    fn execute<'a>(
        &'a self,
        _cycle: u64,
        ctx: &'a nmbrs_runtime::adapter::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        let wires = ctx.wires;
        Box::pin(async move {
            let cql_error = |e: scylla::errors::ExecutionError, text: &str| {
                op_error(
                    "cql_error",
                    format_cql_error(&e.to_string(), text),
                    super::errors::is_transient(&e),
                )
            };
            let result = match &self.fragments {
                Some(statements) => {
                    let gathered = statements
                        .gather(wires)
                        .map_err(|e| op_error("bind_error", e, false))?;
                    let row = statements
                        .row(&gathered)
                        .map_err(|e| op_error("bind_error", e, false))?;
                    self.session
                        .execute_unpaged(statements.statement(&gathered), row)
                        .await
                        .map_err(|e| cql_error(e, statements.text(&gathered)))?
                }
                None => {
                    // SRD-68 Push 5: pull values by bind-point name in
                    // `?` order through the generic wires API. A name
                    // with no value is a bind error: sending an empty
                    // string in its place would write a value nobody
                    // chose. A name listed in `unset:` is sent as UNSET.
                    let bind_values: Vec<Value> = self
                        .bind_names
                        .iter()
                        .map(|name| {
                            if self.unset.contains(name) {
                                return Ok(Value::None);
                            }
                            wires.get(name).ok_or_else(|| {
                                op_error(
                                    "bind_error",
                                    format!("bind point `{name}` has no value this cycle"),
                                    false,
                                )
                            })
                        })
                        .collect::<Result<_, _>>()?;
                    let col_specs = self.prepared.get_variable_col_specs();
                    let mut row = binders::build_row(col_specs, &bind_values)
                        .map_err(|e| op_error("bind_error", e, false))?;
                    for (cell, name) in row.iter_mut().zip(&self.bind_names) {
                        if self.unset.contains(name) {
                            *cell = binders::NmbrsCell::Unset;
                        }
                    }
                    if self.paged {
                        let pager = self
                            .session
                            .execute_iter((*self.prepared).clone(), row)
                            .await
                            .map_err(|e| {
                                op_error(
                                    "cql_error",
                                    format_cql_error(&e.to_string(), &self.stmt_text),
                                    false,
                                )
                            })?;
                        let body = super::collect_pages(pager, &self.stmt_text).await?;
                        return Ok(OpResult {
                            body: Some(Box::new(body)),
                            skipped: false,
                        });
                    }
                    self.session
                        .execute_unpaged(&self.prepared, row)
                        .await
                        .map_err(|e| cql_error(e, &self.stmt_text))?
                }
            };

            let body = ScyllaResultBody::from_query_result(result)
                .map_err(|e| op_error("decode_error", e, false))?;
            let body_box: Option<Box<dyn ResultBody>> = if body.element_count() > 0 {
                Some(Box::new(body))
            } else {
                None
            };
            Ok(OpResult {
                body: body_box,
                skipped: false,
            })
        })
    }
}
