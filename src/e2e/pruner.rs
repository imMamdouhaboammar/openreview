use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

static SCRIPT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<script[^>]*>.*?</script>").expect("valid script regex"));

static STYLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<style[^>]*>.*?</style>").expect("valid style regex"));

static NOSCRIPT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<noscript[^>]*>.*?</noscript>").expect("valid noscript regex")
});

static HTML_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid comment regex"));

static SVG_BODY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<svg([^>]*)>.*?</svg>").expect("valid svg regex"));

/// HTML void elements never have a closing tag or inner content.
const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// One opening tag found by [`scan_tags`], with its raw attributes and inner HTML.
/// `start..end` spans the whole element, from its opening `<` to just past the
/// closing tag's `>` (or just past the opening tag for void/self-closing ones).
struct ScannedTag<'a> {
    tag: String,
    attrs: &'a str,
    inner: &'a str,
    start: usize,
    end: usize,
}

/// Find the start of the closing tag matching the element whose content begins
/// at `from`, counting nested elements with the same tag name.
fn matching_close_start(lower: &str, from: usize, tag: &str) -> usize {
    let bytes = lower.as_bytes();
    let mut depth = 1usize;
    let mut pos = from;
    while let Some(lt) = lower[pos..].find('<').map(|rel| pos + rel) {
        let is_close = bytes.get(lt + 1) == Some(&b'/');
        let name_start = if is_close { lt + 2 } else { lt + 1 };
        let mut name_end = name_start;
        while name_end < bytes.len() && bytes[name_end].is_ascii_alphanumeric() {
            name_end += 1;
        }
        if lower[name_start..name_end] == *tag {
            if is_close {
                depth -= 1;
                if depth == 0 {
                    return lt;
                }
            } else if let Some(gt) = lower[name_end..].find('>').map(|rel| name_end + rel) {
                // A self-closing nested tag does not open a new nesting level.
                if bytes[gt - 1] != b'/' {
                    depth += 1;
                }
            }
        }
        pos = lt + 1;
    }
    lower.len()
}

/// Scan every opening tag in document order. Descendants are scanned too: the
/// scan resumes at each element's content, not after its closing tag, so
/// nested interactive elements are never swallowed by an ancestor's match.
fn scan_tags<'a>(html: &'a str, lower: &str) -> Vec<ScannedTag<'a>> {
    let bytes = lower.as_bytes();
    let mut tags = Vec::new();
    let mut pos = 0;
    while let Some(lt) = lower[pos..].find('<').map(|rel| pos + rel) {
        let name_start = lt + 1;
        if name_start >= bytes.len() || !bytes[name_start].is_ascii_alphabetic() {
            pos = lt + 1;
            continue;
        }
        let mut name_end = name_start;
        while name_end < bytes.len() && bytes[name_end].is_ascii_alphanumeric() {
            name_end += 1;
        }
        let tag = &lower[name_start..name_end];

        // Find the '>' ending this opening tag, ignoring '>' inside quoted values.
        let mut gt = None;
        let mut quote = 0u8;
        let mut i = name_end;
        while i < bytes.len() {
            let b = bytes[i];
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                quote = b;
            } else if b == b'>' {
                gt = Some(i);
                break;
            }
            i += 1;
        }
        let Some(gt) = gt else { break };

        let attrs = &html[name_end..gt];
        let content_start = gt + 1;
        let (inner, end) = if attrs.trim_end().ends_with('/') || VOID_TAGS.contains(&tag) {
            ("", content_start)
        } else {
            let close_start = matching_close_start(lower, content_start, tag);
            let end = lower[close_start..]
                .find('>')
                .map(|rel| close_start + rel + 1)
                .unwrap_or(lower.len());
            (&html[content_start..close_start], end)
        };
        tags.push(ScannedTag {
            tag: tag.to_string(),
            attrs,
            inner,
            start: lt,
            end,
        });
        pos = content_start;
    }
    tags
}

/// Remove hidden elements (with their content) from an HTML fragment, so an
/// ancestor's text snippet never leaks text the page does not show.
fn strip_hidden_subtrees(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    for scanned in scan_tags(html, &lower) {
        if scanned.start < cursor {
            continue; // inside a hidden subtree already removed
        }
        if HIDDEN_RE.is_match(scanned.attrs) {
            out.push_str(&html[cursor..scanned.start]);
            cursor = scanned.end;
        }
    }
    out.push_str(&html[cursor..]);
    out
}

static ROLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\brole=["']([^"']+)["']"#).expect("valid role regex"));

static ARIA_LABEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\baria-label=["']([^"']+)["']"#).expect("valid aria-label regex")
});

static ID_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bid=["']([^"']+)["']"#).expect("valid id regex"));

static TESTID_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bdata-testid=["']([^"']+)["']"#).expect("valid testid regex"));

static TYPE_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\btype=["']([^"']+)["']"#).expect("valid type regex"));

static NAME_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bname=["']([^"']+)["']"#).expect("valid name regex"));

static VALUE_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bvalue=["']([^"']+)["']"#).expect("valid value regex"));

static PLACEHOLDER_ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bplaceholder=["']([^"']+)["']"#).expect("valid placeholder regex")
});

static HIDDEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(hidden|aria-hidden=["']true["']|style=["'][^"']*(?:display:\s*none|visibility:\s*hidden)[^"']*["'])"#)
        .expect("valid hidden regex")
});

static STRIP_TAGS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>").expect("valid strip tags regex"));

/// A compact, semantic representation of an interactive or informational node.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SemanticElement {
    pub id: usize,
    pub tag: String,
    pub role: Option<String>,
    pub name: Option<String>,
    pub text: String,
    pub test_id: Option<String>,
    pub input_type: Option<String>,
    pub value: Option<String>,
    pub placeholder: Option<String>,
}

impl SemanticElement {
    pub fn to_compact_string(&self) -> String {
        let role_or_tag = self.role.as_deref().unwrap_or(&self.tag);
        let mut desc = format!("[{}] {}", self.id, role_or_tag);

        if !self.text.is_empty() {
            desc.push_str(&format!(" \"{}\"", self.text));
        } else if let Some(name) = &self.name {
            desc.push_str(&format!(" \"{name}\""));
        }

        if let Some(placeholder) = &self.placeholder {
            desc.push_str(&format!(" (placeholder: \"{placeholder}\")"));
        }

        if let Some(test_id) = &self.test_id {
            desc.push_str(&format!(" [data-testid=\"{test_id}\"]"));
        }

        if self.value.as_deref().is_some_and(|value| !value.is_empty()) {
            // A form value may contain arbitrary private data, regardless of type.
            desc.push_str(" (value: \"[REDACTED_FORM_VALUE]\")");
        }

        desc
    }
}

/// Prunes bloated raw HTML DOM into an ultra-lean, token-efficient semantic tree.
#[derive(Debug, Clone)]
pub struct DomPruner {
    pub max_nodes: usize,
    pub max_token_estimate: usize,
}

impl Default for DomPruner {
    fn default() -> Self {
        Self {
            max_nodes: 250,
            max_token_estimate: 2500,
        }
    }
}

impl DomPruner {
    pub fn new(max_nodes: usize, max_token_estimate: usize) -> Self {
        Self {
            max_nodes,
            max_token_estimate,
        }
    }

    /// Clean raw HTML by stripping scripts, styles, SVG internals, and comments.
    pub fn clean_raw_html(&self, html: &str) -> String {
        let no_comments = HTML_COMMENT_RE.replace_all(html, "");
        let no_scripts = SCRIPT_RE.replace_all(&no_comments, "");
        let no_styles = STYLE_RE.replace_all(&no_scripts, "");
        let no_noscript = NOSCRIPT_RE.replace_all(&no_styles, "");
        // Preserve svg tags as single interactive elements without inner path bloat
        let compact_svg = SVG_BODY_RE.replace_all(&no_noscript, "<svg$1 data-icon=\"true\"></svg>");
        compact_svg.to_string()
    }

