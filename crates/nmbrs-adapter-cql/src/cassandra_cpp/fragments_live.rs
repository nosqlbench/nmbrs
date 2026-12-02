// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A record with collection fields bound through this driver to a
//! live node (SRD-115 §7 V-12). Ignored by default: it needs a CQL
//! node on `127.0.0.1:9042`.
//!
//! ```text
//! cargo nextest run -p nmbrs-adapter-cql --features engine-cassandra-cpp \
//!     --run-ignored only live
//! ```
//!
//! No dataset this crate is tested against has a collection field, so
//! this is where the driver-side half is shown to work: the types the
//! cluster reports are accepted, and what is written reads back.

use cassandra_cpp as cass;

use super::fragments::{CassSink, accepts};
use crate::common::fragment_collections::testing;
use crate::common::fragment_plan::bind_record;

const KEYSPACE: &str = "nmbrs_live_test";
const TABLE: &str = "nmbrs_live_test.collections_cassandra_cpp";

#[test]
#[ignore = "needs a CQL node on 127.0.0.1:9042"]
fn live_a_record_with_collections_is_written_and_read_back() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let mut cluster = cass::Cluster::default();
        cluster
            .set_contact_points("127.0.0.1")
            .expect("contact points");
        let session = cluster.connect().await.expect("connect");
        for ddl in [
            format!(
                "CREATE KEYSPACE IF NOT EXISTS {KEYSPACE} WITH replication = \
                 {{'class': 'SimpleStrategy', 'replication_factor': 1}}"
            ),
            format!("DROP TABLE IF EXISTS {TABLE}"),
            format!("CREATE TABLE {TABLE} ({})", testing::COLUMNS),
        ] {
            session.execute(ddl).await.expect("ddl");
        }

        let (bytes, columns, binder) = testing::record("cassandra-cpp");
        let prepared = session
            .prepare(format!(
                "INSERT INTO {TABLE} (id, tags, years, scores, prices) VALUES (?, ?, ?, ?, ?)"
            ))
            .await
            .expect("prepare");
        for (position, column) in columns.iter().enumerate() {
            let declared = prepared.parameter_data_type(position);
            assert!(
                accepts(&declared, *column),
                "parameter {position} is declared {:?} of {:?}, bound as {}",
                super::get_const_data_type_value_type(&declared),
                (0..2)
                    .map(|i| super::get_const_data_type_sub_value_type(&declared, i))
                    .collect::<Vec<_>>(),
                column.name()
            );
        }

        let mut statement = prepared.bind();
        let binders: Vec<Option<super::BinderFn>> = columns.iter().map(|_| None).collect();
        let mut sink = CassSink {
            statement: &mut statement,
            binders: &binders,
        };
        bind_record(&columns, &binder, &bytes, 0, &mut sink).expect("bind");
        statement.execute().await.expect("insert");

        let result = session
            .execute(format!(
                "SELECT JSON * FROM {TABLE} WHERE id = 'cassandra-cpp'"
            ))
            .await
            .expect("select");
        let json = result
            .first_row()
            .expect("one row")
            .get_column(0)
            .and_then(|column| column.get_string())
            .expect("the json column");
        for part in testing::JSON_PARTS {
            assert!(json.contains(part), "{part} missing from {json}");
        }
    });
}
