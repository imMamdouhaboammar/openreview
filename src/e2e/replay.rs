use crate::e2e::actions::{ActionEngine, E2eAction, Locator};
use crate::e2e::normalizer::SemanticNormalizer;
use crate::error::{AppError, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Anchor describing an expected DOM node delta.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayAnchor {
    pub role: String,
    pub name: Option<String>,
    pub normalized_text: String,
    pub test_id: Option<String>,
}

/// A recorded step that can be deterministically replayed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecordedStep {
    pub step_index: usize,
    pub action: E2eAction,
    pub pre_state_hash: String,
    pub post_state_hash: String,
    pub appeared_anchors: Vec<ReplayAnchor>,
    pub gone_anchors: Vec<ReplayAnchor>,
    pub duration_ms: u64,
}

/// A complete replay manifest for a test suite or user journey.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayManifest {
    pub test_name: String,
    pub initial_route: String,
    pub recorded_at: String,
    pub steps: Vec<RecordedStep>,
}

/// A page observed from the live target during replay execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayPage {
    pub status: u16,
    pub body: String,
}

/// Machine-verifiable evidence for one executed replay step.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayStepEvidence {
    pub step_index: usize,
    pub action: String,
    pub url: String,
    pub status: u16,
    pub observed_pre_state_hash: String,
    pub observed_post_state_hash: String,
}

/// Evidence that a replay actually executed: only returned when every
/// recorded step ran against the target and matched its recorded state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayReport {
    pub test_name: String,
    pub target_url: String,
    pub steps_executed: usize,
    pub steps: Vec<ReplayStepEvidence>,
}

/// ACID Replay Engine with atomic disk persistence and monotonic deadline polling.
pub struct ReplayEngine {
    cache_dir: PathBuf,
    normalizer: SemanticNormalizer,
    default_timeout: Duration,
}

impl ReplayEngine {
    pub fn new(cache_dir: PathBuf) -> Self {
        Self {
            cache_dir,
            normalizer: SemanticNormalizer::new(),
            default_timeout: Duration::from_millis(5000),
        }
    }

    /// Load a replay manifest from the cache directory.
    pub fn load_manifest(&self, test_name: &str) -> Result<Option<ReplayManifest>> {
        let file_path = self.manifest_path(test_name);
        if !file_path.exists() {
            return Ok(None);
        }

        let content = fs::read_to_string(&file_path).map_err(|e| {
            AppError::Workflow(format!(
                "Failed to read replay cache at {}: {e}",
                file_path.display()
            ))
        })?;

        let manifest: ReplayManifest = serde_json::from_str(&content).map_err(|e| {
            AppError::Workflow(format!(
                "Malformed replay cache JSON at {}: {e}",
                file_path.display()
            ))
        })?;

        Ok(Some(manifest))
    }

    /// Save a replay manifest atomically using a temporary file and rename.
    /// Guarantees that crashes mid-write never leave corrupt JSON on disk (Fixes #1371).
    pub fn save_manifest_atomic(&self, manifest: &ReplayManifest) -> Result<()> {
        fs::create_dir_all(&self.cache_dir).map_err(|e| {
            AppError::Workflow(format!(
                "Failed to create cache dir {}: {e}",
                self.cache_dir.display()
            ))
        })?;

        let target_path = self.manifest_path(&manifest.test_name);
        let temp_path = target_path.with_extension(format!("tmp.{}", uuid::Uuid::new_v4()));

        let json = serde_json::to_string_pretty(manifest)
            .map_err(|e| AppError::Workflow(format!("Serialization error: {e}")))?;

        fs::write(&temp_path, json)
            .map_err(|e| AppError::Workflow(format!("Failed to write temp cache file: {e}")))?;

        fs::rename(&temp_path, &target_path).map_err(|e| {
            AppError::Workflow(format!("Failed to atomically rename cache file: {e}"))
        })?;

        Ok(())
    }

    /// Poll for an expected end anchor until the monotonic deadline expires (Fixes #1144).
    /// Does not fail immediately under load if the expected DOM state arrives within the deadline.
    pub async fn poll_until_anchor_matches<F, Fut>(
        &self,
        timeout: Option<Duration>,
        expected_anchor: &ReplayAnchor,
        mut current_screen_probe: F,
    ) -> Result<()>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = String>,
    {
        let deadline = Instant::now() + timeout.unwrap_or(self.default_timeout);
        let poll_interval = Duration::from_millis(50);

        while Instant::now() < deadline {
            let screen_text = current_screen_probe().await;
            let normalized = self.normalizer.normalize_text(&screen_text);

            if normalized.contains(&expected_anchor.normalized_text) {
                return Ok(());
            }

            tokio::time::sleep(poll_interval).await;
        }

        Err(AppError::Workflow(format!(
            "Replay end-anchor mismatch: expected anchor '{}' did not appear within monotonic deadline",
            expected_anchor.normalized_text
        )))
    }

