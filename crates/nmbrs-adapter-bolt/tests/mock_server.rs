// SPDX-License-Identifier: Apache-2.0

//! The client against an in-process Bolt server that follows a script:
//! handshake, HELLO, pipelined RUN + PULL, FAILURE then RESET, and a
//! server that breaks protocol.

use std::time::Duration;

use nmbrs_adapter_bolt::connection::{BoltError, ConnectConfig, Connection};
use nmbrs_adapter_bolt::message::frame;
use nmbrs_adapter_bolt::packstream::PackValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the server answers each request with, by request tag.
#[derive(Clone, Copy)]
enum Script {
    /// RUN succeeds with one field `x`; PULL returns records 1 and 2.
    Rows,
    /// RUN fails with a syntax error; PULL is ignored; RESET succeeds.
    FailRun,
    /// HELLO fails with an authentication error.
    RefuseHello,
    /// The handshake reply names no version.
    RefuseVersion,
    /// RUN is answered with a RECORD, which the protocol forbids.
    Garbage,
}

fn message(tag: u8, fields: Vec<PackValue>) -> Vec<u8> {
    let mut body = Vec::new();
    PackValue::Struct { tag, fields }.encode(&mut body).unwrap();
    let mut out = Vec::new();
    frame(&body, &mut out);
    out
}

fn success(meta: Vec<(&str, PackValue)>) -> Vec<u8> {
    message(
        0x70,
        vec![PackValue::Map(
            meta.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        )],
    )
}

fn failure(code: &str) -> Vec<u8> {
    message(
        0x7F,
        vec![PackValue::Map(vec![
            ("code".into(), PackValue::String(code.into())),
            ("message".into(), PackValue::String("scripted".into())),
        ])],
    )
}

async fn read_request(sock: &mut TcpStream) -> Option<u8> {
    let mut body = Vec::new();
    loop {
        let size = sock.read_u16().await.ok()? as usize;
        if size == 0 {
            break;
        }
        let start = body.len();
        body.resize(start + size, 0);
        sock.read_exact(&mut body[start..]).await.ok()?;
    }
    match PackValue::decode_exact(&body).ok()? {
        PackValue::Struct { tag, .. } => Some(tag),
        _ => None,
    }
}

async fn serve(mut sock: TcpStream, script: Script) {
    let mut hello = [0u8; 20];
    sock.read_exact(&mut hello).await.unwrap();
    assert_eq!(&hello[..4], &[0x60, 0x60, 0xB0, 0x17]);
    let reply = match script {
        Script::RefuseVersion => [0, 0, 0, 0],
        _ => [0, 0, 0, 5],
    };
    sock.write_all(&reply).await.unwrap();
    while let Some(tag) = read_request(&mut sock).await {
        let out = match (tag, script) {
            (0x01, Script::RefuseHello) => failure("Neo.ClientError.Security.Unauthorized"),
            (0x01, _) => success(vec![("server", PackValue::String("mock/1".into()))]),
            (0x10, Script::Rows) => success(vec![(
                "fields",
                PackValue::List(vec![PackValue::String("x".into())]),
            )]),
            (0x10, Script::FailRun) => failure("Neo.ClientError.Statement.SyntaxError"),
            (0x10, Script::Garbage) => message(0x71, vec![PackValue::List(vec![])]),
            (0x3F, Script::Rows) => {
                let mut out = message(0x71, vec![PackValue::List(vec![PackValue::Int(1)])]);
                out.extend(message(
                    0x71,
                    vec![PackValue::List(vec![PackValue::Int(2)])],
                ));
                out.extend(success(vec![]));
                out
            }
            (0x3F, Script::FailRun) => message(0x7E, vec![]),
            (0x0F, _) => success(vec![]),
            (0x02, _) => return,
            _ => return,
        };
        if sock.write_all(&out).await.is_err() {
            return;
        }
    }
}

async fn server(script: Script) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(serve(sock, script));
        }
    });
    port
}

fn config(port: u16) -> ConnectConfig {
    ConnectConfig {
        host: "127.0.0.1".into(),
        port,
        username: Some("u".into()),
        password: Some("p".into()),
        user_agent: "test".into(),
        connect_timeout: Duration::from_secs(5),
    }
}

