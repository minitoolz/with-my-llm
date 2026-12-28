//! Launch through the public CLI with controlled upstreams and a long-lived agent.
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};

#[derive(Clone)]
struct Upstream {
    ready: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    token: &'static str,
}
impl Upstream {
    async fn serve(token: &'static str, ready: bool, anthropic: bool) -> (Self, Value) {
        let state = Self {
            ready: Arc::new(AtomicBool::new(ready)),
            calls: Arc::default(),
            token,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = json!({"url":format!("http://{}",listener.local_addr().unwrap()),"protocol":if anthropic {"anthropic"} else {"chat_completions"},"auth":{"type":"bearer","token":token}});
        let route = if anthropic {
            "/v1/messages"
        } else {
            "/v1/chat/completions"
        };
        let app = Router::new()
            .route("/v1/models", get(catalog))
            .route(route, post(inference))
            .with_state(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (state, cfg)
    }
}
async fn catalog(State(s): State<Upstream>, headers: HeaderMap) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {}", s.token));
    if !s.ready.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(json!({"data":[{"id":"org/shared"}]})).into_response()
}
async fn inference(
    State(s): State<Upstream>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(headers["authorization"], format!("Bearer {}", s.token));
    assert_eq!(body["model"], "org/shared");
    s.calls.fetch_add(1, Ordering::SeqCst);
    if body["stream"] == true {
        let partial = Body::from("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n");
        return ([("content-type", "text/event-stream")], partial).into_response();
    }
    let reply = if s.token == "work-token" {
        json!({"model":"org/shared","choices":[{"message":{"role":"assistant","content":"work"},"finish_reason":"stop"}]})
    } else {
        json!({"id":"reply","type":"message","model":"org/shared","role":"assistant","content":[{"type":"text","text":"home"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}})
    };
    Json(reply).into_response()
}

fn launch(dir: &Path, settings: Value) -> Child {
    let config = dir.join("config.json");
    fs::write(&config, settings.to_string()).unwrap();
    let agent = dir.join("claude");
    fs::write(&agent,"#!/bin/sh\nprintf '%s\\n' \"$ANTHROPIC_BASE_URL\" \"$WMLM_API_KEY\" \"$ANTHROPIC_MODEL\" > session.tmp\nmv session.tmp session\nexec sleep 60\n").unwrap();
    fs::set_permissions(&agent, fs::Permissions::from_mode(0o700)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_wmlm"))
        .kill_on_drop(true)
        .current_dir(dir)
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()))
        .args(["claude", "--config"])
        .arg(config)
        .spawn()
        .unwrap()
}
async fn wait_for_catalog(client: &reqwest::Client, url: &str, token: &str, expected: &[&str]) {
    timeout(Duration::from_secs(9), async {
        loop {
            let v: Value = client
                .get(format!("{url}/v1/models"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let ids: Vec<_> = v["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["id"].as_str().unwrap())
                .collect();
            if ids == expected {
                return;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("catalog did not converge");
}

#[tokio::test]
async fn live_catalog_routes_by_qualified_id_without_request_failover() {
    let (home, a) = Upstream::serve("home-token", false, true).await;
    let (work, b) = Upstream::serve("work-token", true, false).await;
    let temp = tempfile::tempdir().unwrap();
    let cfg = json!({"backends":{"a/home%":a,"work":b},"agents":{"claude":{"backend":"a/home%"}},
        "model_probe_soft_timeout_secs":1,"model_probe_hard_timeout_secs":6,"model_catalog_refresh_interval_secs":1});
    let mut child = launch(temp.path(), cfg);
    let session = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(session) = fs::read_to_string(temp.path().join("session")) {
                break session;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let mut lines = session.lines();
    let url = lines.next().unwrap();
    let token = lines.next().unwrap();
    let work_id = "wmlm:work/org/shared";
    let home_id = "wmlm:a%2Fhome%25/org/shared";
    assert_eq!(lines.next(), Some(work_id));
    let client = reqwest::Client::new();
    let request = |id: &str, stream: bool| {
        client.post(format!("{url}/v1/messages")).bearer_auth(token)
        .json(&json!({"model":id,"max_tokens":32,"messages":[{"role":"user","content":"hello"}],"stream":stream})).send()
    };
    wait_for_catalog(&client, url, token, &[work_id]).await;
    home.ready.store(true, Ordering::SeqCst);
    wait_for_catalog(&client, url, token, &[home_id, work_id]).await;
    assert!(request(home_id, false)
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .contains("home"));
    assert!(request(work_id, false)
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .contains("work"));
    assert!(request(work_id, true)
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
        .contains("error"));
    home.ready.store(false, Ordering::SeqCst);
    work.ready.store(false, Ordering::SeqCst);
    wait_for_catalog(&client, url, token, &[]).await;
    assert_eq!(request(home_id, false).await.unwrap().status(), 503);
    assert!(child.try_wait().unwrap().is_none());
    home.ready.store(true, Ordering::SeqCst);
    wait_for_catalog(&client, url, token, &[home_id]).await;
    assert!(request(home_id, false).await.unwrap().status().is_success());
    assert_eq!(home.calls.load(Ordering::SeqCst), 2);
    assert_eq!(work.calls.load(Ordering::SeqCst), 2);
    unsafe {
        libc::kill(child.id().unwrap() as i32, libc::SIGTERM);
    }
    assert_eq!(
        timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap()
            .code(),
        Some(143)
    );
}

#[tokio::test]
async fn restricted_catalog_keeps_explicit_ids_and_routes_only_on_request() {
    let (state, mut cfg) = Upstream::serve("work-token", false, false).await;
    cfg["model"] = "\torg/default ".into();
    cfg["access"] =
        json!({"command":"true","cleanup":"touch cleaned","health_check_interval_secs":1});
    let temp = tempfile::tempdir().unwrap();
    let mut child = launch(
        temp.path(),
        json!({
            "backends":{"work":cfg},
            "agents":{"claude":{"backend":"work","model":" org/shared\n"}},
            "model_catalog_refresh_interval_secs":1
        }),
    );
    let session = timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(session) = fs::read_to_string(temp.path().join("session")) {
                break session;
            }
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    let mut lines = session.lines();
    let url = lines.next().unwrap();
    let token = lines.next().unwrap();
    let selected = "wmlm:work/org/shared";
    assert_eq!(lines.next(), Some(selected));
    let client = reqwest::Client::new();
    wait_for_catalog(&client, url, token, &["wmlm:work/org/default", selected]).await;
    assert_eq!(state.calls.load(Ordering::SeqCst), 0);
    let reply = client.post(format!("{url}/v1/messages")).bearer_auth(token)
        .json(&json!({"model":selected,"max_tokens":32,"messages":[{"role":"user","content":"hello"}]}))
        .send().await.unwrap();
    assert!(reply.status().is_success());
    assert_eq!(state.calls.load(Ordering::SeqCst), 1);
    state.ready.store(true, Ordering::SeqCst);
    wait_for_catalog(&client, url, token, &[selected, "wmlm:work/org/default"]).await;
    assert!(!temp.path().join("cleaned").exists());
    unsafe {
        libc::kill(child.id().unwrap() as i32, libc::SIGTERM);
    }
    timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(temp.path().join("cleaned").exists());
}

#[tokio::test]
async fn hard_timeout_cleans_access_without_launching_the_agent() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    // Accept TCP but never return HTTP. Explicit models require a response.
    let mut cfg = json!({"url":format!("http://{}",listener.local_addr().unwrap()),
                        "protocol":"chat_completions","model":"configured-only"});
    cfg["access"] = json!({"command":"exec sleep 60","persistent":true,"cleanup":"touch cleaned"});
    let temp = tempfile::tempdir().unwrap();
    let mut child = launch(
        temp.path(),
        json!({"backends":{"offline":cfg},"model_probe_soft_timeout_secs":0,"model_probe_hard_timeout_secs":1}),
    );
    assert!(!timeout(Duration::from_secs(5), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    assert!(temp.path().join("cleaned").exists());
    assert!(!temp.path().join("session").exists());
}

#[tokio::test]
async fn first_discovery_after_soft_deadline_still_launches() {
    let (state, cfg) = Upstream::serve("late", false, false).await;
    let temp = tempfile::tempdir().unwrap();
    let mut child = launch(
        temp.path(),
        json!({"backends":{"late":cfg},"model_probe_soft_timeout_secs":1,"model_probe_hard_timeout_secs":8}),
    );
    sleep(Duration::from_millis(1300)).await;
    assert!(!temp.path().join("session").exists());
    state.ready.store(true, Ordering::SeqCst);
    timeout(Duration::from_secs(4), async {
        while !temp.path().join("session").exists() {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("first late result should launch before the hard deadline");
    assert!(fs::read_to_string(temp.path().join("session"))
        .unwrap()
        .contains("wmlm:late/org/shared"));
    unsafe {
        libc::kill(child.id().unwrap() as i32, libc::SIGTERM);
    }
    assert_eq!(child.wait().await.unwrap().code(), Some(143));
}

#[tokio::test]
async fn transient_port_exhaustion_recovers_during_initial_discovery() {
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (_, mut cfg) = Upstream::serve("test", true, false).await;
    cfg["access"] = json!({"command":"echo {PORT} > chosen"});
    let temp = tempfile::tempdir().unwrap();
    let port = occupied.local_addr().unwrap().port().to_string();
    let mut child = launch(
        temp.path(),
        json!({"backends":{"gpu":cfg},"random_port_candidates":port,"model_probe_soft_timeout_secs":0,"model_probe_hard_timeout_secs":8}),
    );
    sleep(Duration::from_millis(350)).await;
    assert!(!temp.path().join("session").exists());
    drop(occupied);
    timeout(Duration::from_secs(5), async {
        while !temp.path().join("session").exists() {
            sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(temp.path().join("chosen"))
            .unwrap()
            .trim(),
        port
    );
    unsafe {
        libc::kill(child.id().unwrap() as i32, libc::SIGHUP);
    }
    assert_eq!(child.wait().await.unwrap().code(), Some(129));
}

#[tokio::test]
async fn slow_probe_runs_past_launch_and_updates_the_same_bridge() {
    let (_, fast) = Upstream::serve("fast", true, false).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let pending = gate.clone();
    let app = Router::new().route(
        "/v1/models",
        get(move || async move {
            let _permit = pending.acquire().await.unwrap();
            Json(json!({"data":[{"id":"after-launch"}]}))
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let cfg = json!({"backends":{"a":fast,"b":{"url":url,"protocol":"responses"}},"model_probe_soft_timeout_secs":1,"model_probe_hard_timeout_secs":5});
    let start = tokio::time::Instant::now();
    let mut child = launch(temp.path(), cfg);
    let session = timeout(Duration::from_secs(4), async {
        loop {
            if let Ok(s) = fs::read_to_string(temp.path().join("session")) {
                break s;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("a slow backend must not hold launch until the hard deadline");
    assert!(start.elapsed() >= Duration::from_millis(900));
    let mut lines = session.lines();
    let (bridge, key) = (lines.next().unwrap(), lines.next().unwrap());
    let client = reqwest::Client::new();
    wait_for_catalog(&client, bridge, key, &["wmlm:a/org/shared"]).await;
    gate.add_permits(1);
    wait_for_catalog(
        &client,
        bridge,
        key,
        &["wmlm:a/org/shared", "wmlm:b/after-launch"],
    )
    .await;
    unsafe {
        libc::kill(child.id().unwrap() as i32, libc::SIGTERM);
    }
    assert_eq!(child.wait().await.unwrap().code(), Some(143));
}