    /// Execute a manifest against a live target: fetch the target, run each
    /// recorded step in order, and compare observed pre/post semantic hashes
    /// and anchors. Any failure (unavailable target, divergence, unsupported
    /// action, empty or legacy manifest) aborts with an error — a loaded
    /// manifest alone is never verification.
    pub async fn execute_replay<F, Fut>(
        &self,
        manifest: &ReplayManifest,
        base_url: &str,
        mut fetch: F,
    ) -> Result<ReplayReport>
    where
        F: FnMut(String) -> Fut,
        Fut: std::future::Future<Output = Result<ReplayPage>>,
    {
        if base_url.trim().is_empty() {
            return Err(AppError::Workflow(
                "Replay requires a target URL (--url)".into(),
            ));
        }
        if manifest.steps.is_empty() {
            return Err(AppError::Workflow(format!(
                "Replay of '{}' recorded zero steps; zero executed steps cannot verify",
                manifest.test_name
            )));
        }
        // Legacy manifests carry symbolic placeholder hashes, not semantic
        // hashes — reject them explicitly instead of silently accepting.
        for step in &manifest.steps {
            for (label, hash) in [
                ("pre_state_hash", &step.pre_state_hash),
                ("post_state_hash", &step.post_state_hash),
            ] {
                if !is_semantic_hash(hash) {
                    return Err(AppError::Workflow(format!(
                        "Replay step {} {label} is not a semantic hash (64 hex chars); re-record the manifest",
                        step.step_index
                    )));
                }
            }
        }

        let actions = ActionEngine::new();
        let mut current_url = resolve_url(base_url, &manifest.initial_route);
        let mut evidence = Vec::with_capacity(manifest.steps.len());

        for step in &manifest.steps {
            let idx = step.step_index;
            let pre_page = fetch(current_url.clone()).await.map_err(|e| {
                AppError::Workflow(format!("Replay step {idx}: target fetch failed: {e}"))
            })?;
            let observed_pre = self.normalizer.compute_semantic_hash(&pre_page.body);
            if observed_pre != step.pre_state_hash {
                return Err(AppError::Workflow(format!(
                    "Replay step {idx} pre-state hash mismatch at {current_url}: recorded {}, observed {observed_pre}",
                    step.pre_state_hash
                )));
            }

            let post_page = match &step.action {
                E2eAction::Navigate { url } => {
                    current_url = resolve_url(base_url, url);
                    fetch(current_url.clone()).await.map_err(|e| {
                        AppError::Workflow(format!("Replay step {idx}: target fetch failed: {e}"))
                    })?
                }
                E2eAction::AssertUrl { expected_pattern } => {
                    actions.verify_url_assertion(&current_url, expected_pattern)?;
                    pre_page.clone()
                }
                E2eAction::AssertStatusCode { expected_status } => {
                    if pre_page.status != *expected_status {
                        return Err(AppError::Workflow(format!(
                            "Replay step {idx} status assertion failed: expected {expected_status}, observed {}",
                            pre_page.status
                        )));
                    }
                    pre_page.clone()
                }
                E2eAction::AssertVisible { locator } => {
                    if !locator_present(&self.normalizer, &pre_page.body, locator) {
                        return Err(AppError::Workflow(format!(
                            "Replay step {idx} visibility assertion failed: {locator:?} not present at {current_url}"
                        )));
                    }
                    pre_page.clone()
                }
                E2eAction::AssertText {
                    locator,
                    expected_text,
                } => {
                    let normalized = self.normalizer.normalize_text(&pre_page.body);
                    if !locator_present(&self.normalizer, &pre_page.body, locator)
                        || !normalized.contains(&self.normalizer.normalize_text(expected_text))
                    {
                        return Err(AppError::Workflow(format!(
                            "Replay step {idx} text assertion failed at {current_url}"
                        )));
                    }
                    pre_page.clone()
                }
                // Interactive actions need a browser runtime this CLI does not
                // ship; fail closed rather than pretend they executed.
                other => {
                    return Err(AppError::Workflow(format!(
                        "Replay step {idx}: action {} cannot execute in the HTTP replay runtime (no browser); failing closed",
                        action_name(other)
                    )));
                }
            };

            let observed_post = self.normalizer.compute_semantic_hash(&post_page.body);
            if observed_post != step.post_state_hash {
                return Err(AppError::Workflow(format!(
                    "Replay step {idx} post-state hash mismatch at {current_url}: recorded {}, observed {observed_post}",
                    step.post_state_hash
                )));
            }

            let normalized_post = self.normalizer.normalize_text(&post_page.body);
            for anchor in &step.appeared_anchors {
                if !normalized_post.contains(&anchor.normalized_text) {
                    return Err(AppError::Workflow(format!(
                        "Replay step {idx} appeared-anchor mismatch: '{}' not observed at {current_url}",
                        anchor.normalized_text
                    )));
                }
            }
            for anchor in &step.gone_anchors {
                if normalized_post.contains(&anchor.normalized_text) {
                    return Err(AppError::Workflow(format!(
                        "Replay step {idx} gone-anchor mismatch: '{}' still observed at {current_url}",
                        anchor.normalized_text
                    )));
                }
            }

            evidence.push(ReplayStepEvidence {
                step_index: idx,
                action: action_name(&step.action).to_string(),
                url: current_url.clone(),
                status: post_page.status,
                observed_pre_state_hash: observed_pre,
                observed_post_state_hash: observed_post,
            });
        }

        Ok(ReplayReport {
            test_name: manifest.test_name.clone(),
            target_url: base_url.to_string(),
            steps_executed: evidence.len(),
            steps: evidence,
        })
    }