#[tokio::test]
async fn a_query_streams_every_record() {
    let port = server(Script::Rows).await;
    let mut c = Connection::open(&config(port)).await.unwrap();
    assert_eq!(c.version().to_string(), "5.0");
    let out = c.run("RETURN x", vec![], Some("db")).await.unwrap();
    assert_eq!(out.fields, vec!["x"]);
    assert_eq!(
        out.records,
        vec![vec![PackValue::Int(1)], vec![PackValue::Int(2)]]
    );
    assert!(c.is_reusable());
    // The connection serves a second query.
    assert_eq!(
        c.run("RETURN x", vec![], None).await.unwrap().records.len(),
        2
    );
    c.close().await.unwrap();
}

#[tokio::test]
async fn a_failed_query_is_reset_and_the_connection_reused() {
    let port = server(Script::FailRun).await;
    let mut c = Connection::open(&config(port)).await.unwrap();
    let err = c.run("RETRUN", vec![], None).await.unwrap_err();
    match err {
        BoltError::Server { code, .. } => {
            assert_eq!(code, "Neo.ClientError.Statement.SyntaxError")
        }
        other => panic!("expected a server failure, got {other}"),
    }
    assert!(
        c.is_reusable(),
        "RESET succeeded, so the connection is clean"
    );
    assert!(matches!(
        c.run("RETRUN", vec![], None).await,
        Err(BoltError::Server { .. })
    ));
}

#[tokio::test]
async fn refused_credentials_fail_the_open() {
    let port = server(Script::RefuseHello).await;
    match Connection::open(&config(port)).await {
        Err(BoltError::Auth { code, .. }) => {
            assert_eq!(code, "Neo.ClientError.Security.Unauthorized")
        }
        Err(other) => panic!("expected an authentication failure, got {other}"),
        Ok(_) => panic!("expected an authentication failure, got a connection"),
    }
}

#[tokio::test]
async fn a_server_without_a_common_version_is_refused() {
    let port = server(Script::RefuseVersion).await;
    match Connection::open(&config(port)).await {
        Err(BoltError::Connect(m)) => assert!(m.contains("none of the proposed"), "{m}"),
        Err(other) => panic!("expected a connect failure, got {other}"),
        Ok(_) => panic!("expected a connect failure, got a connection"),
    }
}

#[tokio::test]
async fn a_protocol_violation_retires_the_connection() {
    let port = server(Script::Garbage).await;
    let mut c = Connection::open(&config(port)).await.unwrap();
    assert!(matches!(
        c.run("RETURN 1", vec![], None).await,
        Err(BoltError::Protocol(_))
    ));
    assert!(!c.is_reusable());
}

#[tokio::test]
async fn nothing_listening_is_a_connect_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    assert!(matches!(
        Connection::open(&config(port)).await,
        Err(BoltError::Connect(_))
    ));
}

#[tokio::test]
async fn the_pool_grows_to_concurrency_and_reuses_connections() {
    use nmbrs_adapter_bolt::pool::Pool;
    use std::sync::atomic::Ordering;
    let port = server(Script::Rows).await;
    let pool = Pool::new(config(port), None);
    let a = pool.acquire().await.unwrap();
    let b = pool.acquire().await.unwrap();
    assert_eq!(pool.counters().opened.load(Ordering::Relaxed), 2);
    a.release();
    b.release();
    let mut c = pool.acquire().await.unwrap();
    c.connection().run("RETURN x", vec![], None).await.unwrap();
    c.release();
    assert_eq!(pool.counters().opened.load(Ordering::Relaxed), 2);
    // Dropped without release: discarded, not reused.
    drop(pool.acquire().await.unwrap());
    assert_eq!(pool.counters().discarded.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_capped_pool_makes_the_extra_caller_wait() {
    use nmbrs_adapter_bolt::pool::Pool;
    let port = server(Script::Rows).await;
    let pool = Pool::new(config(port), Some(1));
    let held = pool.acquire().await.unwrap();
    let waiting = tokio::time::timeout(Duration::from_millis(100), pool.acquire()).await;
    assert!(waiting.is_err(), "a second acquire must wait for the first");
    held.release();
    let got = tokio::time::timeout(Duration::from_secs(5), pool.acquire()).await;
    assert!(matches!(got, Ok(Ok(_))));
}
