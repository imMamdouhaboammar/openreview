//! Regression tests for issue #11: `e2e run` must execute the recorded steps
//! against the live target and verify observed states — loading a manifest
//! alone must never be reported as verified execution.

use openreview::e2e::normalizer::SemanticNormalizer;
use openreview::e2e::replay::{
    RecordedStep, ReplayAnchor, ReplayEngine, ReplayManifest, ReplayPage,
};
use openreview::e2e::{E2eAction, Locator};
use openreview::error::AppError;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use tempfile::tempdir;

const HOME_BODY: &str = "<html><body><h1>Home</h1><p>Welcome back</p></body></html>";
const CART_BODY: &str =
    "<html><body><h1>Your Cart</h1><p data-testid=\"cart-count\">2 items</p></body></html>";

/// Minimal HTTP fixture server: serves `routes` (path -> body) on loopback.
fn serve_fixture(routes: Vec<(&'static str, &'static str)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]);
            let path = request
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .split('?')
                .next()
                .unwrap_or("/")
                .to_string();
            let body = routes
                .iter()
                .find(|(p, _)| *p == path)
                .map(|(_, b)| *b)
                .unwrap_or("not found");
            let status = if body == "not found" { 404 } else { 200 };
            let response = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    format!("http://{addr}")
}

async fn http_fetch(url: String) -> openreview::error::Result<ReplayPage> {
    let response = reqwest::Client::new()
        .get(&url)
        .send()
        .await
        .map_err(|e| AppError::Workflow(format!("GET {url} failed: {e}")))?;
    let status = response.status().as_u16();
    let body = response
        .text()
        .await
        .map_err(|e| AppError::Workflow(format!("reading {url} failed: {e}")))?;
    Ok(ReplayPage { status, body })
}

fn cart_manifest(normalizer: &SemanticNormalizer) -> ReplayManifest {
    ReplayManifest {
        test_name: "cart_flow".to_string(),
        initial_route: "/".to_string(),
        recorded_at: "2026-11-03T11:45:00Z".to_string(),
        steps: vec![
            RecordedStep {
                step_index: 0,
                action: E2eAction::Navigate {
                    url: "/cart".to_string(),
                },
                pre_state_hash: normalizer.compute_semantic_hash(HOME_BODY),
                post_state_hash: normalizer.compute_semantic_hash(CART_BODY),
                appeared_anchors: vec![ReplayAnchor {
                    role: "heading".to_string(),
                    name: Some("Your Cart".to_string()),
                    normalized_text: "Your Cart".to_string(),
                    test_id: None,
                }],
                gone_anchors: vec![ReplayAnchor {
                    role: "heading".to_string(),
                    name: Some("Home".to_string()),
                    normalized_text: "Welcome back".to_string(),
                    test_id: None,
                }],
                duration_ms: 120,
            },
            RecordedStep {
                step_index: 1,
                action: E2eAction::AssertVisible {
                    locator: Locator::TestId("cart-count".to_string()),
                },
                pre_state_hash: normalizer.compute_semantic_hash(CART_BODY),
                post_state_hash: normalizer.compute_semantic_hash(CART_BODY),
                appeared_anchors: vec![],
                gone_anchors: vec![],
                duration_ms: 10,
            },
        ],
    }
}

#[tokio::test]
async fn replay_executes_steps_and_verifies_observed_states() {
    let base = serve_fixture(vec![("/", HOME_BODY), ("/cart", CART_BODY)]);
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let normalizer = SemanticNormalizer::new();
    let manifest = cart_manifest(&normalizer);

    let report = engine
        .execute_replay(&manifest, &base, http_fetch)
        .await
        .expect("live replay of a matching fixture must pass");
    assert_eq!(report.steps_executed, 2);
    assert_eq!(report.steps.len(), 2);
    assert_eq!(
        report.steps[0].observed_post_state_hash,
        normalizer.compute_semantic_hash(CART_BODY)
    );
    assert!(report.steps[0].url.ends_with("/cart"));
}

#[tokio::test]
async fn replay_fails_when_target_is_unavailable() {
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let manifest = cart_manifest(&SemanticNormalizer::new());

    // Port 9 (discard) is deliberately closed: nothing is listening.
    let result = engine
        .execute_replay(&manifest, "http://127.0.0.1:9", http_fetch)
        .await;
    assert!(result.is_err(), "unavailable target must fail the replay");
}