    fn manifest_path(&self, test_name: &str) -> PathBuf {
        let safe_name: String = test_name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.cache_dir.join(format!("{safe_name}.replay.json"))
    }
}

fn is_semantic_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())
}

fn resolve_url(base_url: &str, route: &str) -> String {
    if route.starts_with("http://") || route.starts_with("https://") {
        route.to_string()
    } else {
        format!(
            "{}/{}",
            base_url.trim_end_matches('/'),
            route.trim_start_matches('/')
        )
    }
}

fn action_name(action: &E2eAction) -> &'static str {
    match action {
        E2eAction::Navigate { .. } => "Navigate",
        E2eAction::Click { .. } => "Click",
        E2eAction::Fill { .. } => "Fill",
        E2eAction::FillSecret { .. } => "FillSecret",
        E2eAction::Check { .. } => "Check",
        E2eAction::Select { .. } => "Select",
        E2eAction::AssertUrl { .. } => "AssertUrl",
        E2eAction::AssertStatusCode { .. } => "AssertStatusCode",
        E2eAction::AssertVisible { .. } => "AssertVisible",
        E2eAction::AssertText { .. } => "AssertText",
    }
}

fn locator_present(normalizer: &SemanticNormalizer, body: &str, locator: &Locator) -> bool {
    match locator {
        Locator::TestId(id) => {
            body.contains(&format!("data-testid=\"{id}\""))
                || body.contains(&format!("data-testid='{id}'"))
        }
        Locator::Text(text) => normalizer
            .normalize_text(body)
            .contains(&normalizer.normalize_text(text)),
        Locator::Placeholder(p) => body.contains(&format!("placeholder=\"{p}\"")),
        Locator::Selector(sel) => match sel.strip_prefix('#') {
            Some(id) => body.contains(&format!("id=\"{id}\"")),
            None => body.contains(sel.as_str()),
        },
        Locator::Role { name, .. } => normalizer
            .normalize_text(body)
            .contains(&normalizer.normalize_text(name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_atomic_save_and_load_manifest() {
        let dir = tempdir().unwrap();
        let engine = ReplayEngine::new(dir.path().to_path_buf());

        let manifest = ReplayManifest {
            test_name: "checkout_flow".to_string(),
            initial_route: "/cart".to_string(),
            recorded_at: "2026-11-03T11:45:00Z".to_string(),
            steps: vec![RecordedStep {
                step_index: 0,
                action: E2eAction::Navigate {
                    url: "/cart".to_string(),
                },
                pre_state_hash: "hash_0".to_string(),
                post_state_hash: "hash_1".to_string(),
                appeared_anchors: vec![ReplayAnchor {
                    role: "heading".to_string(),
                    name: Some("Your Cart".to_string()),
                    normalized_text: "Your Cart".to_string(),
                    test_id: None,
                }],
                gone_anchors: vec![],
                duration_ms: 120,
            }],
        };

        // Atomic write
        engine.save_manifest_atomic(&manifest).unwrap();

        // Load
        let loaded = engine
            .load_manifest("checkout_flow")
            .unwrap()
            .expect("manifest exists");
        assert_eq!(loaded.test_name, "checkout_flow");
        assert_eq!(loaded.steps.len(), 1);
        assert_eq!(
            loaded.steps[0].appeared_anchors[0].normalized_text,
            "Your Cart"
        );
    }

    #[tokio::test]
    async fn test_poll_until_anchor_matches_under_load() {
        let dir = tempdir().unwrap();
        let engine = ReplayEngine::new(dir.path().to_path_buf());

        let anchor = ReplayAnchor {
            role: "status".to_string(),
            name: None,
            normalized_text: "Order [MINTED_ID] placed on [DATE]".to_string(),
            test_id: None,
        };

        let mut attempts = 0;
        let result = engine
            .poll_until_anchor_matches(Some(Duration::from_millis(300)), &anchor, || {
                attempts += 1;
                async move {
                    if attempts < 3 {
                        "Processing order...".to_string()
                    } else {
                        "Order ORD-9921 placed on October 26th successfully!".to_string()
                    }
                }
            })
            .await;

        assert!(result.is_ok());
    }
}
