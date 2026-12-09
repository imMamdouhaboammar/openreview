use crate::error::{AppError, Result};
use serde::{Deserialize, Serialize};

/// Target locator for UI interactions.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Locator {
    /// Target by data-testid attribute.
    TestId(String),
    /// Target by role and accessible name (e.g. role="button", name="Submit").
    Role { role: String, name: String },
    /// Target by CSS selector or ID.
    Selector(String),
    /// Target by visible text content.
    Text(String),
    /// Target by input placeholder.
    Placeholder(String),
}

/// First-class actions executable in an E2E step.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum E2eAction {
    /// Navigate to a specific URL or relative path.
    Navigate { url: String },
    /// Click an element, with automatic multi-layer piercing through styled wrappers.
    Click { locator: Locator },
    /// Type plain text into an input field.
    Fill { locator: Locator, value: String },
    /// Type sensitive text with fail-closed credential masking.
    FillSecret {
        locator: Locator,
        secret_name: String,
        value: String,
    },
    /// Toggle a checkbox or radio button (piercing styled spans).
    Check { locator: Locator, checked: bool },
    /// Select an option in a dropdown.
    Select { locator: Locator, value: String },
    /// Assert that the current URL matches an expected literal path exactly, or a
    /// regex pattern when the expected value is prefixed with `regex:` (Fixes #1514).
    AssertUrl { expected_pattern: String },
    /// Assert that an HTTP status code matches.
    AssertStatusCode { expected_status: u16 },
    /// Assert that an element is visible on screen.
    AssertVisible { locator: Locator },
    /// Assert that an element contains expected normalized text.
    AssertText {
        locator: Locator,
        expected_text: String,
    },
}

/// Result of executing an action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActionResult {
    pub success: bool,
    pub action_name: String,
    pub error_message: Option<String>,
    pub pierced_wrapper: bool,
    pub duration_ms: u64,
}

/// Multi-layer element piercing inspector.
/// Identifies when target elements are hidden behind styled UI wrappers
/// (e.g. Element Plus, Radix, Headless UI, SVG overlay backdrops) and resolves the effective target.
#[derive(Debug, Clone, Default)]
pub struct ActionEngine;

impl ActionEngine {
    pub fn new() -> Self {
        Self
    }

    /// Check if target HTML element is intercepted by a styled wrapper span or overlay,
    /// and resolve the effective dispatch target (piercing the wrapper).
    pub fn resolve_pierced_target(&self, html_snippet: &str) -> (String, bool) {
        // Detect styled radio/checkbox pattern: <label class="el-radio">...<input type="radio" style="display:none">...<span class="el-radio__inner">
        if html_snippet.contains("el-radio") || html_snippet.contains("el-checkbox") {
            return (
                "input[type=\"radio\"], input[type=\"checkbox\"]".to_string(),
                true,
            );
        }

        // Detect Radix / Headless UI hidden input wrappers
        if html_snippet.contains("data-radix-") || html_snippet.contains("data-headlessui-") {
            return ("[data-state], input".to_string(), true);
        }

        // Detect SVG backdrop intercepting clicks: <svg class="backdrop"> or pointer-events: none
        if html_snippet.contains("<svg") && html_snippet.contains("pointer-events") {
            return ("svg > *, [data-interactive=\"true\"]".to_string(), true);
        }

        ("direct".to_string(), false)
    }

    /// Validate URL assertion against the actual active URL.
    ///
    /// Matching modes:
    /// - `regex:<pattern>`: the pattern is compiled as a regex and matched against the
    ///   normalized path of the current URL; an invalid pattern fails with a clear error.
    /// - Otherwise the expected value is a literal path (or full URL) that must equal
    ///   the current URL's normalized path exactly. The query string is compared only
    ///   when the expected value itself contains one (query matching is opt-in).
    ///
    /// Empty patterns are rejected instead of silently matching every URL.
    pub fn verify_url_assertion(&self, current_url: &str, expected_pattern: &str) -> Result<()> {
        let expected = expected_pattern.trim();
        if expected.is_empty() {
            return Err(AppError::Workflow(
                "URL assertion failed: expected pattern must not be empty".to_string(),
            ));
        }
        let fail = || {
            AppError::Workflow(format!(
                "URL assertion failed: current URL '{current_url}' does not match expected pattern '{expected_pattern}'"
            ))
        };
        if let Some(pattern) = expected.strip_prefix("regex:") {
            if pattern.is_empty() {
                return Err(AppError::Workflow(
                    "URL assertion failed: regex pattern must not be empty".to_string(),
                ));
            }
            let regex = regex::Regex::new(pattern).map_err(|e| {
                AppError::Workflow(format!("Invalid URL regex pattern '{pattern}': {e}"))
            })?;
            let (_, path, _) = split_url(current_url);
            return if regex.is_match(&normalize_path(&path)) {
                Ok(())
            } else {
                Err(fail())
            };
        }
        let (expected_origin, expected_path, expected_query) = split_url(expected);
        let (current_origin, current_path, current_query) = split_url(current_url);
        let origin_matches = expected_origin.is_empty() || expected_origin == current_origin;
        // Query matching is opt-in: only compare when the expected value carries a query.
        let query_matches = expected_query.is_none() || expected_query == current_query;
        if origin_matches
            && query_matches
            && normalize_path(&expected_path) == normalize_path(&current_path)
        {
            Ok(())
        } else {
            Err(fail())
        }
    }
}

