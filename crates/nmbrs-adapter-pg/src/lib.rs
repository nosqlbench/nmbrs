// SPDX-License-Identifier: Apache-2.0

//! PostgreSQL wire-protocol adapter (`adapter=pg`, SRD-124).
//!
//! Executes workload ops against a server that speaks the PostgreSQL
//! frontend/backend protocol, through `tokio-postgres`.
//!
//! | Op field | Mode |
//! |---|---|
//! | `simple:` / `raw:` | the text, placeholders rendered from their wires, sent through the simple-query protocol; cells are the server's text |
//! | `prepared:` / `stmt:` | prepared on each connection, `$n` bound by the type the server reports, checked against the wires' types at construction |
//! | `copy:` | `COPY … FROM STDIN`, `batch` rows per invocation in the text format, through the simple-query protocol on connections of its own |
//!
//! Other op fields: `columns` (a `copy:` op's column wires, in order, as
//! bind points: `"{a}, {b}"`),
//! `request_timeout` (this op's budget, a timeval) and `record_rows`
//! (write each result's rows to `results_file`).
//!
//! See `docs/SRD/124_pg_adapter.md`.

mod bind;
mod config;
mod copy;
mod decode;
mod dispense;
mod pool;
mod result;
mod statement;
mod wire;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use nmbrs_runtime::adapter::{DriverAdapter, MapOpFuture, OpDispenser};
use nmbrs_workload::model::ParsedOp;

pub use config::PgConfig;
pub use result::PgResultBody;

use dispense::{CopyDispenser, CopyRoute, OpCommon, PreparedDispenser, SimpleDispenser};

/// The op fields that carry a statement, and the mode each selects.
const STATEMENT_FIELDS: &[&str] = &["simple", "raw", "prepared", "stmt", "copy"];

/// Every op field this adapter reads (SRD-30 AD1).
const OP_FIELDS: &[&str] = &[
    "simple",
    "raw",
    "prepared",
    "stmt",
    "copy",
    "columns",
    "request_timeout",
    "record_rows",
];

/// Rows per `copy:` invocation when the op gives no `batch`.
const DEFAULT_COPY_BATCH: usize = 1000;

/// The `pg` adapter: a pool of connections to one server.
pub struct PgAdapter {
    config: PgConfig,
    pool: Arc<pool::Pool>,
    /// Connections of their own for `copy:` ops, opened when first
    /// needed (SRD-124 §3.3).
    copy_pool: Arc<wire::WirePool>,
    recorder: Option<Arc<result::Recorder>>,
    next_statement: AtomicUsize,
}

impl PgAdapter {
    /// Open the pool and, when `results_file` is set, the record.
    pub async fn connect(config: PgConfig) -> Result<Self, String> {
        let recorder = match &config.results_file {
            Some(path) => Some(Arc::new(result::Recorder::open(path)?)),
            None => None,
        };
        let pool = Arc::new(pool::Pool::connect(&config).await?);
        nmbrs_runtime::diag!(
            nmbrs_runtime::observer::LogLevel::Info,
            "pg: {} connection(s) to {}:{} database {}",
            pool.size(),
            config.host,
            config.port,
            config.dbname
        );
        Ok(Self {
            copy_pool: Arc::new(wire::WirePool::new(config.clone())),
            config,
            pool,
            recorder,
            next_statement: AtomicUsize::new(0),
        })
    }

    fn common(&self, template: &ParsedOp) -> Result<OpCommon, String> {
        let timeout_ms = match template.op.get("request_timeout") {
            None => self.config.request_timeout_ms,
            Some(v) => Some(
                timeval(v)
                    .map_err(|e| format!("op '{}': invalid request_timeout: {e}", template.name))?,
            ),
        };
        let record_rows = match template.op.get("record_rows") {
            None => false,
            Some(serde_json::Value::Bool(b)) => *b,
            Some(serde_json::Value::String(s)) if s == "true" || s == "false" => s == "true",
            Some(other) => {
                return Err(format!(
                    "op '{}': record_rows takes true or false, got {other}",
                    template.name
                ));
            }
        };
        if record_rows && self.recorder.is_none() {
            return Err(format!(
                "op '{}': record_rows is set but no results_file was given to write the rows to",
                template.name
            ));
        }
        Ok(OpCommon {
            op: template.name.clone(),
            timeout: timeout_ms.map(Duration::from_millis),
            recorder: self.recorder.clone(),
            record_rows,
        })
    }

