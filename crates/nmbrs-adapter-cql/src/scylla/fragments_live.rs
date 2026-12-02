// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A record with collection fields bound through this driver to a
//! live node (SRD-115 §7 V-12). Ignored by default: it needs a CQL
//! node on `127.0.0.1:9042`.
//!
//! ```text
//! cargo nextest run -p nmbrs-adapter-cql --run-ignored only live
//! ```
//!
//! No dataset this crate is tested against has a collection field, so
//! this is where the driver-side half is shown to work: the types the
//! cluster reports are accepted, and what is written reads back.

use scylla::client::session_builder::SessionBuilder;

use super::fragments::{RowSink, Slot, accepts, cells};
use crate::common::fragment_collections::testing;
use crate::common::fragment_plan::bind_record;

const KEYSPACE: &str = "nmbrs_live_test";
const TABLE: &str = "nmbrs_live_test.collections_scylla";

#[test]
#[ignore = "needs a CQL node on 127.0.0.1:9042"]
fn live_a_record_with_collections_is_written_and_read_back() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let session = SessionBuilder::new()
            .known_node("127.0.0.1:9042")
            .build()
            .await
            .expect("connect");
        for ddl in [
            format!(
                "CREATE KEYSPACE IF NOT EXISTS {KEYSPACE} WITH replication = \
                 {{'class': 'SimpleStrategy', 'replication_factor': 1}}"
            ),
            format!("DROP TABLE IF EXISTS {TABLE}"),
            format!("CREATE TABLE {TABLE} ({})", testing::COLUMNS),
        ] {
            session.query_unpaged(ddl, ()).await.expect("ddl");
        }

        let (bytes, columns, binder) = testing::record("scylla");
        let prepared = session
            .prepare(format!(
                "INSERT INTO {TABLE} (id, tags, years, scores, prices) VALUES (?, ?, ?, ?, ?)"
            ))
            .await
            .expect("prepare");
        let specs = prepared.get_variable_col_specs();
        for (spec, column) in specs.iter().zip(&columns) {
            assert!(
                accepts(spec.typ(), *column),
                "{} is declared {:?}, bound as {}",
                spec.name(),
                spec.typ(),
                column.name()
            );
        }

        let mut sink = RowSink {
            slots: (0..columns.len()).map(|_| Slot::Null).collect(),
            columns: specs.as_slice(),
        };
        bind_record(&columns, &binder, &bytes, 0, &mut sink).expect("bind");
        let row = cells(&sink.slots, specs.as_slice()).expect("cells");
        session
            .execute_unpaged(&prepared, row)
            .await
            .expect("insert");

        let (json,): (String,) = session
            .query_unpaged(
                format!("SELECT JSON * FROM {TABLE} WHERE id = 'scylla'"),
                (),
            )
            .await
            .expect("select")
            .into_rows_result()
            .expect("rows")
            .single_row()
            .expect("one row");
        for part in testing::JSON_PARTS {
            assert!(json.contains(part), "{part} missing from {json}");
        }
    });
}
