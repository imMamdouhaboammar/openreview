use crate::error::{AppError, Result};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    pub content: String,
}

#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
}

// A delimiter is a whole line containing only `---` plus optional trailing
// whitespace; a suffix such as `---junk` makes the line ordinary content.
fn is_delimiter_line(line: &str) -> bool {
    line.trim_end() == "---"
}

fn line_content(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

pub fn parse_skill_file(raw: &str) -> Result<SkillMetadata> {
    let trimmed = raw.trim();
    let (opening, rest) = match trimmed.split_once('\n') {
        Some((first, rest)) => (line_content(first), rest),
        None => (trimmed, ""),
    };
    if !is_delimiter_line(opening) {
        return Err(AppError::Skill(
            "No frontmatter delimiter found at start".to_string(),
        ));
    }

    let mut offset = 0;
    let mut closing = None;
    for line in rest.split_inclusive('\n') {
        if is_delimiter_line(line_content(line)) {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let (fm_end, body_start) = closing
        .ok_or_else(|| AppError::Skill("Closing frontmatter delimiter not found".to_string()))?;

    let fm_yaml = rest[..fm_end].trim();
    let body = rest[body_start..].trim();

    let fm: Frontmatter = serde_yaml::from_str(fm_yaml)
        .map_err(|e| AppError::Skill(format!("Failed to parse YAML frontmatter: {e}")))?;

    if fm.name.trim().is_empty() {
        return Err(AppError::Skill("Skill name cannot be empty".to_string()));
    }
    if fm.description.trim().is_empty() {
        return Err(AppError::Skill(
            "Skill description cannot be empty".to_string(),
        ));
    }

    Ok(SkillMetadata {
        name: fm.name.trim().to_string(),
        description: fm.description.trim().to_string(),
        content: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_skill_parsing() {
        let raw = r#"---
name: rust-best-practices
description: Review Rust code for idioms, safety, and performance
---

# Rust Best Practices

1. Use pattern matching
2. Avoid unwrap in production
"#;

        let skill = parse_skill_file(raw).unwrap();
        assert_eq!(skill.name, "rust-best-practices");
        assert_eq!(
            skill.description,
            "Review Rust code for idioms, safety, and performance"
        );
        assert!(skill.content.contains("# Rust Best Practices"));
        assert!(skill.content.contains("Avoid unwrap in production"));
    }

    #[test]
    fn test_missing_frontmatter() {
        let raw = "# Just a markdown file";
        assert!(parse_skill_file(raw).is_err());
    }

    #[test]
    fn test_crlf_skill_parsing() {
        let raw = "---\r\nname: crlf-skill\r\ndescription: Parses with CRLF endings\r\n---\r\n\r\nBody line\r\n";
        let skill = parse_skill_file(raw).unwrap();
        assert_eq!(skill.name, "crlf-skill");
        assert_eq!(skill.description, "Parses with CRLF endings");
        assert!(skill.content.contains("Body line"));
    }

    #[test]
    fn test_malformed_closing_delimiter_rejected() {
        let raw = "---\nname: example\ndescription: valid\n---not-a-delimiter\nbody";
        assert!(parse_skill_file(raw).is_err());
    }

    #[test]
    fn test_crlf_malformed_closing_delimiter_rejected() {
        let raw = "---\r\nname: example\r\ndescription: valid\r\n---not-a-delimiter\r\nbody";
        assert!(parse_skill_file(raw).is_err());
    }

    #[test]
    fn test_malformed_opening_delimiter_rejected() {
        let raw = "---junk\nname: example\ndescription: valid\n---\nbody";
        assert!(parse_skill_file(raw).is_err());
    }

    #[test]
    fn test_missing_closing_delimiter() {
        let raw = "---\nname: example\ndescription: valid\nbody without a closing line";
        assert!(parse_skill_file(raw).is_err());
    }

    #[test]
    fn test_delimiter_trailing_whitespace_accepted() {
        let raw = "---  \nname: example\ndescription: valid\n---\t\nbody";
        let skill = parse_skill_file(raw).unwrap();
        assert_eq!(skill.content, "body");
    }

    #[test]
    fn test_body_after_closing_delimiter_preserved() {
        let raw = "---\nname: example\ndescription: valid\n---\nfirst\n---\nsecond";
        let skill = parse_skill_file(raw).unwrap();
        assert!(skill.content.contains("first"));
        assert!(skill.content.contains("---"));
        assert!(skill.content.contains("second"));
    }

    #[test]
    fn test_missing_description() {
        let raw = r#"---
name: incomplete-skill
---
# Content"#;
        assert!(parse_skill_file(raw).is_err());
    }
}