    async fn map_prepared(
        &self,
        template: &ParsedOp,
        field: &str,
        text: &str,
        parent: &dyn polydat::Kernel,
    ) -> Result<Box<dyn OpDispenser>, String> {
        let op = &template.name;
        if template.params.contains_key("batch") || template.params.contains_key("max_batch_size") {
            return Err(format!(
                "op '{op}': a `{field}:` op runs one statement per cycle and takes no `batch`; \
                 load rows in bulk with a `copy:` op"
            ));
        }
        let marked =
            statement::mark_parameters(text, |name| statement::structural_value(parent, name))?;
        let specs = lvalue_specs(text, &marked.bind_names)?;
        let types = {
            let mut lease = self.pool.get().await?;
            let prepared = lease.client.prepare(&marked.text).await;
            lease.completed();
            let prepared = prepared.map_err(|e| {
                format!(
                    "op '{op}': the server refused to prepare it: {}\n  statement: {}",
                    dispense::describe(&e),
                    marked.text
                )
            })?;
            prepared.params().to_vec()
        };
        verify(op, field, &marked.bind_names, &specs, &types, parent)?;
        Ok(Box::new(PreparedDispenser {
            common: self.common(template)?,
            pool: Arc::clone(&self.pool),
            id: self.next_statement.fetch_add(1, Ordering::Relaxed),
            text: marked.text,
            types,
            bind_names: marked.bind_names,
        }))
    }

    fn map_copy(
        &self,
        template: &ParsedOp,
        text: &str,
        parent: &dyn polydat::Kernel,
    ) -> Result<Box<dyn OpDispenser>, String> {
        let op = &template.name;
        let marked =
            statement::mark_parameters(text, |name| statement::structural_value(parent, name))?;
        if !marked.bind_names.is_empty() {
            return Err(format!(
                "op '{op}': a `copy:` statement takes only phase constants; `{}` varies by \
                 cycle. Name the per-row values in `columns:`",
                marked.bind_names.join("`, `")
            ));
        }
        let columns = match template.op.get("columns") {
            Some(v) => column_list(v).map_err(|e| format!("op '{op}': columns: {e}"))?,
            None => copy::statement_columns(&marked.text).ok_or_else(|| {
                format!(
                    "op '{op}': name the column wires, in order, with `columns:` or a column \
                     list in the statement (`COPY t (a, b) FROM STDIN`)"
                )
            })?,
        };
        statement::require_rows_follow_the_cursor(op, parent, &columns)?;
        for column in &columns {
            if statement::structural_value(parent, column).is_none()
                && !parent.input_names().contains(column)
                && parent.output_type(column).is_none()
            {
                return Err(format!(
                    "op '{op}': column `{column}` has no binding in this op's scope. The \
                     workload compiles only the bindings an op names as bind points, so \
                     write the column wires as `columns: \"{{a}}, {{b}}\"`"
                ));
            }
        }
        let batch = match template.params.get("batch") {
            None => DEFAULT_COPY_BATCH,
            Some(v) => batch_count(v, parent).map_err(|e| format!("op '{op}': batch: {e}"))?,
        };
        Ok(Box::new(CopyDispenser {
            common: self.common(template)?,
            route: match self.config.copy_protocol {
                config::CopyProtocol::Simple => CopyRoute::Simple(Arc::clone(&self.copy_pool)),
                config::CopyProtocol::Extended => CopyRoute::Extended(Arc::clone(&self.pool)),
            },
            statement: marked.text,
            columns,
            batch,
            rows_total: AtomicU64::new(0),
        }))
    }
}

