//! The outbound client against a real receiver on a local address: the
//! deny list, the host list, no redirects, the body limit.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use bembel_outbound::{Limits, Outbound, OutboundError, Policy, Request};
use http::Method;

async fn receiver() -> SocketAddr {
    let app = Router::new()
        .route("/ok", post(|| async { (StatusCode::NO_CONTENT, "") }))
        .route(
            "/redirect",
            get(|| async { Redirect::temporary("http://127.0.0.1:9/") }),
        )
        .route("/big", get(|| async { "x".repeat(4096).into_response() }))
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                "late"
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn limits() -> Limits<'static> {
    Limits::new("test", Duration::from_secs(2), 1024)
}

fn request(method: Method, url: String) -> Request {
    Request::new(method, url.parse().unwrap())
}

#[tokio::test]
async fn the_default_policy_denies_loopback_by_name_and_by_literal() {
    let addr = receiver().await;
    let client = Outbound::new(Policy::default(), None);
    for url in [
        format!("https://127.0.0.1:{}/ok", addr.port()),
        format!("https://[::1]:{}/ok", addr.port()),
        format!("https://[::ffff:127.0.0.1]:{}/ok", addr.port()),
        format!("https://localhost:{}/ok", addr.port()),
        "https://169.254.169.254/latest/meta-data/".to_owned(),
        "https://0.0.0.0/".to_owned(),
    ] {
        let answer = client
            .send(request(Method::POST, url.clone()), limits())
            .await;
        assert!(
            matches!(answer, Err(OutboundError::Denied(_))),
            "{url}: {answer:?}"
        );
    }
}

#[tokio::test]
async fn a_permitted_receiver_answers() {
    let addr = receiver().await;
    let client = Outbound::new(
        Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]),
        None,
    );
    let url = format!("http://127.0.0.1:{}/ok", addr.port());
    let answer = client
        .send(request(Method::POST, url), limits())
        .await
        .expect("an answer");
    assert_eq!(answer.status, 204);
    assert!(answer.is_success());
}

#[tokio::test]
async fn the_client_follows_no_redirect() {
    let addr = receiver().await;
    let client = Outbound::new(
        Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]),
        None,
    );
    let url = format!("http://127.0.0.1:{}/redirect", addr.port());
    let answer = client
        .send(request(Method::GET, url), limits())
        .await
        .expect("an answer");
    assert_eq!(answer.status, 307);
    assert!(!answer.is_success());
}

#[tokio::test]
async fn the_body_and_the_time_have_limits() {
    let addr = receiver().await;
    let client = Outbound::new(
        Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]),
        None,
    );
    let big = format!("http://127.0.0.1:{}/big", addr.port());
    let answer = client.send(request(Method::GET, big), limits()).await;
    assert_eq!(answer.unwrap_err(), OutboundError::TooLarge(1024));
    let slow = format!("http://127.0.0.1:{}/slow", addr.port());
    let quick = Limits::new("test", Duration::from_millis(300), 1024);
    let answer = client.send(request(Method::GET, slow), quick).await;
    assert_eq!(answer.unwrap_err(), OutboundError::Timeout);
}

#[tokio::test]
async fn the_host_list_and_the_database_are_checked() {
    let addr = receiver().await;
    let permit = Policy::default().permit_for_tests(["127.0.0.0/8".parse().unwrap()]);
    let hosts = ["git.example.org".to_owned()];
    let client = Outbound::new(permit.clone(), None);
    let url = format!("http://127.0.0.1:{}/ok", addr.port());
    let answer = client
        .send(request(Method::POST, url.clone()), limits().hosts(&hosts))
        .await;
    assert!(
        matches!(answer, Err(OutboundError::Denied(_))),
        "{answer:?}"
    );

    // The test policy lets loopback through, but not the database host.
    let client = Outbound::new(permit, Some(("localhost".into(), 5432)));
    let answer = client.send(request(Method::POST, url), limits()).await;
    assert!(
        matches!(answer, Err(OutboundError::Denied(_))),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_name_with_one_denied_address_is_denied() {
    // `localhost` resolves to loopback only; with a permit for another
    // net the resolver still denies it.
    let addr = receiver().await;
    let client = Outbound::new(
        Policy::default().permit_for_tests(["10.255.0.0/16".parse().unwrap()]),
        None,
    );
    let url = format!("http://localhost:{}/ok", addr.port());
    let answer = client.send(request(Method::POST, url), limits()).await;
    let Err(OutboundError::Denied(reason)) = answer else {
        panic!("{answer:?}");
    };
    assert!(reason.contains("localhost"), "{reason}");
}
