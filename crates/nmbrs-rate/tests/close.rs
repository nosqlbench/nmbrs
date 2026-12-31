// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Closing a rate limiter releases what waits on it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use nmbrs_rate::{RateLimiter, RateSpec};

/// One permit an hour: the second caller would wait an hour for its
/// turn. Closing releases it at once with no permit, and admits no
/// later caller.
#[tokio::test(flavor = "multi_thread")]
async fn closing_releases_a_waiter_without_a_permit() {
    let limiter = Arc::new(RateLimiter::start(RateSpec::new(1.0 / 3600.0)));
    assert!(
        limiter.acquire().await.is_some(),
        "the limiter starts with one op's worth of permits"
    );

    let waiting = tokio::spawn({
        let limiter = Arc::clone(&limiter);
        async move { limiter.acquire().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!waiting.is_finished(), "the second caller waits its turn");

    let closed_at = Instant::now();
    limiter.close();
    let released = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("a closed limiter releases its waiter")
        .expect("the waiter did not panic");
    assert_eq!(released, None, "released with no permit");
    assert!(closed_at.elapsed() < Duration::from_secs(5));

    assert_eq!(limiter.acquire().await, None, "nothing is admitted after");
    limiter.close();
    assert_eq!(
        limiter.acquire().await,
        None,
        "closing twice is closing once"
    );
}
