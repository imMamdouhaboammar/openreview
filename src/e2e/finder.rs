use crate::e2e::actions::{E2eAction, Locator};
use crate::e2e::normalizer::SemanticNormalizer;
use crate::e2e::pruner::DomPruner;
use crate::e2e::security::SecuritySanitizer;
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

static HREF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bhref\s*=\s*["']([^"'#\s]+)["']"#).expect("valid href regex")
});

/// Hard bound on routes one find-errors run may fetch, regardless of depth.
pub const MAX_EXPLORED_ROUTES: usize = 50;

/// One actually executed route check: a URL that was really fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCheck {
    pub url: String,
    pub depth: usize,
    pub status: Option<u16>,
    pub error: Option<String>,
}

impl RouteCheck {
    pub fn is_failure(&self) -> bool {
        self.error.is_some()
            || self
                .status
                .is_some_and(|status| (400..600).contains(&status))
    }
}

/// Truthful outcome of a route exploration: clean requires executed checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorationOutcome {
    Passed,
    Failed,
    Incomplete,
}

/// Evidence collected by bounded same-origin route exploration.
#[derive(Debug, Clone)]
pub struct RouteExploration {
    pub checks: Vec<RouteCheck>,
    pub failures: Vec<RouteCheck>,
    /// True when the route cap stopped exploration before the frontier emptied.
    pub truncated: bool,
    pub root_html: String,
    pub first_failure_html: String,
    pub causal_ran: bool,
    pub minimized_steps: Vec<E2eAction>,
}

impl RouteExploration {
    pub fn outcome(&self) -> ExplorationOutcome {
        if !self.failures.is_empty() {
            ExplorationOutcome::Failed
        } else if self.truncated || self.checks.is_empty() {
            // Zero executed checks, or an unfinished frontier, can never be clean.
            ExplorationOutcome::Incomplete
        } else {
            ExplorationOutcome::Passed
        }
    }
}

/// Extract same-origin navigable links from `html`, resolved against `base`.
/// Fragments are dropped and duplicates removed, preserving document order.
pub fn extract_same_origin_links(html: &str, base: &Url) -> Vec<Url> {
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for capture in HREF_RE.captures_iter(html) {
        let Ok(mut resolved) = base.join(&capture[1]) else {
            continue;
        };
        if !matches!(resolved.scheme(), "http" | "https") || resolved.origin() != base.origin() {
            continue;
        }
        resolved.set_fragment(None);
        if seen.insert(resolved.as_str().to_string()) {
            links.push(resolved);
        }
    }
    links
}

/// Severity of an E2E finding.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FindingSeverity {
    Blocker,
    Warning,
    Suggestion,
}

impl FindingSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blocker => "🔴 BLOCKER",
            Self::Warning => "🟡 WARNING",
            Self::Suggestion => "🔵 SUGGESTION",
        }
    }
}

/// An evidence-gated End-to-End finding ready for PR review.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct E2eFinding {
    pub id: String,
    pub title: String,
    pub severity: FindingSeverity,
    pub route: String,
    pub failure_signature: String,
    pub minimal_repro_steps: Vec<E2eAction>,
    pub failing_action_index: usize,
    pub localized_source_file: Option<String>,
    pub suggested_fix_diff: Option<String>,
    pub sanitized_dom_snippet: String,
}