/// Build the positional binder from the server's parameter types and
/// verify it against the op's kernel (the per-op binder contract,
/// `DriverAdapter::map_op`). A `{name:*}` or `{name:<type>}` assertion
/// overrides the server's type for this check.
fn verify(
    op: &str,
    field: &str,
    bind_names: &[String],
    specs: &[Option<nmbrs_workload::bindpoints::LvalueSpec>],
    types: &[tokio_postgres::types::Type],
    parent: &dyn polydat::Kernel,
) -> Result<(), String> {
    use nmbrs_workload::bindpoints::LvalueSpec;
    if types.len() != bind_names.len() {
        return Err(format!(
            "op '{op}': the server reports {} parameter(s) for {} bind point(s)",
            types.len(),
            bind_names.len()
        ));
    }
    let slots: Vec<polydat::binder::BinderSlot> = bind_names
        .iter()
        .zip(types)
        .zip(specs)
        .map(|((name, ty), spec)| {
            let (server, as_text) = bind::port_type(ty);
            if as_text {
                nmbrs_runtime::diag!(
                    nmbrs_runtime::observer::LogLevel::Info,
                    "pg op '{op}' wire `{name}`: parameter type {} is sent as text and parsed \
                     by the server",
                    ty.name()
                );
            }
            let (lvalue_type, allow_fusion) = match spec {
                Some(LvalueSpec::Wildcard) => (server, true),
                Some(LvalueSpec::Explicit(asserted)) => (*asserted, false),
                None => (server, matches!(server, polydat::ast::PortType::Str)),
            };
            polydat::binder::BinderSlot {
                wire: name.clone(),
                lvalue_type,
                allow_fusion,
            }
        })
        .collect();
    if slots.is_empty() {
        return Ok(());
    }
    nmbrs_runtime::adapter::verify_binders(
        &[polydat::binder::Binder::Positional {
            field: field.to_string(),
            slots,
        }],
        parent,
    )
    .map_err(|e| format!("op '{op}': {e}"))
}

/// The lvalue assertion of each bind point, aligned with `bind_names`.
fn lvalue_specs(
    text: &str,
    bind_names: &[String],
) -> Result<Vec<Option<nmbrs_workload::bindpoints::LvalueSpec>>, String> {
    use nmbrs_workload::bindpoints::{BindPoint, extract_bind_points};
    let mut specs = vec![None; bind_names.len()];
    for point in extract_bind_points(text)? {
        if let BindPoint::Reference {
            name,
            lvalue_spec: Some(spec),
            ..
        } = point
            && let Some(index) = bind_names.iter().position(|n| *n == name)
        {
            specs[index] = Some(spec);
        }
    }
    Ok(specs)
}

/// `columns:` as a list or a comma-separated string.
///
/// A name may be written as a bind point, `{name}`. In a string, that is
/// the form the workload compiler sees: it keeps only the bindings an op
/// names as bind points, so `columns: "{a}, {b}"` is what makes the wires
/// exist.
fn column_list(value: &serde_json::Value) -> Result<Vec<String>, String> {
    fn wire(item: &str) -> String {
        let item = item.trim();
        item.strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .unwrap_or(item)
            .trim()
            .to_string()
    }
    let names: Vec<String> = match value {
        serde_json::Value::String(s) => s.split(',').map(wire).collect(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(wire)
                    .ok_or_else(|| format!("expected wire names, got {item}"))
            })
            .collect::<Result<_, _>>()?,
        other => return Err(format!("expected a list of wire names, got {other}")),
    };
    if names.is_empty() || names.iter().any(String::is_empty) {
        return Err(format!("an empty wire name in {value}"));
    }
    Ok(names)
}

/// A `batch:` row count: a positive integer, or one `{name}` holding a
/// phase constant.
fn batch_count(value: &serde_json::Value, parent: &dyn polydat::Kernel) -> Result<usize, String> {
    let n = match value {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => {
            let s = s.trim();
            match s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                Some(name) => statement::structural_value(parent, name.trim())
                    .map(|v| v.to_display_string())
                    .and_then(|v| v.parse::<u64>().ok()),
                None => s.parse::<u64>().ok(),
            }
        }
        _ => None,
    };
    match n {
        Some(n) if n > 0 => usize::try_from(n).map_err(|_| format!("{n} is too large")),
        _ => Err(format!("expected a positive row count, got {value}")),
    }
}

/// A timeval op field (`30s`, `500ms`, or a bare number of seconds).
fn timeval(value: &serde_json::Value) -> Result<u64, String> {
    match value {
        serde_json::Value::String(s) => nmbrs_runtime::timeval::parse_time_ms(s),
        serde_json::Value::Number(n) => nmbrs_runtime::timeval::parse_time_ms(&n.to_string()),
        other => Err(format!("expected a duration, got {other}")),
    }
}

impl DriverAdapter for PgAdapter {
    fn name(&self) -> &str {
        "pg"
    }

