// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The store as a catalog: its families, label keys and values,
//! series and exemplars.

use super::*;

impl MetricCatalog for SqliteDataSource {
    fn metric_families(&self) -> Result<Vec<MetricFamilyMeta>, DataSourceError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;
        let mut stmt = conn
            .prepare("SELECT name, type, unit, help FROM metric_family ORDER BY name")
            .map_err(|e| DataSourceError::new(format!("prepare families: {e}")))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(|e| DataSourceError::new(format!("query families: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            let (name, ty_str, unit, help) =
                row.map_err(|e| DataSourceError::new(format!("decode family row: {e}")))?;
            out.push(MetricFamilyMeta {
                name,
                ty: MetricType::parse(&ty_str),
                unit,
                help,
            });
        }
        Ok(out)
    }

    fn label_keys(&self, family_filter: Option<&str>) -> Result<Vec<String>, DataSourceError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;
        let mut keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();

        // `__name__` lives in `instance_label` for matcher
        // uniformity (so `{__name__="x"}` works the same way
        // as any other label filter), but the catalog's
        // `label_keys()` enumerates dimensional labels — the
        // metric family name surfaces through
        // `metric_families()` instead.
        let sql = match family_filter {
            Some(_) => {
                "SELECT DISTINCT il.key \
                 FROM instance_label il \
                 JOIN metric_instance mi ON mi.id = il.instance_id \
                 JOIN metric_family mf ON mf.id = mi.family_id \
                 WHERE mf.name = ?1 AND il.key != '__name__' \
                 ORDER BY il.key"
            }
            None => {
                "SELECT DISTINCT key FROM instance_label \
                 WHERE key != '__name__' \
                 ORDER BY key"
            }
        };

        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| DataSourceError::new(format!("prepare label_keys: {e}")))?;
        let mut rows: Box<dyn Iterator<Item = rusqlite::Result<String>>> = match family_filter {
            Some(name) => Box::new(
                stmt.query_map([name], |r| r.get::<_, String>(0))
                    .map_err(|e| DataSourceError::new(format!("query label_keys: {e}")))?
                    .collect::<Vec<_>>()
                    .into_iter(),
            ),
            None => Box::new(
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .map_err(|e| DataSourceError::new(format!("query label_keys: {e}")))?
                    .collect::<Vec<_>>()
                    .into_iter(),
            ),
        };
        for row in &mut rows {
            let k = row.map_err(|e| DataSourceError::new(format!("decode label_key: {e}")))?;
            keys.insert(k);
        }
        Ok(keys.into_iter().collect())
    }

    fn label_values(
        &self,
        key: &str,
        family_filter: Option<&str>,
    ) -> Result<Vec<String>, DataSourceError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;
        let sql = match family_filter {
            Some(_) => {
                "SELECT DISTINCT il.value \
                 FROM instance_label il \
                 JOIN metric_instance mi ON mi.id = il.instance_id \
                 JOIN metric_family mf ON mf.id = mi.family_id \
                 WHERE il.key = ?1 AND mf.name = ?2 \
                 ORDER BY il.value"
            }
            None => {
                "SELECT DISTINCT value FROM instance_label \
                 WHERE key = ?1 \
                 ORDER BY value"
            }
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| DataSourceError::new(format!("prepare label_values: {e}")))?;
        let mut out = Vec::new();
        let rows: Vec<rusqlite::Result<String>> = match family_filter {
            Some(name) => stmt
                .query_map([key, name], |r| r.get::<_, String>(0))
                .map_err(|e| DataSourceError::new(format!("query label_values: {e}")))?
                .collect(),
            None => stmt
                .query_map([key], |r| r.get::<_, String>(0))
                .map_err(|e| DataSourceError::new(format!("query label_values: {e}")))?
                .collect(),
        };
        for row in rows {
            out.push(row.map_err(|e| DataSourceError::new(format!("decode value: {e}")))?);
        }
        Ok(out)
    }

    fn series(&self, matchers: &[Matcher]) -> Result<Vec<LabelSet>, DataSourceError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;

        // `__name__` matcher restricts to a single family;
        // bare-Eq is supported, regex / Ne is not (same
        // restriction as `fetch`).
        let name_matcher = matchers.iter().find(|m| m.label == "__name__");
        let resolved = match name_matcher.map(|m| m.op) {
            Some(MatcherOp::Eq) => resolve_family(&conn, &name_matcher.unwrap().value)?,
            Some(_) => {
                return Err(DataSourceError::new(
                    "non-Eq match on __name__ not supported by sqlite catalog yet",
                ));
            }
            None => None,
        };

        let other_matchers: Vec<&Matcher> =
            matchers.iter().filter(|m| m.label != "__name__").collect();

        // The labels are bound after the family, when there is one.
        let label_filter =
            instance_label_filter_clause(&other_matchers, 1 + usize::from(resolved.is_some()))?;

        let sql_with_family = format!(
            "SELECT mi.id FROM metric_instance mi \
             WHERE mi.family_id = ?1 \
             {label_filter} \
             ORDER BY mi.id"
        );
        let sql_no_family = format!(
            "SELECT mi.id FROM metric_instance mi \
             WHERE 1=1 \
             {label_filter} \
             ORDER BY mi.id"
        );
        let sql = if resolved.is_some() {
            sql_with_family
        } else {
            sql_no_family
        };

        let mut params: Vec<Value> = Vec::new();
        if let Some(r) = &resolved {
            params.push(Value::Integer(r.family_id));
        }
        for m in &other_matchers {
            params.push(Value::Text(m.label.clone()));
            params.push(Value::Text(m.value.clone()));
        }

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DataSourceError::new(format!("prepare series: {e}")))?;
        let rows = stmt
            .query_map(params_from_iter(params.iter()), |r| r.get::<_, i64>(0))
            .map_err(|e| DataSourceError::new(format!("query series: {e}")))?;

        let mut out = Vec::new();
        for row in rows {
            let instance_id =
                row.map_err(|e| DataSourceError::new(format!("decode series row: {e}")))?;
            // `__name__` is just another row in instance_label
            // (the writer stores it canonically); pull labels
            // sorted, then promote `__name__` to first
            // position so the trait's caller sees the
            // OpenMetrics convention up front.
            let mut labels = materialize_instance_labels(&conn, instance_id)?;
            if let Some(pos) = labels.iter().position(|(k, _)| k == "__name__")
                && pos != 0
            {
                let pair = labels.remove(pos);
                labels.insert(0, pair);
            }
            out.push(labels);
        }
        Ok(out)
    }

    fn exemplars(
        &self,
        matchers: &[Matcher],
        time_range: Option<(i64, i64)>,
    ) -> Result<Vec<ExemplarPoint>, DataSourceError> {
        // Translate matchers into the same instance-id
        // selection `series` uses, then JOIN onto exemplar
        // rows on the (instance_id, sample_timestamp_ms)
        // pair-key.
        let conn = self
            .conn
            .lock()
            .map_err(|_| DataSourceError::new("sqlite mutex poisoned"))?;

        let name_matcher = matchers.iter().find(|m| m.label == "__name__");
        let resolved = match name_matcher.map(|m| m.op) {
            Some(MatcherOp::Eq) => resolve_family(&conn, &name_matcher.unwrap().value)?,
            Some(_) => {
                return Err(DataSourceError::new(
                    "non-Eq match on __name__ not supported by sqlite catalog yet",
                ));
            }
            None => None,
        };
        let other_matchers: Vec<&Matcher> =
            matchers.iter().filter(|m| m.label != "__name__").collect();
        // The labels are bound after the time range, and after the
        // family when there is one.
        let label_filter =
            instance_label_filter_clause(&other_matchers, 3 + usize::from(resolved.is_some()))?;

        let (start_ms, end_ms) = time_range.unwrap_or((i64::MIN, i64::MAX));

        let sql_with_family = format!(
            "SELECT mi.id, \
                    e.sample_timestamp_ms, e.value, \
                    e.timestamp_ms, e.labels_spec \
             FROM exemplar e \
             JOIN metric_instance mi ON mi.id = e.instance_id \
             WHERE mi.family_id = ?1 \
               AND e.sample_timestamp_ms >= ?2 \
               AND e.sample_timestamp_ms <= ?3 \
               {label_filter} \
             ORDER BY e.sample_timestamp_ms"
        );
        let sql_no_family = format!(
            "SELECT mi.id, \
                    e.sample_timestamp_ms, e.value, \
                    e.timestamp_ms, e.labels_spec \
             FROM exemplar e \
             JOIN metric_instance mi ON mi.id = e.instance_id \
             WHERE e.sample_timestamp_ms >= ?1 \
               AND e.sample_timestamp_ms <= ?2 \
               {label_filter} \
             ORDER BY e.sample_timestamp_ms"
        );

        let mut params: Vec<Value> = Vec::new();
        let sql = match &resolved {
            Some(r) => {
                params.push(Value::Integer(r.family_id));
                params.push(Value::Integer(start_ms));
                params.push(Value::Integer(end_ms));
                sql_with_family
            }
            None => {
                params.push(Value::Integer(start_ms));
                params.push(Value::Integer(end_ms));
                sql_no_family
            }
        };
        for m in &other_matchers {
            params.push(Value::Text(m.label.clone()));
            params.push(Value::Text(m.value.clone()));
        }

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DataSourceError::new(format!("prepare exemplars: {e}")))?;
        let rows = stmt
            .query_map(params_from_iter(params.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,         // instance_id
                    r.get::<_, i64>(1)?,         // sample_timestamp_ms
                    r.get::<_, f64>(2)?,         // value
                    r.get::<_, Option<i64>>(3)?, // timestamp_ms
                    r.get::<_, String>(4)?,      // labels_spec
                ))
            })
            .map_err(|e| DataSourceError::new(format!("query exemplars: {e}")))?;

        let mut out = Vec::new();
        for row in rows {
            let (instance_id, sample_ts, value, ts, labels_spec) =
                row.map_err(|e| DataSourceError::new(format!("decode exemplar: {e}")))?;
            let mut series = materialize_instance_labels(&conn, instance_id)?;
            if let Some(pos) = series.iter().position(|(k, _)| k == "__name__")
                && pos != 0
            {
                let pair = series.remove(pos);
                series.insert(0, pair);
            }
            let labels = parse_labels_spec(&labels_spec);
            out.push(ExemplarPoint {
                series,
                sample_timestamp_ms: sample_ts,
                value,
                timestamp_ms: ts,
                labels,
            });
        }
        Ok(out)
    }
}