impl E2eFinding {
    pub fn to_markdown(&self) -> String {
        // Findings may also be deserialized from older artifacts. Reapply the
        // boundary at publication time rather than trusting stored field names.
        let sanitizer = SecuritySanitizer::new();
        let mut safe_steps = self.minimal_repro_steps.clone();
        for step in &mut safe_steps {
            sanitize_report_action(step, &sanitizer);
        }
        let mut md = String::new();
        let (alert_type, badge) = match self.severity {
            FindingSeverity::Blocker => ("CAUTION", "🔴 BLOCKER"),
            FindingSeverity::Warning => ("WARNING", "🟡 WARNING"),
            FindingSeverity::Suggestion => ("NOTE", "🔵 SUGGESTION"),
        };

        md.push_str(&format!("> [!{alert_type}]\n"));
        md.push_str(&format!("> ### {badge} {}\n", self.title));
        md.push_str(&format!(
            "> **Failure Signature:** `{}`\n",
            self.failure_signature
        ));
        md.push_str(">\n");
        md.push_str("> | Diagnostic Property | Value |\n");
        md.push_str("> | :--- | :--- |\n");
        md.push_str(&format!("> | **Target Route** | `{}` |\n", self.route));
        if let Some(file) = &self.localized_source_file {
            md.push_str(&format!("> | **Causal Source File** | `{}` |\n", file));
        }
        md.push_str(&format!(
            "> | **Failing Action Index** | Step #{} |\n",
            self.failing_action_index
        ));
        md.push_str(&format!(
            "> | **ddmin Reduction** | {} minimal actions |\n\n",
            self.minimal_repro_steps.len()
        ));

        md.push_str("#### ⚡ 1-Minimal Reproduction Sequence (ddmin):\n```json\n");
        if let Ok(steps_json) = serde_json::to_string_pretty(&safe_steps) {
            md.push_str(&steps_json);
        }
        md.push_str("\n```\n");

        if !self.sanitized_dom_snippet.is_empty() {
            md.push_str("\n<details>\n<summary><b>🛡️ Sanitized DOM Evidence (Zero-Trust Redacted)</b></summary>\n\n```html\n");
            md.push_str(&self.sanitized_dom_snippet);
            md.push_str("\n```\n</details>\n");
        }

        if let Some(suggestion) = &self.suggest_code_block() {
            md.push_str("\n#### 🛠️ Suggested Verification Fix:\n");
            md.push_str(suggestion);
            md.push('\n');
        }

        sanitizer.sanitize(&md)
    }

    pub fn suggest_code_block(&self) -> Option<String> {
        self.suggested_fix_diff
            .as_ref()
            .map(|diff| format!("```suggestion\n{diff}\n```"))
    }
}

async fn fetch_route(client: &reqwest::Client, url: &Url, depth: usize) -> (RouteCheck, String) {
    let mut check = RouteCheck {
        url: url.as_str().to_string(),
        depth,
        status: None,
        error: None,
    };
    match client.get(url.clone()).send().await {
        Ok(response) => {
            check.status = Some(response.status().as_u16());
            let html = response.text().await.unwrap_or_default();
            (check, html)
        }
        Err(error) => {
            check.error = Some(error.to_string());
            (check, String::new())
        }
    }
}

async fn route_still_fails(client: &reqwest::Client, url: &str) -> bool {
    match client.get(url).send().await {
        Ok(response) => response.status().is_client_error() || response.status().is_server_error(),
        Err(_) => true,
    }
}

/// Remove secrets from report-only steps without changing the original replay input.
fn sanitize_report_locator(locator: &mut Locator, sanitizer: &SecuritySanitizer) {
    match locator {
        Locator::TestId(text)
        | Locator::Selector(text)
        | Locator::Text(text)
        | Locator::Placeholder(text) => *text = sanitizer.sanitize(text),
        Locator::Role { role, name } => {
            *role = sanitizer.sanitize(role);
            *name = sanitizer.sanitize(name);
        }
    }
}

fn sanitize_report_action(action: &mut E2eAction, sanitizer: &SecuritySanitizer) {
    match action {
        E2eAction::Fill { locator, value } | E2eAction::Select { locator, value } => {
            *value = "[REDACTED_FORM_VALUE]".into();
            sanitize_report_locator(locator, sanitizer);
        }
        E2eAction::FillSecret {
            locator,
            secret_name,
            value,
        } => {
            *value = "[REDACTED_FORM_VALUE]".into();
            *secret_name = sanitizer.sanitize(secret_name);
            sanitize_report_locator(locator, sanitizer);
        }
        E2eAction::Click { locator }
        | E2eAction::Check { locator, .. }
        | E2eAction::AssertVisible { locator } => sanitize_report_locator(locator, sanitizer),
        E2eAction::AssertText {
            locator,
            expected_text,
        } => {
            sanitize_report_locator(locator, sanitizer);
            *expected_text = sanitizer.sanitize(expected_text);
        }
        E2eAction::Navigate { url } => *url = sanitizer.sanitize(url),
        E2eAction::AssertUrl { expected_pattern } => {
            *expected_pattern = sanitizer.sanitize(expected_pattern);
        }
        E2eAction::AssertStatusCode { .. } => {}
    }
}