#[tokio::test]
async fn replay_fails_when_observed_state_diverges() {
    let changed = "<html><body><h1>Your Cart</h1><p>Cart is empty now</p></body></html>";
    let base = serve_fixture(vec![("/", HOME_BODY), ("/cart", changed)]);
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let manifest = cart_manifest(&SemanticNormalizer::new());

    let err = engine
        .execute_replay(&manifest, &base, http_fetch)
        .await
        .expect_err("diverged post-state must fail the replay");
    assert!(err.to_string().contains("hash mismatch"), "{err}");
}

#[tokio::test]
async fn replay_rejects_zero_step_manifest() {
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let mut manifest = cart_manifest(&SemanticNormalizer::new());
    manifest.steps.clear();

    let result = engine
        .execute_replay(&manifest, "http://127.0.0.1:9", http_fetch)
        .await;
    assert!(result.is_err(), "zero executed steps cannot report success");
}

#[tokio::test]
async fn replay_rejects_legacy_symbolic_hashes() {
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let mut manifest = cart_manifest(&SemanticNormalizer::new());
    manifest.steps[0].post_state_hash = "hash_1".to_string();

    let err = engine
        .execute_replay(&manifest, "http://127.0.0.1:9", http_fetch)
        .await
        .expect_err("symbolic placeholder hashes must be rejected explicitly");
    assert!(err.to_string().contains("semantic hash"), "{err}");
}

#[tokio::test]
async fn replay_fails_closed_on_interactive_actions() {
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let normalizer = SemanticNormalizer::new();
    let mut manifest = cart_manifest(&normalizer);
    manifest.steps[0].action = E2eAction::Click {
        locator: Locator::Selector("#buy".to_string()),
    };
    manifest.steps.truncate(1);

    let base = serve_fixture(vec![("/", HOME_BODY), ("/cart", CART_BODY)]);
    let err = engine
        .execute_replay(&manifest, &base, http_fetch)
        .await
        .expect_err("browser-only actions must fail closed, not be skipped");
    assert!(err.to_string().contains("fail"), "{err}");
}

fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_openreview"))
        .args(args)
        .output()
        .expect("CLI binary runs")
}

#[test]
fn cli_missing_manifest_exits_nonzero() {
    let dir = tempdir().unwrap();
    let cache = dir.path().to_str().unwrap();
    let out = run_cli(&[
        "e2e",
        "run",
        "--test-name",
        "nope",
        "--url",
        "http://127.0.0.1:9",
        "--cache-dir",
        cache,
    ]);
    assert!(!out.status.success(), "missing manifest must not succeed");
}

#[test]
fn cli_unavailable_target_exits_nonzero_without_verified_banner() {
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let manifest = cart_manifest(&SemanticNormalizer::new());
    engine.save_manifest_atomic(&manifest).unwrap();

    let out = run_cli(&[
        "e2e",
        "run",
        "--test-name",
        "cart_flow",
        "--url",
        "http://127.0.0.1:9",
        "--cache-dir",
        dir.path().to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !out.status.success(),
        "unavailable target must fail: {stdout}"
    );
    assert!(
        !stdout.contains("REPLAY EXECUTION VERIFIED"),
        "no success banner without execution: {stdout}"
    );
}

#[test]
fn cli_live_fixture_replay_succeeds_with_executed_step_evidence() {
    let base = serve_fixture(vec![("/", HOME_BODY), ("/cart", CART_BODY)]);
    let dir = tempdir().unwrap();
    let engine = ReplayEngine::new(dir.path().to_path_buf());
    let manifest = cart_manifest(&SemanticNormalizer::new());
    engine.save_manifest_atomic(&manifest).unwrap();

    let out = run_cli(&[
        "e2e",
        "run",
        "--test-name",
        "cart_flow",
        "--url",
        &base,
        "--cache-dir",
        dir.path().to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "live replay must pass: {stdout}");
    assert!(stdout.contains("REPLAY EXECUTION VERIFIED"), "{stdout}");
    assert!(stdout.contains("REPLAY_EVIDENCE_JSON"), "{stdout}");
    assert!(stdout.contains("\"steps_executed\":2"), "{stdout}");
}
