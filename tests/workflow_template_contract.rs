//! Contract tests for the distributed GitHub Actions workflow templates.
//!
//! Both skill assets must invoke the supported composite action
//! (`action.yml`) instead of the standalone `openreview review` CLI, whose
//! `--repo` argument the old templates omitted.

use openreview::action::parse_action_event;
use openreview::workflow::WorkflowMode;
use serde_json::json;
use serde_yaml::{Mapping, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;

const TEMPLATES: [&str; 2] = [
    "skills/openreview/assets/github-action-workflow.yml",
    "skills/openreview-orchestrator/assets/github-action-workflow.yml",
];

fn load(rel: &str) -> (String, Value) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {rel}: {e}"));
    let value: Value = serde_yaml::from_str(&text).unwrap_or_else(|e| panic!("parse {rel}: {e}"));
    (text, value)
}

fn as_mapping<'a>(value: &'a Value, what: &str) -> &'a Mapping {
    value
        .as_mapping()
        .unwrap_or_else(|| panic!("{what} must be a YAML mapping"))
}

/// The `on:` key can parse as the string "on" or boolean `true` (YAML 1.1).
fn triggers(doc: &Value) -> BTreeSet<String> {
    let doc = as_mapping(doc, "workflow");
    let on = doc
        .get(Value::String("on".into()))
        .or_else(|| doc.get(Value::Bool(true)))
        .expect("workflow must declare triggers");
    as_mapping(on, "on")
        .keys()
        .map(|k| k.as_str().expect("trigger name").to_owned())
        .collect()
}

fn steps(doc: &Value) -> Vec<&Mapping> {
    let jobs = as_mapping(doc.get("jobs").expect("workflow must declare jobs"), "jobs");
    assert_eq!(jobs.len(), 1, "template must declare exactly one job");
    let job = as_mapping(jobs.values().next().unwrap(), "job");
    job.get("steps")
        .and_then(Value::as_sequence)
        .expect("job must declare steps")
        .iter()
        .map(|s| as_mapping(s, "step"))
        .collect()
}

fn action_step(doc: &Value) -> &Mapping {
    let found: Vec<&Mapping> = steps(doc)
        .into_iter()
        .filter(|s| {
            s.get("uses")
                .and_then(Value::as_str)
                .is_some_and(|u| u.starts_with("imMamdouhaboammar/openreview@"))
        })
        .collect();
    assert_eq!(
        found.len(),
        1,
        "template must invoke the composite action exactly once"
    );
    found[0]
}

fn with_inputs(step: &Mapping) -> BTreeSet<String> {
    as_mapping(
        step.get("with").expect("action step must pass inputs"),
        "with",
    )
    .keys()
    .map(|k| k.as_str().expect("input name").to_owned())
    .collect()
}

fn declared_action_inputs() -> BTreeSet<String> {
    let (_, doc) = load("action.yml");
    as_mapping(
        as_mapping(&doc, "action.yml")
            .get("inputs")
            .expect("action.yml must declare inputs"),
        "inputs",
    )
    .keys()
    .map(|k| k.as_str().expect("input name").to_owned())
    .collect()
}

#[test]
fn distributed_templates_are_consolidated() {
    let (a, _) = load(TEMPLATES[0]);
    let (b, _) = load(TEMPLATES[1]);
    assert_eq!(a, b, "both distributed templates must be identical");
}

#[test]
fn templates_use_the_supported_composite_action() {
    let declared = declared_action_inputs();
    for rel in TEMPLATES {
        let (text, doc) = load(rel);
        assert!(
            !text.contains("openreview review"),
            "{rel} must not invoke the standalone review CLI"
        );
        assert!(
            !text.contains("install.sh") && !text.contains("curl"),
            "{rel} must not install the CLI from a remote script"
        );
        let step = action_step(&doc);
        let inputs = with_inputs(step);
        for required in ["provider", "model"] {
            assert!(inputs.contains(required), "{rel} must pass `{required}`");
        }
        let unknown: Vec<_> = inputs.difference(&declared).collect();
        assert!(
            unknown.is_empty(),
            "{rel} passes inputs action.yml does not declare: {unknown:?}"
        );
        // Every trigger must be an event the action entry point understands.
        for trigger in triggers(&doc) {
            assert!(
                matches!(
                    trigger.as_str(),
                    "pull_request" | "issue_comment" | "pull_request_review_comment"
                ),
                "{rel} subscribes to unsupported event {trigger}"
            );
        }
        let permissions = as_mapping(
            doc.get("permissions")
                .expect("workflow must declare permissions"),
            "permissions",
        );
        for scope in ["contents", "issues", "pull-requests"] {
            assert_eq!(
                permissions.get(Value::String(scope.into())),
                Some(&Value::String("write".into())),
                "{rel} must grant {scope}: write"
            );
        }
    }
}

#[test]
fn templates_match_the_canonical_example_invocation() {
    let (_, example) = load("examples/github-actions.yml");
    let example_step = action_step(&example);
    for rel in TEMPLATES {
        let (_, doc) = load(rel);
        let step = action_step(&doc);
        assert_eq!(
            step.get("uses"),
            example_step.get("uses"),
            "{rel} must pin the same action ref as examples/github-actions.yml"
        );
        assert_eq!(
            with_inputs(step),
            with_inputs(example_step),
            "{rel} must pass the same inputs as examples/github-actions.yml"
        );
    }
}

/// A fixture PR event, fed through the same parser the composite action's
/// `action --dry-run` entry point uses, must yield a review for the
/// fixture's repository and PR number.
#[test]
fn fixture_event_reaches_a_review_with_correct_context() {
    let event = json!({
        "action": "opened",
        "repository": {"full_name": "example/project"},
        "pull_request": {
            "number": 42,
            "head": {"sha": "abc123", "ref": "feature", "repo": {"full_name": "example/project"}},
            "base": {"ref": "main"}
        },
        "sender": {"login": "octocat", "type": "User"}
    });
    let params = parse_action_event("pull_request", &event, "example/project", "openreview")
        .expect("fixture event must parse")
        .expect("fixture event must produce a workflow");
    assert_eq!(params.repo_full_name, "example/project");
    assert_eq!(params.pr_number, 42);
    assert_eq!(params.mode, WorkflowMode::Review);
}