/// Autonomous End-to-End Error Finder and Causal Delta Minimizer.
pub struct E2eErrorFinder {
    pub normalizer: SemanticNormalizer,
    pub sanitizer: SecuritySanitizer,
    pub pruner: DomPruner,
}

impl Default for E2eErrorFinder {
    fn default() -> Self {
        Self::new()
    }
}

impl E2eErrorFinder {
    pub fn new() -> Self {
        Self {
            normalizer: SemanticNormalizer::new(),
            sanitizer: SecuritySanitizer::new(),
            pruner: DomPruner::default(),
        }
    }

    /// Perform Delta Debugging (ddmin) to minimize a failing sequence of E2E actions
    /// down to the 1-minimal subsequence that still reproduces the failure.
    pub async fn minimize_failing_sequence<F, Fut>(
        &self,
        full_sequence: &[E2eAction],
        mut failure_oracle: F,
    ) -> Vec<E2eAction>
    where
        F: FnMut(Vec<E2eAction>) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        if full_sequence.is_empty() {
            return Vec::new();
        }

        // If even the full sequence doesn't fail, return as is
        if !failure_oracle(full_sequence.to_vec()).await {
            return full_sequence.to_vec();
        }

        // Separate leading Navigate action (if any) as an anchor
        let (prefix, mut to_minimize) =
            if matches!(full_sequence.first(), Some(E2eAction::Navigate { .. })) {
                (vec![full_sequence[0].clone()], full_sequence[1..].to_vec())
            } else {
                (Vec::new(), full_sequence.to_vec())
            };

        if to_minimize.is_empty() {
            return prefix;
        }

        let mut granularity = 2;

        while to_minimize.len() >= 2 {
            let n = to_minimize.len();
            let chunk_size = n.div_ceil(granularity);
            let mut reduced = false;

            // Try each complement (removing a chunk)
            for i in (0..n).step_by(chunk_size) {
                let end = (i + chunk_size).min(n);
                let mut candidate_body = Vec::new();
                candidate_body.extend_from_slice(&to_minimize[..i]);
                candidate_body.extend_from_slice(&to_minimize[end..]);

                let mut candidate = prefix.clone();
                candidate.extend(candidate_body.clone());

                if candidate.len() < (prefix.len() + to_minimize.len())
                    && failure_oracle(candidate).await
                {
                    to_minimize = candidate_body;
                    granularity = (granularity - 1).max(2);
                    reduced = true;
                    break;
                }
            }

            if !reduced {
                if granularity >= to_minimize.len() {
                    break; // 1-minimal reached!
                }
                granularity = (granularity * 2).min(to_minimize.len());
            }
        }