    /// Extract interactive and semantic elements from HTML.
    pub fn extract_semantic_tree(&self, html: &str) -> Vec<SemanticElement> {
        let cleaned = self.clean_raw_html(html);
        let mut elements = Vec::new();
        let mut id_counter = 1;
        let sanitizer = crate::e2e::SecuritySanitizer::new();

        let interactive_tags = [
            "button", "a", "input", "select", "textarea", "form", "option", "summary", "dialog",
            "h1", "h2", "h3", "h4", "h5", "h6", "nav", "main", "header", "footer", "p", "li",
        ];

        // ASCII-lowercased copy for case-insensitive tag matching; byte
        // offsets are identical to `cleaned`, so slices stay aligned.
        let lower = cleaned.to_ascii_lowercase();

        // End offsets of hidden elements seen so far: nothing inside a hidden
        // subtree is extracted, matching the page's visible content.
        let mut hidden_ends: Vec<usize> = Vec::new();

        for scanned in scan_tags(&cleaned, &lower) {
            if elements.len() >= self.max_nodes {
                break;
            }

            if hidden_ends.iter().any(|&end| scanned.start < end) {
                continue;
            }

            let tag = scanned.tag;
            let attrs = scanned.attrs;
            let inner = scanned.inner;

            // Skip hidden elements
            if HIDDEN_RE.is_match(attrs) {
                hidden_ends.push(scanned.end);
                continue;
            }

            let role = ROLE_RE.captures(attrs).map(|c| c[1].to_string());
            let is_interactive = interactive_tags.contains(&tag.as_str())
                || role.is_some()
                || attrs.contains("onclick")
                || attrs.contains("data-testid");

            if !is_interactive && inner.trim().is_empty() {
                continue;
            }

            let test_id = TESTID_ATTR_RE.captures(attrs).map(|c| c[1].to_string());
            let input_type = TYPE_ATTR_RE.captures(attrs).map(|c| c[1].to_string());
            // Preserve only the fact that a value exists, never its contents.
            let value = VALUE_ATTR_RE
                .captures(attrs)
                .map(|_| "[REDACTED_FORM_VALUE]".to_string());
            let placeholder = PLACEHOLDER_ATTR_RE
                .captures(attrs)
                .map(|c| c[1].to_string());
            let name = ARIA_LABEL_RE
                .captures(attrs)
                .or_else(|| NAME_ATTR_RE.captures(attrs))
                .or_else(|| ID_ATTR_RE.captures(attrs))
                .map(|c| c[1].to_string());

            // Extract plain text snippet from visible content only, collapsing
            // multiline whitespace runs.
            let visible_inner = strip_hidden_subtrees(inner);
            let stripped = STRIP_TAGS_RE.replace_all(&visible_inner, " ");
            let clean_inner = stripped.split_whitespace().collect::<Vec<_>>().join(" ");

            let display_text = if matches!(tag.as_str(), "textarea" | "select" | "input")
                && !clean_inner.is_empty()
            {
                "[REDACTED_FORM_VALUE]".to_string()
            } else {
                crate::e2e::truncate_with_ellipsis(&clean_inner, 80)
            };

            if is_interactive || !display_text.is_empty() {
                let mut element = SemanticElement {
                    id: id_counter,
                    tag,
                    role,
                    name,
                    text: display_text,
                    test_id,
                    input_type,
                    value,
                    placeholder,
                };
                element.text = sanitizer.sanitize(&element.text);
                for text in [
                    &mut element.role,
                    &mut element.name,
                    &mut element.test_id,
                    &mut element.input_type,
                    &mut element.value,
                    &mut element.placeholder,
                ]
                .into_iter()
                .flatten()
                {
                    *text = sanitizer.sanitize(text);
                }
                elements.push(element);
                id_counter += 1;
            }
        }

        elements
    }

