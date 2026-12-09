use crate::error::{AppError, Result};
use crate::workflow::command::WorkflowMode;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Immutable checkout identity for a sandbox: the PR *head* repository and
/// branch, plus the resolved head revision when one is known. Drivers clone
/// the head repository (never the base repository by branch name) and, when
/// `sha` is set, bind the checkout to that exact revision.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CheckoutTarget {
    pub repo_full_name: String,
    pub branch: String,
    pub sha: Option<String>,
}

fn git_in(
    work_dir: &Path,
    args: &[&str],
    auth_env: &[(&str, &str)],
) -> Result<std::process::Output> {
    let mut command = std::process::Command::new("git");
    command
        .args(args)
        .current_dir(work_dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    for (key, value) in auth_env {
        command.env(key, value);
    }
    command
        .output()
        .map_err(|e| AppError::Sandbox(format!("git {} failed to start: {e}", args[0])))
}

fn checked_out_head(work_dir: &Path, auth_env: &[(&str, &str)]) -> Result<String> {
    let out = git_in(work_dir, &["rev-parse", "HEAD"], auth_env)?;
    if !out.status.success() {
        return Err(AppError::Sandbox(format!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Bind an existing clone to `expected_sha`: fetch the full origin history
/// if the branch moved after the revision was resolved, detach at the exact
/// commit, and fail explicitly instead of reviewing mismatched files.
pub fn bind_checkout_to_revision(
    work_dir: &Path,
    expected_sha: &str,
    auth_env: &[(&str, &str)],
) -> Result<()> {
    let actual = checked_out_head(work_dir, auth_env)?;
    if actual == expected_sha {
        return Ok(());
    }
    // The shallow branch clone may not contain the resolved commit; fetch
    // the complete history, then try unshallowing for good measure.
    let _ = git_in(work_dir, &["fetch", "--quiet", "origin"], auth_env);
    let _ = git_in(
        work_dir,
        &["fetch", "--quiet", "--unshallow", "origin"],
        auth_env,
    );
    let present = git_in(
        work_dir,
        &["cat-file", "-e", &format!("{expected_sha}^{{commit}}")],
        auth_env,
    )
    .is_ok_and(|out| out.status.success());
    if present {
        let checkout = git_in(
            work_dir,
            &["checkout", "--quiet", "--detach", expected_sha],
            auth_env,
        )?;
        if checkout.status.success() && checked_out_head(work_dir, auth_env)? == expected_sha {
            return Ok(());
        }
    }
    Err(AppError::Sandbox(format!(
        "Sandbox checkout is at {actual} but the resolved PR head is {expected_sha}; refusing to review mismatched files"
    )))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait]
pub trait SandboxInstance: Send + Sync {
    async fn run_command(&self, cmd: &str, args: &[&str]) -> Result<CommandOutput>;
    async fn run_bash(&self, script: &str) -> Result<CommandOutput>;
    /// Verification has a longer bounded budget than untrusted agent tools.
    /// Drivers without a separate limit can reuse their existing command path.
    async fn run_verification(&self, script: &str) -> Result<CommandOutput> {
        self.run_bash(script).await
    }
    async fn read_file(&self, path: &str) -> Result<String>;
    async fn write_file(&self, path: &str, content: &str) -> Result<()>;
    async fn has_uncommitted_changes(&self) -> Result<bool>;
    async fn commit_and_push(&self, message: &str, branch: &str) -> Result<()>;
    fn work_dir(&self) -> &Path;
}

#[async_trait]
pub trait SandboxDriver: Send + Sync {
    async fn create_sandbox(
        &self,
        target: &CheckoutTarget,
        token: &str,
        mode: WorkflowMode,
    ) -> Result<Box<dyn SandboxInstance>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn source_repo() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "t@example.org"]);
        git(dir.path(), &["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("f.txt"), "one").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-qm", "one"]);
        git(dir.path(), &["checkout", "-qb", "feature"]);
        std::fs::write(dir.path().join("f.txt"), "head").unwrap();
        git(dir.path(), &["commit", "-qam", "head"]);
        let sha = git(dir.path(), &["rev-parse", "HEAD"]);
        (dir, sha)
    }

    fn clone_branch(source: &Path) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let out = Command::new("git")
            .args([
                "clone",
                "--depth=1",
                "--branch",
                "feature",
                &source.to_string_lossy(),
                ".",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        dir
    }

    #[test]
    fn moved_branch_is_bound_back_to_the_resolved_head() {
        let (source, resolved_head) = source_repo();
        // The branch moves after the PR context resolved resolved_head.
        std::fs::write(source.path().join("f.txt"), "moved").unwrap();
        git(source.path(), &["commit", "-qam", "moved"]);
        let checkout = clone_branch(source.path());
        assert_ne!(git(checkout.path(), &["rev-parse", "HEAD"]), resolved_head);
        bind_checkout_to_revision(checkout.path(), &resolved_head, &[]).unwrap();
        assert_eq!(git(checkout.path(), &["rev-parse", "HEAD"]), resolved_head);
        assert_eq!(
            std::fs::read_to_string(checkout.path().join("f.txt")).unwrap(),
            "head"
        );
    }

    #[test]
    fn unreachable_revision_is_an_explicit_error_not_a_mismatch() {
        let (source, _) = source_repo();
        let checkout = clone_branch(source.path());
        let before = git(checkout.path(), &["rev-parse", "HEAD"]);
        let err = bind_checkout_to_revision(
            checkout.path(),
            "1111111111111111111111111111111111111111",
            &[],
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("refusing to review mismatched files")
        );
        assert_eq!(git(checkout.path(), &["rev-parse", "HEAD"]), before);
    }

    #[test]
    fn exact_head_is_accepted_unchanged() {
        let (source, resolved_head) = source_repo();
        let checkout = clone_branch(source.path());
        bind_checkout_to_revision(checkout.path(), &resolved_head, &[]).unwrap();
        assert_eq!(git(checkout.path(), &["rev-parse", "HEAD"]), resolved_head);
    }
}
