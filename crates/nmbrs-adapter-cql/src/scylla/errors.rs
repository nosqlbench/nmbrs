// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Which of this driver's execution errors a retry may clear.
//!
//! The driver reports an error as a typed value, so the class is read
//! from the type. Its text is not consulted: the server's write
//! timeout renders as "Operation timed out", which no pattern written
//! for another driver's wording matches.

use scylla::errors::{DbError, ExecutionError, RequestAttemptError};

/// Whether `error` is a transient condition: a request or coordinator
/// timeout, an overloaded or bootstrapping node, a rate limit, or too
/// few live replicas.
///
/// These are the classes [`crate::common::cql_error_is_retryable`]
/// names for the other engine. Everything else (a syntax error, an
/// invalid query, an authentication failure, a read or write the
/// replicas failed outright) is permanent, and retrying it only spends
/// the op's `tries` budget before the same failure.
///
/// An op is retried only when this holds and its statement is also
/// safe to repeat ([`crate::common::cql_statement_retry_safe`]).
pub(super) fn is_transient(error: &ExecutionError) -> bool {
    match error {
        ExecutionError::RequestTimeout(_) => true,
        ExecutionError::LastAttemptError(RequestAttemptError::DbError(db, _)) => matches!(
            db,
            DbError::Unavailable { .. }
                | DbError::Overloaded
                | DbError::IsBootstrapping
                | DbError::ReadTimeout { .. }
                | DbError::WriteTimeout { .. }
                | DbError::RateLimitReached { .. }
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scylla::errors::WriteType;
    use scylla::statement::Consistency;

    fn from_database(error: DbError) -> ExecutionError {
        ExecutionError::LastAttemptError(RequestAttemptError::DbError(
            error,
            "Operation timed out - received only 0 responses.".into(),
        ))
    }

    /// The server's write timeout is transient. Its rendered text holds
    /// neither `TIMEOUT` nor `TIMED_OUT`, which is how a classifier
    /// reading text let every such batch fail without a retry.
    #[test]
    fn a_server_write_timeout_is_transient() {
        let error = from_database(DbError::WriteTimeout {
            consistency: Consistency::LocalOne,
            received: 0,
            required: 1,
            write_type: WriteType::UnloggedBatch,
        });
        assert!(is_transient(&error));
        let text = error.to_string().to_ascii_uppercase();
        assert!(
            !text.contains("TIMEOUT") && !text.contains("TIMED_OUT"),
            "{text}"
        );
    }

    #[test]
    fn timeouts_overload_and_unavailability_are_transient() {
        assert!(is_transient(&ExecutionError::RequestTimeout(
            std::time::Duration::from_secs(12)
        )));
        assert!(is_transient(&from_database(DbError::Overloaded)));
        assert!(is_transient(&from_database(DbError::Unavailable {
            consistency: Consistency::LocalOne,
            required: 1,
            alive: 0,
        })));
        assert!(is_transient(&from_database(DbError::ReadTimeout {
            consistency: Consistency::LocalOne,
            received: 0,
            required: 1,
            data_present: false,
        })));
    }

    #[test]
    fn a_statement_the_target_rejects_is_permanent() {
        assert!(!is_transient(&from_database(DbError::SyntaxError)));
        assert!(!is_transient(&from_database(DbError::Invalid)));
        assert!(!is_transient(&from_database(DbError::Unauthorized)));
        assert!(!is_transient(&ExecutionError::EmptyPlan));
    }
}