        let mut result = prefix;
        result.extend(to_minimize);
        result
    }

    /// Bounded breadth-first exploration of same-origin linked routes.
    ///
    /// Fetches the root, then links discovered on fetched pages, up to
    /// `depth` hops and [`MAX_EXPLORED_ROUTES`] total checks. Redirects are
    /// not followed, so a same-origin page cannot bounce the crawl off-site.
    /// With `causal`, reproduced failures are minimized with ddmin against
    /// a live oracle that re-fetches candidate routes.
    pub async fn explore_routes(
        &self,
        root_url: &str,
        depth: usize,
        causal: bool,
    ) -> RouteExploration {
        let mut report = RouteExploration {
            checks: Vec::new(),
            failures: Vec::new(),
            truncated: false,
            root_html: String::new(),
            first_failure_html: String::new(),
            causal_ran: false,
            minimized_steps: Vec::new(),
        };
        let Ok(root) = Url::parse(root_url) else {
            report.checks.push(RouteCheck {
                url: root_url.to_string(),
                depth: 0,
                status: None,
                error: Some("invalid target URL".to_string()),
            });
            report.failures = report.checks.clone();
            return report;
        };
        let client = match reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(client) => client,
            Err(error) => {
                report.checks.push(RouteCheck {
                    url: root_url.to_string(),
                    depth: 0,
                    status: None,
                    error: Some(error.to_string()),
                });
                report.failures = report.checks.clone();
                return report;
            }
        };

        let mut visited: HashSet<String> = HashSet::new();
        let mut frontier: VecDeque<(Url, usize)> = VecDeque::new();
        visited.insert(root.as_str().to_string());
        frontier.push_back((root.clone(), 0));

        while let Some((url, level)) = frontier.pop_front() {
            if report.checks.len() >= MAX_EXPLORED_ROUTES {
                report.truncated = true;
                break;
            }
            let (check, html) = fetch_route(&client, &url, level).await;
            if check.url == root.as_str() {
                report.root_html = html.clone();
            }
            if check.is_failure() && report.first_failure_html.is_empty() {
                report.first_failure_html = html.clone();
            }
            if check.is_failure() {
                report.failures.push(check.clone());
            }
            report.checks.push(check);
            if level < depth {
                for link in extract_same_origin_links(&html, &url) {
                    if visited.insert(link.as_str().to_string()) {
                        frontier.push_back((link, level + 1));
                    }
                }
            }
        }
        if !frontier.is_empty() && report.checks.len() >= MAX_EXPLORED_ROUTES {
            report.truncated = true;
        }

        if causal && !report.failures.is_empty() {
            let mut sequence = vec![E2eAction::Navigate {
                url: root.as_str().to_string(),
            }];
            sequence.extend(report.failures.iter().map(|failure| E2eAction::Navigate {
                url: failure.url.clone(),
            }));
            let oracle_client = client.clone();
            report.minimized_steps = self
                .minimize_failing_sequence(&sequence, move |steps| {
                    let oracle_client = oracle_client.clone();
                    async move {
                        // The oracle holds only if a non-anchor navigation still fails live.
                        for step in steps.iter().skip(1) {
                            if let E2eAction::Navigate { url } = step
                                && route_still_fails(&oracle_client, url).await
                            {
                                return true;
                            }
                        }
                        false
                    }
                })
                .await;
            report.causal_ran = true;
        }
        report
    }

    /// Build a complete, evidence-gated E2eFinding from failure artifacts.
    #[allow(clippy::too_many_arguments)]
    pub fn create_finding(
        &self,
        title: &str,
        route: &str,
        failure_signature: &str,
        minimal_steps: Vec<E2eAction>,
        failing_index: usize,
        source_file: Option<&str>,
        suggested_fix: Option<&str>,
        raw_dom: &str,
    ) -> E2eFinding {
        let cleaned_dom = self.pruner.clean_raw_html(raw_dom);
        let sanitized_dom = self.sanitizer.sanitize(&cleaned_dom);
        let mut report_steps = minimal_steps;
        for step in &mut report_steps {
            sanitize_report_action(step, &self.sanitizer);
        }

        E2eFinding {
            id: uuid::Uuid::new_v4().to_string(),
            title: self.sanitizer.sanitize(title),
            severity: FindingSeverity::Blocker,
            route: self.sanitizer.sanitize(route),
            failure_signature: self.sanitizer.sanitize(failure_signature),
            minimal_repro_steps: report_steps,
            failing_action_index: failing_index,
            localized_source_file: source_file.map(|s| self.sanitizer.sanitize(s)),
            suggested_fix_diff: suggested_fix.map(|s| self.sanitizer.sanitize(s)),
            sanitized_dom_snippet: sanitized_dom,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::e2e::actions::Locator;

    #[tokio::test]
    async fn test_ddmin_minimizes_failing_action_sequence() {
        let finder = E2eErrorFinder::new();

        // 5 steps, but only Navigate + Step 3 (Click Checkout) causes the failure
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/cart".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#banner-close".to_string()),
            },
            E2eAction::Fill {
                locator: Locator::Selector("#promo".to_string()),
                value: "FREE".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#checkout-btn".to_string()),
            },
            E2eAction::Click {
                locator: Locator::Selector("#footer-link".to_string()),
            },
        ];

        let minimal = finder
            .minimize_failing_sequence(&full_steps, |steps| async move {
                // Fails only if #checkout-btn is clicked
                steps.iter().any(|s| matches!(s, E2eAction::Click { locator: Locator::Selector(sel) } if sel == "#checkout-btn"))
            })
            .await;

        assert!(minimal.len() < full_steps.len());
        assert!(minimal.iter().any(|s| matches!(s, E2eAction::Click { locator: Locator::Selector(sel) } if sel == "#checkout-btn")));
        assert!(matches!(minimal.first(), Some(E2eAction::Navigate { .. })));
    }

    #[test]
    fn finding_reports_never_serialize_raw_form_action_values() {
        let finder = E2eErrorFinder::new();
        let actions = vec![
            E2eAction::Fill {
                locator: Locator::Selector("#email".into()),
                value: "TEST_ONLY_ACTION_EMAIL".into(),
            },
            E2eAction::FillSecret {
                locator: Locator::Selector("#password".into()),
                secret_name: "password".into(),
                value: "TEST_ONLY_ACTION_PASSWORD".into(),
            },
            E2eAction::Select {
                locator: Locator::Selector("#account".into()),
                value: "TEST_ONLY_ACTION_SELECT".into(),
            },
        ];
        let finding = finder.create_finding(
            "Form submission failed", "/settings", "Validation error",
            actions, 0, None, None,
            r#"<input value="TEST_ONLY_RAW_DOM" type="password"><textarea>TEST_ONLY_TEXTAREA</textarea>"#,
        );
        let serialized = serde_json::to_string(&finding).unwrap();
        let markdown = finding.to_markdown();
        for marker in [
            "TEST_ONLY_ACTION_EMAIL",
            "TEST_ONLY_ACTION_PASSWORD",
            "TEST_ONLY_ACTION_SELECT",
            "TEST_ONLY_RAW_DOM",
            "TEST_ONLY_TEXTAREA",
        ] {
            assert!(!serialized.contains(marker), "finding retained {marker}");
            assert!(!markdown.contains(marker), "report exposed {marker}");
        }
        assert!(markdown.contains("Form submission failed"));
    }

    #[test]
    fn report_rendering_redacts_deserialized_unsafe_action_values() {
        let finder = E2eErrorFinder::new();
        let mut finding = finder.create_finding(
            "Form error",
            "/form",
            "Expected validation",
            vec![],
            0,
            None,
            None,
            "",
        );
        finding.minimal_repro_steps.push(E2eAction::Fill {
            locator: Locator::Selector("#secret".into()),
            value: "TEST_ONLY_DESERIALIZED_VALUE".into(),
        });
        finding.sanitized_dom_snippet =
            r#"<textarea>TEST_ONLY_DESERIALIZED_TEXTAREA</textarea>"#.into();
        let report = finding.to_markdown();
        assert!(!report.contains("TEST_ONLY_DESERIALIZED_VALUE"));
        assert!(!report.contains("TEST_ONLY_DESERIALIZED_TEXTAREA"));
    }

    #[test]
    fn test_finding_to_markdown_formatting() {
        let finder = E2eErrorFinder::new();
        let finding = finder.create_finding(
            "Checkout Button Intercepted by Hidden Overlay",
            "/checkout",
            "ElementNotInteractable: Element is covered by .overlay",
            vec![
                E2eAction::Navigate {
                    url: "/checkout".to_string(),
                },
                E2eAction::Click {
                    locator: Locator::TestId("pay-now".to_string()),
                },
            ],
            1,
            Some("src/components/CheckoutModal.tsx"),
            Some("pointer-events: none;"),
            r#"<div class="overlay"></div><button data-testid="pay-now">Pay</button>"#,
        );

        let md = finding.to_markdown();
        assert!(md.contains("🔴 BLOCKER Checkout Button Intercepted by Hidden Overlay"));
        assert!(md.contains("src/components/CheckoutModal.tsx"));
        assert!(md.contains("```suggestion\npointer-events: none;\n```"));
    }
}
