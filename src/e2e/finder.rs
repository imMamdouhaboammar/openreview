use crate::e2e::actions::{E2eAction, Locator};
use crate::e2e::normalizer::SemanticNormalizer;
use crate::e2e::pruner::DomPruner;
use crate::e2e::security::SecuritySanitizer;
use serde::{Deserialize, Serialize};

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

/// A minimized failing sequence plus whether its 1-minimality was verified
/// against the failure oracle (see
/// [`E2eErrorFinder::minimize_failing_sequence_verified`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimizedSequence {
    pub sequence: Vec<E2eAction>,
    pub verified_minimal: bool,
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
    ///
    /// The returned sequence is only known to be 1-minimal when the full
    /// sequence reproduced the failure; use
    /// [`Self::minimize_failing_sequence_verified`] when the caller needs
    /// that proof status instead of assuming it.
    pub async fn minimize_failing_sequence<F, Fut>(
        &self,
        full_sequence: &[E2eAction],
        failure_oracle: F,
    ) -> Vec<E2eAction>
    where
        F: FnMut(Vec<E2eAction>) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        self.minimize_failing_sequence_verified(full_sequence, failure_oracle)
            .await
            .sequence
    }

    /// Minimize like [`Self::minimize_failing_sequence`], but also report
    /// whether the result is a verified 1-minimal reproducer.
    ///
    /// A leading `Navigate` action is an intentional fixed anchor: it is
    /// never a removal candidate, and 1-minimality is proven over the
    /// remaining actions only. `verified_minimal` is `false` when the
    /// supplied sequence does not reproduce the failure — such a baseline
    /// is returned unchanged and must not be reported as 1-minimal.
    pub async fn minimize_failing_sequence_verified<F, Fut>(
        &self,
        full_sequence: &[E2eAction],
        mut failure_oracle: F,
    ) -> MinimizedSequence
    where
        F: FnMut(Vec<E2eAction>) -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        if full_sequence.is_empty() {
            return MinimizedSequence {
                sequence: Vec::new(),
                verified_minimal: false,
            };
        }

        // An unverified baseline proves nothing about minimality.
        if !failure_oracle(full_sequence.to_vec()).await {
            return MinimizedSequence {
                sequence: full_sequence.to_vec(),
                verified_minimal: false,
            };
        }

        // Separate leading Navigate action (if any) as a fixed anchor
        let (prefix, mut to_minimize) =
            if matches!(full_sequence.first(), Some(E2eAction::Navigate { .. })) {
                (vec![full_sequence[0].clone()], full_sequence[1..].to_vec())
            } else {
                (Vec::new(), full_sequence.to_vec())
            };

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
                    break;
                }
                granularity = (granularity * 2).min(to_minimize.len());
            }
        }

        // Final validation: the chunk loop stops at a singleton body without
        // ever testing its removal, so prove 1-minimality action by action.
        let mut i = 0;
        while i < to_minimize.len() {
            let mut candidate_body = to_minimize.clone();
            candidate_body.remove(i);
            let mut candidate = prefix.clone();
            candidate.extend(candidate_body.iter().cloned());
            // An empty sequence cannot reproduce anything; never reduce to it.
            if !candidate.is_empty() && failure_oracle(candidate).await {
                to_minimize = candidate_body;
            } else {
                i += 1;
            }
        }

        let mut result = prefix;
        result.extend(to_minimize);
        MinimizedSequence {
            sequence: result,
            verified_minimal: true,
        }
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

    #[tokio::test]
    async fn test_ddmin_validates_singleton_body_removal() {
        let finder = E2eErrorFinder::new();

        // Navigation alone reproduces the failure; the trailing Click is noise.
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/checkout".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#optional-banner".to_string()),
            },
        ];

        let minimal = finder
            .minimize_failing_sequence(&full_steps, |steps| async move {
                steps
                    .iter()
                    .any(|s| matches!(s, E2eAction::Navigate { .. }))
            })
            .await;

        assert_eq!(minimal.len(), 1);
        assert!(matches!(minimal.first(), Some(E2eAction::Navigate { .. })));
    }

    #[tokio::test]
    async fn test_ddmin_singleton_proof_marks_navigation_only_result_verified() {
        let finder = E2eErrorFinder::new();
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/checkout".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#optional-banner".to_string()),
            },
        ];

        let result = finder
            .minimize_failing_sequence_verified(&full_steps, |steps| async move {
                steps
                    .iter()
                    .any(|s| matches!(s, E2eAction::Navigate { .. }))
            })
            .await;

        assert_eq!(result.sequence.len(), 1);
        assert!(result.verified_minimal);
    }

    #[tokio::test]
    async fn test_ddmin_retains_essential_singleton_action() {
        let finder = E2eErrorFinder::new();
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/checkout".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#pay-now".to_string()),
            },
        ];

        let result = finder
            .minimize_failing_sequence_verified(&full_steps, |steps| async move {
                // Fails only when the essential Click is present
                steps.iter().any(|s| {
                    matches!(s, E2eAction::Click { locator: Locator::Selector(sel) } if sel == "#pay-now")
                })
            })
            .await;

        assert_eq!(result.sequence.len(), 2);
        assert!(matches!(
            result.sequence.get(1),
            Some(E2eAction::Click { locator: Locator::Selector(sel) }) if sel == "#pay-now"
        ));
        assert!(result.verified_minimal);
    }

    #[tokio::test]
    async fn test_ddmin_chunk_reduction_to_removable_singleton_is_validated() {
        let finder = E2eErrorFinder::new();
        // Chunk removal can shrink the body straight to one action; that
        // survivor must still face the singleton-removal check.
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/checkout".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#a".to_string()),
            },
            E2eAction::Click {
                locator: Locator::Selector("#b".to_string()),
            },
            E2eAction::Click {
                locator: Locator::Selector("#c".to_string()),
            },
        ];

        let result = finder
            .minimize_failing_sequence_verified(&full_steps, |steps| async move {
                steps
                    .iter()
                    .any(|s| matches!(s, E2eAction::Navigate { .. }))
            })
            .await;

        assert_eq!(result.sequence.len(), 1);
        assert!(result.verified_minimal);
    }

    #[tokio::test]
    async fn test_ddmin_empty_body_navigation_only_sequence() {
        let finder = E2eErrorFinder::new();
        let full_steps = vec![E2eAction::Navigate {
            url: "/down".to_string(),
        }];

        let result = finder
            .minimize_failing_sequence_verified(
                &full_steps,
                |steps| async move { !steps.is_empty() },
            )
            .await;

        assert_eq!(result.sequence.len(), 1);
        assert!(result.verified_minimal);
    }

    #[tokio::test]
    async fn test_ddmin_non_reproducing_baseline_is_not_verified_minimal() {
        let finder = E2eErrorFinder::new();
        let full_steps = vec![
            E2eAction::Navigate {
                url: "/ok".to_string(),
            },
            E2eAction::Click {
                locator: Locator::Selector("#fine".to_string()),
            },
        ];

        let result = finder
            .minimize_failing_sequence_verified(&full_steps, |_steps| async move { false })
            .await;

        // Returned unchanged, with no verified minimality claim.
        assert_eq!(result.sequence, full_steps);
        assert!(!result.verified_minimal);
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
