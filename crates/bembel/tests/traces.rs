//! OpenTelemetry traces of `bembel server`: the call spans go over
//! OTLP/HTTP to `tracing.otlp_endpoint`, as children of the
//! `traceparent` of the call, and carry no subject.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::routing::post;
use bembel_testkit::oidc::{CLIENT_SECRET, FakeIssuer};
use sqlx::PgPool;

const BEMBEL: &str = env!("CARGO_BIN_EXE_bembel");

fn free_port() -> u16 {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    socket.local_addr().expect("address").port()
}

/// A fake OTLP/HTTP collector: it keeps the body of each export.
async fn collector() -> (String, Arc<Mutex<Vec<Bytes>>>) {
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let kept = bodies.clone();
    let app = Router::new().route(
        "/v1/traces",
        post(move |body: Bytes| {
            let kept = kept.clone();
            async move {
                kept.lock().unwrap().push(body);
                ""
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, bodies)
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[sqlx::test(migrator = "bembel_store::MIGRATOR")]
async fn call_spans_go_to_the_otlp_endpoint(pool: PgPool) {
    let issuer = FakeIssuer::start().await;
    let (endpoint, bodies) = collector().await;
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, text: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    };
    let options = pool.connect_options();
    let password = std::env::var("DATABASE_URL")
        .ok()
        .and_then(|u| url::Url::parse(&u).ok())
        .and_then(|u| u.password().map(str::to_owned))
        .unwrap_or_default();
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let mut server = tokio::process::Command::new(BEMBEL)
        .arg("server")
        .env_remove("BEMBEL_CONFIG")
        .envs([
            ("BEMBEL_PUBLIC_URL", url.clone()),
            ("BEMBEL_LISTEN", format!("127.0.0.1:{port}")),
            (
                "BEMBEL_METRICS_LISTEN",
                format!("127.0.0.1:{}", free_port()),
            ),
            ("BEMBEL_DB__HOST", options.get_host().to_owned()),
            ("BEMBEL_DB__PORT", options.get_port().to_string()),
            (
                "BEMBEL_DB__NAME",
                options.get_database().unwrap_or("bembel").to_owned(),
            ),
            ("BEMBEL_DB__SSL_MODE", "disable".to_owned()),
            ("BEMBEL_DB__USER_FILE", file("user", options.get_username())),
            ("BEMBEL_DB__PASSWORD_FILE", file("password", &password)),
            ("BEMBEL_AUTH__ISSUER", issuer.url().to_owned()),
            ("BEMBEL_AUTH__ALLOW_HTTP_ISSUER", "true".to_owned()),
            (
                "BEMBEL_AUTH__CLIENT_SECRET_FILE",
                file("secret", CLIENT_SECRET),
            ),
            (
                "BEMBEL_AUTH__SESSION_KEY_FILE",
                file("session", "a session key for traces"),
            ),
            ("BEMBEL_TRACING__OTLP_ENDPOINT", endpoint),
            // The batch goes out after 100 ms, not after 5 s.
            ("OTEL_BSP_SCHEDULE_DELAY", "100".to_owned()),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("server");

    let client = reqwest::Client::new();
    let mut ready = false;
    for _ in 0..300 {
        if let Ok(answer) = client.get(format!("{url}/readyz")).send().await
            && answer.status().is_success()
        {
            ready = true;
            break;
        }
        assert!(server.try_wait().unwrap().is_none(), "the server ends");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the server is not ready");

    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let answer = client
        .get(format!("{url}/v1/spaces"))
        .header("traceparent", format!("00-{trace}-00f067aa0ba902b7-01"))
        .header("authorization", "Bearer bmb_not-a-token")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 401);

    let trace_bytes: Vec<u8> = (0..16)
        .map(|i| u8::from_str_radix(&trace[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let mut found = None;
    for _ in 0..100 {
        found = bodies
            .lock()
            .unwrap()
            .iter()
            .find(|b| contains(b, &trace_bytes))
            .cloned();
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let body = found.expect("the collector gets the span of the call");
    assert!(contains(&body, b"call"));
    assert!(contains(&body, b"spaces.list"));
    assert!(contains(&body, b"bembel"));
    // The parent span id of the traceparent header.
    assert!(contains(
        &body,
        &[0x00, 0xf0, 0x67, 0xaa, 0x0b, 0xa9, 0x02, 0xb7]
    ));
    assert!(!contains(&body, b"bmb_not-a-token"));
    assert!(!contains(&body, b"subject"));
}