/// Split a URL or bare path into (origin, path, query), dropping any fragment.
/// The origin is `scheme://authority` and is empty for bare paths.
fn split_url(url: &str) -> (String, String, Option<String>) {
    let without_fragment = url.split('#').next().unwrap_or("");
    let (head, query) = match without_fragment.split_once('?') {
        Some((head, query)) => (head, Some(query.to_string())),
        None => (without_fragment, None),
    };
    if let Some((scheme, rest)) = head.split_once("://") {
        match rest.find('/') {
            Some(idx) => (
                format!("{scheme}://{}", &rest[..idx]),
                rest[idx..].to_string(),
                query,
            ),
            None => (head.to_string(), "/".to_string(), query),
        }
    } else {
        (String::new(), head.to_string(), query)
    }
}

/// Normalize a path for exact comparison: force a leading slash and drop trailing
/// slashes, keeping the root path as `/`.
fn normalize_path(path: &str) -> String {
    let with_slash = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let trimmed = with_slash.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolves_pierced_element_plus_radio_wrappers() {
        let engine = ActionEngine::new();
        let snippet = r#"<label class="el-radio"><span class="el-radio__input"><input type="radio" value="pro" style="display:none"></span><span class="el-radio__label">Pro Plan</span></label>"#;
        let (target, pierced) = engine.resolve_pierced_target(snippet);
        assert!(pierced);
        assert_eq!(target, "input[type=\"radio\"], input[type=\"checkbox\"]");
    }

    #[test]
    fn test_resolves_radix_headless_wrappers() {
        let engine = ActionEngine::new();
        let snippet = r#"<button data-radix-switch data-state="unchecked"><span data-radix-thumb></span></button>"#;
        let (target, pierced) = engine.resolve_pierced_target(snippet);
        assert!(pierced);
        assert_eq!(target, "[data-state], input");
    }

    #[test]
    fn test_verifies_url_assertion() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/billing",
                    "/settings/billing"
                )
                .is_ok()
        );
        assert!(
            engine
                .verify_url_assertion("https://app.example.com/dashboard", "/settings/billing")
                .is_err()
        );
    }

    #[test]
    fn test_url_assertion_rejects_longer_path_with_same_prefix() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/billing-old",
                    "/settings/billing"
                )
                .is_err()
        );
    }

    #[test]
    fn test_url_assertion_rejects_match_inside_query_value() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/search?q=/settings/billing",
                    "/settings/billing"
                )
                .is_err()
        );
    }

    #[test]
    fn test_url_assertion_ignores_query_unless_expected_includes_one() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/billing?tab=2",
                    "/settings/billing"
                )
                .is_ok()
        );
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/search?q=billing",
                    "/search?q=billing"
                )
                .is_ok()
        );
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/search?q=other",
                    "/search?q=billing"
                )
                .is_err()
        );
    }

    #[test]
    fn test_url_assertion_normalizes_trailing_slash() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/billing/",
                    "/settings/billing"
                )
                .is_ok()
        );
    }

    #[test]
    fn test_url_assertion_regex_matches_dynamic_route() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/42",
                    r"regex:/settings/\d+$"
                )
                .is_ok()
        );
        assert!(
            engine
                .verify_url_assertion(
                    "https://app.example.com/settings/abc",
                    r"regex:/settings/\d+$"
                )
                .is_err()
        );
    }

    #[test]
    fn test_url_assertion_invalid_regex_fails_clearly() {
        let engine = ActionEngine::new();
        let err = engine
            .verify_url_assertion("https://app.example.com/settings/42", "regex:/settings/([")
            .unwrap_err();
        assert!(
            err.to_string().contains("Invalid URL regex"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_url_assertion_rejects_empty_pattern() {
        let engine = ActionEngine::new();
        assert!(
            engine
                .verify_url_assertion("https://app.example.com/settings/billing", "")
                .is_err()
        );
        assert!(
            engine
                .verify_url_assertion("https://app.example.com/settings/billing", "regex:")
                .is_err()
        );
    }
}
