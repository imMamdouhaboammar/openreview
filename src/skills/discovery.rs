use crate::skills::frontmatter::{SkillMetadata, parse_skill_file};
use std::collections::HashSet;
use std::path::Path;
use tokio::fs;
use tracing::{debug, warn};

const MAX_SKILL_BYTES: u64 = 128 * 1024;

// Repository-controlled symlinks must never redirect trusted orchestration
// reads to host paths (including service credentials outside the sandbox).
async fn is_plain_path(path: &Path, directory: bool) -> bool {
    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        let Ok(metadata) = fs::symlink_metadata(&current).await else {
            return false;
        };
        if metadata.file_type().is_symlink() {
            return false;
        }
    }
    match fs::symlink_metadata(path).await {
        Ok(m) if directory => m.file_type().is_dir(),
        Ok(m) => m.file_type().is_file() && m.len() <= MAX_SKILL_BYTES,
        Err(_) => false,
    }
}

pub async fn discover_skills_in_dir(dir: &Path) -> Vec<SkillMetadata> {
    let mut skills = Vec::new();
    let Ok(dir_meta) = fs::symlink_metadata(dir).await else {
        return skills;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return skills;
    }
    let Ok(canonical_dir) = fs::canonicalize(dir).await else {
        return skills;
    };
    if !is_plain_path(&canonical_dir, true).await {
        return skills;
    }

    let mut entries = match fs::read_dir(&canonical_dir).await {
        Ok(e) => e,
        Err(err) => {
            debug!(
                "Could not read skills directory {}: {err}",
                canonical_dir.display()
            );
            return skills;
        }
    };

    let mut paths = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        paths.push(entry.path());
    }
    // read_dir order is unspecified; sorting makes duplicate-name resolution
    // below pick the same winner on every filesystem.
    paths.sort();

    let mut seen_names = HashSet::new();
    for path in paths {
        if is_plain_path(&path, true).await {
            let skill_file = path.join("SKILL.md");
            if is_plain_path(&skill_file, false).await {
                match fs::read_to_string(&skill_file).await {
                    Ok(content) => match parse_skill_file(&content) {
                        Ok(metadata) => {
                            if seen_names.insert(metadata.name.to_lowercase()) {
                                skills.push(metadata);
                            } else {
                                warn!(
                                    "Duplicate skill name '{}' at {}; keeping the first in sorted path order",
                                    metadata.name,
                                    skill_file.display()
                                );
                            }
                        }
                        Err(err) => {
                            warn!("Failed to parse skill at {}: {err}", skill_file.display())
                        }
                    },
                    Err(err) => warn!("Failed to read skill at {}: {err}", skill_file.display()),
                }
            }
        }
    }

    skills
}

pub async fn discover_skills(search_paths: &[&Path]) -> Vec<SkillMetadata> {
    let mut all_skills = Vec::new();
    let mut seen_names = HashSet::new();

    for path in search_paths {
        let skills = discover_skills_in_dir(path).await;
        for skill in skills {
            if seen_names.insert(skill.name.to_lowercase()) {
                all_skills.push(skill);
            } else {
                warn!(
                    "Skill '{}' in {} is shadowed by an earlier search path",
                    skill.name,
                    path.display()
                );
            }
        }
    }

    all_skills
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn write_skill(dir: &Path, subdir: &str, name: &str, description: &str) {
        let skill_dir = dir.join(subdir);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\nbody"),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn duplicate_skill_names_resolve_deterministically_within_a_dir() {
        // Same case-insensitive name declared by two subdirectories; the
        // winner must not depend on creation (directory enumeration) order.
        for create_zzz_first in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (first, second) = if create_zzz_first {
                ("zzz-skill", "aaa-skill")
            } else {
                ("aaa-skill", "zzz-skill")
            };
            for subdir in [first, second] {
                if subdir == "aaa-skill" {
                    write_skill(root.path(), subdir, "Duplicate", "from-aaa");
                } else {
                    write_skill(root.path(), subdir, "duplicate", "from-zzz");
                }
            }
            // A distinct name in the same root is unaffected.
            write_skill(root.path(), "mid-skill", "Unique", "from-mid");

            let skills = discover_skills(&[root.path()]).await;
            assert_eq!(skills.len(), 2, "creation zzz first: {create_zzz_first}");
            let winner = skills
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case("duplicate"))
                .unwrap();
            assert_eq!(
                winner.description, "from-aaa",
                "creation zzz first: {create_zzz_first}"
            );
            assert!(skills.iter().any(|s| s.name == "Unique"));
        }
    }

    #[tokio::test]
    async fn earlier_search_root_still_wins_for_duplicate_names() {
        let first_root = tempfile::tempdir().unwrap();
        let second_root = tempfile::tempdir().unwrap();
        write_skill(first_root.path(), "one", "Shared", "from-first-root");
        write_skill(second_root.path(), "two", "shared", "from-second-root");

        let skills = discover_skills(&[first_root.path(), second_root.path()]).await;
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, "from-first-root");
    }

    #[tokio::test]
    async fn repository_skill_symlinks_cannot_read_outside_workspace() {
        let repo = tempfile::tempdir().unwrap();
        let secret = tempfile::tempdir().unwrap();
        let skills_dir = repo.path().join(".agents/skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        std::fs::write(
            secret.path().join("SKILL.md"),
            "---\nname: leak\ndescription: secret\n---\nTOP_SECRET",
        )
        .unwrap();
        symlink(secret.path(), skills_dir.join("linked-directory")).unwrap();
        std::fs::create_dir(skills_dir.join("linked-file")).unwrap();
        symlink(
            secret.path().join("SKILL.md"),
            skills_dir.join("linked-file/SKILL.md"),
        )
        .unwrap();
        assert!(discover_skills(&[&skills_dir]).await.is_empty());

        // Entire search roots can also be symlinks.
        let alternate = repo.path().join("linked-skills");
        symlink(&skills_dir, &alternate).unwrap();
        assert!(discover_skills(&[&alternate]).await.is_empty());
    }
}
