// SPDX-License-Identifier: Apache-2.0

//! The adapter against a running server (SRD-124 §7).
//!
//! Ignored by default. Run them with a server that accepts trust
//! authentication:
//!
//! ```text
//! NMBRS_PG_TEST_PORT=5432 cargo test -p nmbrs-adapter-pg --test live -- --ignored
//! ```

use std::collections::HashMap;
use std::sync::Arc;

use nmbrs_adapter_pg::{PgAdapter, PgConfig, PgResultBody};
use nmbrs_runtime::adapter::{DriverAdapter, ExecCtx, ExecutionError, OpDispenser, OpResult};
use nmbrs_workload::model::ParsedOp;

const NEEDS: &str = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)";

/// The program every test binds its ops against: a cursor, a table
/// name constant, and per-row values computed from the cursor, each of
/// the type its column takes (a `bigint` key is an `i64`).
const PROGRAM: &str = "input row: u64\n\
                       extern table: str = \"nmbrs_pg_live\"\n\
                       id := to_i64(row + 1)\n\
                       name := format_u64(row, 10)\n\
                       score := to_f64(row) * 0.5\n";

fn params(extra: &[(&str, &str)]) -> HashMap<String, String> {
    let port = std::env::var("NMBRS_PG_TEST_PORT")
        .unwrap_or_else(|_| panic!("NMBRS_PG_TEST_PORT is not set; this test {NEEDS}"));
    let mut p: HashMap<String, String> = [
        (
            "host",
            std::env::var("NMBRS_PG_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
        ),
        ("port", port),
        (
            "username",
            std::env::var("NMBRS_PG_TEST_USER").unwrap_or_else(|_| "postgres".into()),
        ),
        (
            "dbname",
            std::env::var("NMBRS_PG_TEST_DB").unwrap_or_else(|_| "postgres".into()),
        ),
        ("connections", "2".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    if let Ok(path) = std::env::var("NMBRS_PG_TEST_PASSWORD_FILE") {
        p.insert("password_file".into(), path);
    }
    for (k, v) in extra {
        p.insert(k.to_string(), v.to_string());
    }
    p
}

async fn adapter(extra: &[(&str, &str)]) -> PgAdapter {
    PgAdapter::connect(PgConfig::from_params(&params(extra)).expect("config"))
        .await
        .expect("connects")
}

fn op(name: &str, fields: &[(&str, serde_json::Value)]) -> ParsedOp {
    let mut template = ParsedOp::simple(name, "");
    template.op.remove("stmt");
    for (k, v) in fields {
        template.op.insert(k.to_string(), v.clone());
    }
    template
}

fn kernel() -> Arc<dyn nmbrs_runtime::adapter::Kernel> {
    Arc::new(polydat::dsl::compile_interpreter(PROGRAM, &Default::default()).expect("compiles"))
}

/// Run `dispenser` at `cycle` over a fresh kernel of [`PROGRAM`].
async fn run(
    dispenser: &dyn OpDispenser,
    cycle: u64,
    run_len: usize,
) -> Result<OpResult, ExecutionError> {
    let mut k = polydat::dsl::compile_interpreter(PROGRAM, &Default::default()).expect("compiles");
    let wires = nmbrs_runtime::wires::CycleWires::new(&mut k);
    nmbrs_runtime::wires::WireSource::advance(&wires, cycle);
    let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
    let fields = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
    let mut ctx = ExecCtx::with_wires(&fields, &pulls, &wires);
    ctx.run_len = run_len;
    dispenser.execute(cycle, &ctx).await
}

fn body(result: &OpResult) -> &PgResultBody {
    result
        .body
        .as_ref()
        .expect("a pg op always returns a body")
        .as_any()
        .downcast_ref::<PgResultBody>()
        .expect("a PgResultBody")
}

async fn simple(adapter: &PgAdapter, sql: &str) -> OpResult {
    let d = adapter
        .map_op(&op("sql", &[("simple", sql.into())]), kernel())
        .await
        .expect("maps");
    run(&*d, 0, 1).await.expect("runs")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)"]
async fn live_copy_loads_rows_that_prepared_and_simple_read_back() {
    let a = adapter(&[]).await;
    simple(&a, "DROP TABLE IF EXISTS nmbrs_pg_live").await;
    simple(
        &a,
        "CREATE TABLE nmbrs_pg_live (id bigint PRIMARY KEY, name text, score double precision)",
    )
    .await;

    // COPY: 25 rows in batches of 10, the last one short.
    let mut copy = op(
        "load",
        &[("copy", "COPY {table} (id, name, score) FROM STDIN".into())],
    );
    copy.params.insert("batch".into(), 10.into());
    let d = a.map_op(&copy, kernel()).await.expect("copy maps");
    assert_eq!(d.rows_per_op(), 10);
    for (cycle, len) in [(0, 10), (10, 10), (20, 5)] {
        let r = run(&*d, cycle, len).await.expect("copy runs");
        assert_eq!(body(&r).affected, len as u64);
    }

    // Prepared: a per-cycle key, a phase constant table name.
    let d = a
        .map_op(
            &op(
                "read",
                &[(
                    "prepared",
                    "SELECT id, name, score FROM {table} WHERE id = {id}".into(),
                )],
            ),
            kernel(),
        )
        .await
        .expect("prepared maps");
    let r = run(&*d, 6, 1).await.expect("prepared runs");
    assert_eq!(
        body(&r).rows,
        vec![vec![
            serde_json::json!(7),
            serde_json::json!("6"),
            serde_json::json!(3.0)
        ]]
    );

    // Simple: cells are the server's text.
    let r = simple(&a, "SELECT count(*), sum(id) FROM nmbrs_pg_live").await;
    assert_eq!(
        body(&r).rows,
        vec![vec![serde_json::json!("25"), serde_json::json!("325")]]
    );

    simple(&a, "DROP TABLE nmbrs_pg_live").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)"]
async fn live_copy_through_the_extended_protocol_loads_rows() {
    let a = adapter(&[("copy_protocol", "extended")]).await;
    simple(&a, "DROP TABLE IF EXISTS nmbrs_pg_xcopy").await;
    simple(
        &a,
        "CREATE TABLE nmbrs_pg_xcopy (id bigint PRIMARY KEY, name text, score double precision)",
    )
    .await;
    let mut copy = op(
        "load",
        &[(
            "copy",
            "COPY nmbrs_pg_xcopy (id, name, score) FROM STDIN".into(),
        )],
    );
    copy.params.insert("batch".into(), 10.into());
    let d = a.map_op(&copy, kernel()).await.expect("copy maps");
    for (cycle, len) in [(0, 10), (10, 5)] {
        let r = run(&*d, cycle, len).await.expect("copy runs");
        assert_eq!(body(&r).affected, len as u64);
    }
    let r = simple(&a, "SELECT count(*) FROM nmbrs_pg_xcopy").await;
    assert_eq!(body(&r).rows, vec![vec![serde_json::json!("15")]]);
    simple(&a, "DROP TABLE nmbrs_pg_xcopy").await;
}

/// Per-cycle strings for a timestamp and a numeric parameter: at row 0,
/// 2024-02-29 01:02:03.5 UTC in ISO 8601 and `12`.
const TYPES_PROGRAM: &str = "input row: u64\n\
                             when := to_timestamp(row + 1709168523500)\n\
                             money := format_u64(row + 12, 10)\n";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)"]
async fn live_long_tail_types_bind_as_text_and_decode_from_binary() {
    let a = adapter(&[]).await;
    simple(&a, "DROP TABLE IF EXISTS nmbrs_pg_types").await;
    simple(
        &a,
        "CREATE TABLE nmbrs_pg_types (id bigint PRIMARY KEY, at timestamp, amount numeric(10,2))",
    )
    .await;
    // A timestamp and a numeric parameter are sent as text.
    let d = a
        .map_op(
            &op(
                "write",
                &[(
                    "prepared",
                    "INSERT INTO nmbrs_pg_types (id, at, amount) VALUES (1, {when}, {money})"
                        .into(),
                )],
            ),
            Arc::new(
                polydat::dsl::compile_interpreter(TYPES_PROGRAM, &Default::default())
                    .expect("compiles"),
            ),
        )
        .await
        .expect("maps");
    let mut k =
        polydat::dsl::compile_interpreter(TYPES_PROGRAM, &Default::default()).expect("compiles");
    let wires = nmbrs_runtime::wires::CycleWires::new(&mut k);
    let pulls = nmbrs_runtime::fixture::ResolvedPulls::empty();
    let fields = nmbrs_runtime::adapter::ResolvedFields::new(Vec::new(), Vec::new());
    let ctx = ExecCtx::with_wires(&fields, &pulls, &wires);
    d.execute(0, &ctx).await.expect("writes");

    // Both decode from the binary format: numeric exactly, the
    // timestamp from the 2000 epoch.
    let d = a
        .map_op(
            &op(
                "typed",
                &[(
                    "prepared",
                    "SELECT at, amount, sum(amount) OVER () AS total FROM nmbrs_pg_types \
                     WHERE id = 1"
                        .into(),
                )],
            ),
            kernel(),
        )
        .await
        .expect("maps");
    let r = run(&*d, 0, 1).await.expect("runs");
    assert_eq!(
        body(&r).rows,
        vec![vec![
            serde_json::json!("2024-02-29 01:02:03.5"),
            serde_json::json!("12.00"),
            serde_json::json!("12.00"),
        ]]
    );
    simple(&a, "DROP TABLE nmbrs_pg_types").await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)"]
async fn live_a_wire_of_the_wrong_type_is_refused_at_construction() {
    let a = adapter(&[]).await;
    // `name` is a str; an integer parameter takes no str.
    let err = a
        .map_op(
            &op("bad", &[("prepared", "SELECT {name}::int + 1".into())]),
            kernel(),
        )
        .await
        .err()
        .expect("refused");
    assert!(err.contains("op 'bad'"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a PostgreSQL server: set NMBRS_PG_TEST_PORT (SRD-124 §7)"]
async fn live_a_server_error_and_a_timeout_are_named_and_recorded() {
    let dir = std::env::temp_dir().join(format!("nmbrs-pg-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("results.jsonl");
    let a = adapter(&[("results_file", file.to_str().unwrap())]).await;

    let d = a
        .map_op(
            &op(
                "missing",
                &[("simple", "SELECT * FROM no_such_table_nmbrs".into())],
            ),
            kernel(),
        )
        .await
        .expect("maps");
    let err = run(&*d, 0, 1).await.expect_err("fails");
    assert_eq!(err.error().error_name, "SqlState42P01");

    let d = a
        .map_op(
            &op(
                "slow",
                &[
                    ("simple", "SELECT pg_sleep(5)".into()),
                    ("request_timeout", "200ms".into()),
                ],
            ),
            kernel(),
        )
        .await
        .expect("maps");
    let started = std::time::Instant::now();
    let err = run(&*d, 0, 1).await.expect_err("times out");
    assert_eq!(err.error().error_name, "Timeout", "{err}");
    assert!(err.error().message.contains("asked to cancel"), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));

    // The cancelled connection serves the next op. How soon it does is
    // the server's: one that ignores a cancel request finishes the
    // statement first.
    let d = a
        .map_op(
            &op(
                "after",
                &[
                    ("simple", "SELECT 1 AS one".into()),
                    ("record_rows", true.into()),
                ],
            ),
            kernel(),
        )
        .await
        .expect("maps");
    let started = std::time::Instant::now();
    for _ in 0..2 {
        run(&*d, 0, 1).await.expect("runs after a cancel");
    }
    eprintln!(
        "the two ops after the cancelled statement took {} ms",
        started.elapsed().as_millis()
    );
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let names: Vec<&str> = lines.iter().map(|l| l["op"].as_str().unwrap()).collect();
    assert_eq!(names, ["missing", "slow", "after", "after"]);
    assert_eq!(lines[0]["error_name"], "SqlState42P01");
    assert_eq!(lines[1]["error_name"], "Timeout");
    assert_eq!(lines[2]["data"], serde_json::json!([["1"]]));
    std::fs::remove_dir_all(&dir).unwrap();
}