    /// Render semantic elements into a concise, token-budgeted string for LLM ingestion.
    pub fn render_pruned_tree(&self, html: &str) -> String {
        let tree = self.extract_semantic_tree(html);
        let mut out = String::new();
        out.push_str("=== SEMANTIC OBSERVATION TREE ===\n");

        for el in tree {
            let line = el.to_compact_string();
            // Estimate tokens (~4 characters per token)
            if (out.len() + line.len()) / 4 > self.max_token_estimate {
                out.push_str(
                    "\n[observation safely bounded at token limit without truncation corruption]\n",
                );
                break;
            }
            out.push_str(&line);
            out.push('\n');
        }

        // This is the last boundary before agent/tool, CLI and report consumers.
        crate::e2e::SecuritySanitizer::new().sanitize(&out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strips_scripts_and_styles() {
        let pruner = DomPruner::default();
        let html = r#"
            <div>
                <style>.btn { color: red; }</style>
                <script>console.log("hello");</script>
                <button type="submit">Submit</button>
            </div>
        "#;
        let clean = pruner.clean_raw_html(html);
        assert!(!clean.contains("console.log"));
        assert!(!clean.contains("color: red"));
        assert!(clean.contains("<button type=\"submit\">Submit</button>"));
    }

    #[test]
    fn test_extracts_interactive_elements_with_test_ids() {
        let pruner = DomPruner::default();
        let html = r#"
            <nav>
                <a href="/home" aria-label="Home Link">Home</a>
                <button data-testid="checkout-btn">Checkout</button>
                <input type="text" placeholder="Enter your email" name="email" value="user@example.com" />
            </nav>
        "#;
        let tree = pruner.extract_semantic_tree(html);
        // nav + a + button + input: the link nested inside nav is extracted
        // too (before the fix, nav's match swallowed it and the count was 3).
        assert_eq!(tree.len(), 4);

        let link = tree.iter().find(|e| e.tag == "a").unwrap();
        assert_eq!(link.text, "Home");
        assert_eq!(link.name.as_deref(), Some("Home Link"));

        let btn = tree.iter().find(|e| e.tag == "button").unwrap();
        assert_eq!(btn.test_id.as_deref(), Some("checkout-btn"));
        assert_eq!(btn.text, "Checkout");

        let input = tree.iter().find(|e| e.tag == "input").unwrap();
        assert_eq!(input.placeholder.as_deref(), Some("Enter your email"));
        assert_eq!(input.value.as_deref(), Some("[REDACTED_FORM_VALUE]"));
    }

    #[test]
    fn model_visible_observation_never_contains_raw_form_values() {
        let html = r#"
            <input type="password" value="TEST_ONLY_PASSWORD_MARKER" name="password" />
            <input name='email' value='TEST_ONLY_EMAIL_MARKER' type='email'/>
            <input VALUE="TEST_ONLY_UPPERCASE_MARKER" TYPE="password" />
            <input type='hidden' name='access_token' value='TEST_ONLY_TOKEN_MARKER'/>
            <input type='text' name='postal' value='TEST_ONLY_ORDINARY_MARKER'/>
            <textarea name='note'>TEST_ONLY_TEXTAREA_MARKER</textarea>
            <option value='TEST_ONLY_OPTION_MARKER'>United States</option>
            <button data-testid="submit-btn">Submit</button>
        "#;
        let pruner = DomPruner::default();
        let tree = pruner.extract_semantic_tree(html);
        let observation = pruner.render_pruned_tree(html);
        for marker in [
            "TEST_ONLY_PASSWORD_MARKER",
            "TEST_ONLY_EMAIL_MARKER",
            "TEST_ONLY_UPPERCASE_MARKER",
            "TEST_ONLY_TOKEN_MARKER",
            "TEST_ONLY_ORDINARY_MARKER",
            "TEST_ONLY_TEXTAREA_MARKER",
            "TEST_ONLY_OPTION_MARKER",
        ] {
            assert!(
                !observation.contains(marker),
                "Leaked raw form marker {marker}"
            );
            assert!(!tree.iter().any(|node| node.value.as_deref() == Some(marker) || node.text.contains(marker)));
        }
        assert!(observation.contains("submit-btn"));
        assert!(observation.contains("Submit"));
        assert!(observation.contains("email"));
    }

    #[test]
    fn model_visible_observation_sanitizes_secrets_in_text_and_metadata() {
        let fake_key = format!("sk-{}", "a1b2c3d4".repeat(4));
        let html = format!(r#"<h2>{fake_key}</h2><input placeholder="{fake_key}" />"#);
        let observation = DomPruner::default().render_pruned_tree(&html);
        assert!(!observation.contains(&fake_key));
        assert!(observation.contains("[REDACTED_API_KEY]"));
    }

    #[test]
    fn extracted_semantic_metadata_does_not_retain_personal_data_or_keys() {
        let dummy_email = "only.a.fixture@example.org";
        let dummy_key = format!("sk-{}", "AbCd1234".repeat(4));
        let html = format!(
            r#"<input name="{dummy_key}" placeholder="{dummy_email}" data-testid="{dummy_key}" /><h2>{dummy_email}</h2>"#
        );
        let tree = DomPruner::default().extract_semantic_tree(&html);
        let serialized = serde_json::to_string(&tree).unwrap();
        assert!(!serialized.contains(dummy_email));
        assert!(!serialized.contains(&dummy_key));
        assert!(serialized.contains("[REDACTED_EMAIL]"));
        assert!(serialized.contains("[REDACTED_API_KEY]"));
    }

    #[test]
    fn unicode_character_at_truncation_boundary_does_not_panic() {
        let pruner = DomPruner::default();
        let html = format!("<h1>{}é{}</h1>", "a".repeat(76), "b".repeat(8));
        let tree = pruner.extract_semantic_tree(&html);
        assert_eq!(tree.len(), 1);
        assert!(tree[0].text.ends_with("..."));
        assert!(tree[0].text.is_char_boundary(tree[0].text.len()));
        assert!(tree[0].text.len() <= 80);
    }

    #[test]
    fn test_nested_button_retains_test_id() {
        let pruner = DomPruner::default();
        let html = r#"<div><button data-testid="save">Save</button></div>"#;
        let tree = pruner.extract_semantic_tree(html);
        let btn = tree
            .iter()
            .find(|e| e.tag == "button")
            .expect("nested button must be extracted");
        assert_eq!(btn.test_id.as_deref(), Some("save"));
        assert_eq!(btn.text, "Save");
    }

    #[test]
    fn test_void_input_without_self_closing_slash_is_discovered() {
        let pruner = DomPruner::default();
        let html = r#"<form><input type="email" placeholder="Email"></form>"#;
        let tree = pruner.extract_semantic_tree(html);
        let input = tree
            .iter()
            .find(|e| e.tag == "input")
            .expect("void input without a slash must be extracted");
        assert_eq!(input.input_type.as_deref(), Some("email"));
        assert_eq!(input.placeholder.as_deref(), Some("Email"));
    }

    #[test]
    fn test_multiline_button_text_is_captured() {
        let pruner = DomPruner::default();
        let html = "<button data-testid=\"multi\">\n    Save\n    changes\n</button>";
        let tree = pruner.extract_semantic_tree(html);
        let btn = tree
            .iter()
            .find(|e| e.tag == "button")
            .expect("button with multiline text must be extracted");
        assert_eq!(btn.test_id.as_deref(), Some("multi"));
        assert_eq!(btn.text, "Save changes");
    }

    #[test]
    fn test_pretty_printed_page_extracts_nested_interactive_descendants() {
        let pruner = DomPruner::default();
        let html = r#"
            <main>
                <form action="/signup">
                    <label>
                        Email
                        <input type="email" name="email" placeholder="Enter email">
                    </label>
                    <div class="actions">
                        <a href="/help">Need help?</a>
                        <button type="submit" data-testid="signup-submit">
                            Create
                            account
                        </button>
                    </div>
                </form>
            </main>
        "#;
        let tree = pruner.extract_semantic_tree(html);
        let input = tree
            .iter()
            .find(|e| e.tag == "input")
            .expect("input nested in label must be extracted");
        assert_eq!(input.placeholder.as_deref(), Some("Enter email"));
        let link = tree
            .iter()
            .find(|e| e.tag == "a")
            .expect("link nested in div must be extracted");
        assert_eq!(link.text, "Need help?");
        let btn = tree
            .iter()
            .find(|e| e.tag == "button")
            .expect("button nested in div must be extracted");
        assert_eq!(btn.test_id.as_deref(), Some("signup-submit"));
        assert_eq!(btn.text, "Create account");
    }

    #[test]
    fn test_hidden_subtree_content_is_not_extracted() {
        let pruner = DomPruner::default();
        let html = r#"
            <main>
                <div style="display:none">
                    Hidden debug info
                    <button data-testid="hidden-btn">Hidden action</button>
                </div>
                <button data-testid="visible-btn">Visible action</button>
            </main>
        "#;
        let tree = pruner.extract_semantic_tree(html);
        assert!(
            tree.iter()
                .all(|e| e.test_id.as_deref() != Some("hidden-btn")),
            "button inside a hidden subtree must not be extracted"
        );
        assert!(
            tree.iter().all(|e| !e.text.contains("Hidden")),
            "ancestor text must not leak hidden subtree text"
        );
        assert!(
            tree.iter()
                .any(|e| e.test_id.as_deref() == Some("visible-btn"))
        );
    }

    #[test]
    fn test_respects_token_budget_without_breaking_syntax() {
        let pruner = DomPruner::new(100, 50); // Very tight token budget (~200 chars)
        let mut html = String::new();
        for i in 0..50 {
            html.push_str(&format!(
                "<button id=\"btn-{i}\">Button {i} with long description text</button>\n"
            ));
        }
        let rendered = pruner.render_pruned_tree(&html);
        assert!(rendered.contains("[1] button"));
        assert!(
            rendered.contains(
                "[observation safely bounded at token limit without truncation corruption]"
            )
        );
    }
}
