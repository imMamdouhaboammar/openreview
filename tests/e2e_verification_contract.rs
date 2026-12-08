//! Contract between the shipped `openreview e2e run` CLI and the Fix
//! publication gate: success must emit the structured result line the
//! verifier recognizes, and missing/empty manifests must fail.

use openreview::e2e::{E2eAction, RecordedStep, ReplayEngine, ReplayManifest};
use std::process::Command;

fn run_cli(cache_dir: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_openreview"))
        .args(["e2e", "run", "--test-name", "pr_verification"])
        .arg("--cache-dir")
        .arg(cache_dir)
        .output()
        .unwrap()
}

fn manifest(steps: usize) -> ReplayManifest {
    ReplayManifest {
        test_name: "pr_verification".to_string(),
        initial_route: "/cart".to_string(),
        recorded_at: "2026-11-03T11:45:00Z".to_string(),
        steps: (0..steps)
            .map(|i| RecordedStep {
                step_index: i,
                action: E2eAction::Navigate {
                    url: "/cart".to_string(),
                },
                pre_state_hash: format!("hash_{i}"),
                post_state_hash: format!("hash_{}", i + 1),
                appeared_anchors: vec![],
                gone_anchors: vec![],
                duration_ms: 10,
            })
            .collect(),
    }
}

#[test]
fn valid_manifest_emits_structured_result_and_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    ReplayEngine::new(dir.path().to_path_buf())
        .save_manifest_atomic(&manifest(2))
        .unwrap();
    let output = run_cli(dir.path());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "stdout: {stdout}");
    let payload = stdout
        .lines()
        .find_map(|line| line.strip_prefix("OPENREVIEW_E2E_RESULT "))
        .unwrap_or_else(|| panic!("no structured result line in stdout: {stdout}"));
    let result: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(result["test_name"], "pr_verification");
    assert_eq!(result["target"], "/cart");
    assert_eq!(result["steps"], 2);
    assert_eq!(result["outcome"], "verified");
}

#[test]
fn missing_manifest_fails_instead_of_exiting_successfully() {
    let dir = tempfile::tempdir().unwrap();
    let output = run_cli(dir.path());
    assert!(
        !output.status.success(),
        "missing manifest must not exit 0: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn zero_step_manifest_fails_instead_of_claiming_verification() {
    let dir = tempfile::tempdir().unwrap();
    ReplayEngine::new(dir.path().to_path_buf())
        .save_manifest_atomic(&manifest(0))
        .unwrap();
    let output = run_cli(dir.path());
    assert!(
        !output.status.success(),
        "zero-step manifest must not pass: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}