    fn known_op_fields(&self) -> Option<&'static [&'static str]> {
        Some(OP_FIELDS)
    }

    fn map_op<'a>(
        &'a self,
        template: &'a ParsedOp,
        parent: Arc<dyn nmbrs_runtime::adapter::Kernel>,
    ) -> MapOpFuture<'a> {
        Box::pin(async move {
            let mut given = STATEMENT_FIELDS
                .iter()
                .filter(|field| template.op.contains_key(**field));
            let field = match (given.next(), given.next()) {
                (Some(field), None) => *field,
                (None, _) => {
                    return Err(format!(
                        "pg op '{}' needs one of `simple:`, `raw:`, `prepared:`, `stmt:` or `copy:`",
                        template.name
                    ));
                }
                (Some(a), Some(b)) => {
                    return Err(format!(
                        "pg op '{}' gives both `{a}:` and `{b}:`; give one statement",
                        template.name
                    ));
                }
            };
            let text = template.op[field]
                .as_str()
                .ok_or_else(|| format!("pg op '{}': `{field}:` must be a string", template.name))?;
            if field != "copy" && template.op.contains_key("columns") {
                return Err(format!(
                    "pg op '{}': `columns:` belongs to a `copy:` op",
                    template.name
                ));
            }
            match field {
                "simple" | "raw" => Ok(Box::new(SimpleDispenser {
                    common: self.common(template)?,
                    pool: Arc::clone(&self.pool),
                    template: text.to_string(),
                }) as Box<dyn OpDispenser>),
                "prepared" | "stmt" => self.map_prepared(template, field, text, &*parent).await,
                "copy" => self.map_copy(template, text, &*parent),
                _ => unreachable!("STATEMENT_FIELDS is matched exhaustively above"),
            }
        })
    }
}

// =========================================================================
// Registration (inventory, link time)
// =========================================================================

inventory::submit! {
    nmbrs_runtime::adapter::AdapterRegistration {
        name: "pg",
        known_params: || config::KNOWN_PARAMS,
        secret_params: || config::SECRET_PARAMS,
        display_preference: |_params| nmbrs_runtime::adapter::DisplayPreference::Auto,
        supported_controls: || &[],
        create: |params| Box::pin(async move {
            let config = PgConfig::from_params(&params)?;
            PgAdapter::connect(config)
                .await
                .map(|adapter| Arc::new(adapter) as Arc<dyn DriverAdapter>)
        }),
    }
}

// SRD-35: one pool serves every phase whose params name the same
// server, database, user, pool size and results file.
inventory::submit! {
    nmbrs_runtime::adapter::SharedDriverRegistration {
        adapter: "pg",
        driver: nmbrs_runtime::adapter::DEFAULT_DRIVER_NAME,
        share_capability: nmbrs_runtime::resource_pool::ShareCapability::Shared,
        resource_key: |params| PgConfig::from_params(params).map(|c| c.resource_key()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_a_list_or_a_comma_separated_string() {
        assert_eq!(
            column_list(&serde_json::json!("a, b,c")).unwrap(),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            column_list(&serde_json::json!(["a", "b"])).unwrap(),
            vec!["a", "b"]
        );
        assert!(column_list(&serde_json::json!("a,,b")).is_err());
        assert!(column_list(&serde_json::json!(3)).is_err());
    }

    #[test]
    fn columns_may_be_written_as_bind_points() {
        assert_eq!(
            column_list(&serde_json::json!("{id}, { region },amount")).unwrap(),
            vec!["id", "region", "amount"]
        );
        assert_eq!(
            column_list(&serde_json::json!(["{a}", "b"])).unwrap(),
            vec!["a", "b"]
        );
        assert!(column_list(&serde_json::json!("{a}, {}")).is_err());
        // The string form is what the workload compiler scans for bind
        // points; every wire must appear there to be compiled.
        assert_eq!(
            nmbrs_workload::bindpoints::referenced_bindings("{id}, {region}").unwrap(),
            vec!["id", "region"]
        );
    }

    #[test]
    fn a_batch_is_a_positive_count() {
        let program = polydat::dsl::compile_interpreter(
            "input row: u64\nextern rows: u64 = 250\n",
            &Default::default(),
        )
        .expect("compiles")
        .program()
        .clone();
        let kernel = polydat::KernelProgram::create_kernel(program);
        assert_eq!(batch_count(&serde_json::json!(500), &*kernel), Ok(500));
        assert_eq!(batch_count(&serde_json::json!("64"), &*kernel), Ok(64));
        assert_eq!(batch_count(&serde_json::json!("{rows}"), &*kernel), Ok(250));
        assert!(batch_count(&serde_json::json!(0), &*kernel).is_err());
        assert!(batch_count(&serde_json::json!("{row}"), &*kernel).is_err());
    }
}
