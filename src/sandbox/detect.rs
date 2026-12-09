use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallCommand {
    pub cmd: String,
    pub args: Vec<String>,
}

/// JavaScript package manager chosen from a project's lockfiles, shared by
/// install and test detection so the two phases never disagree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsPackageManager {
    Bun,
    Pnpm,
    Yarn,
    Npm,
}

impl JsPackageManager {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Bun => "bun",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Npm => "npm",
        }
    }

    fn install_command(self, dir: &Path) -> InstallCommand {
        let args = match self {
            Self::Bun | Self::Pnpm | Self::Yarn => {
                vec!["install".to_string(), "--frozen-lockfile".to_string()]
            }
            // npm reproduces the lockfile with `ci` when one is present.
            Self::Npm if dir.join("package-lock.json").exists() => vec!["ci".to_string()],
            Self::Npm => vec!["install".to_string()],
        };
        InstallCommand {
            cmd: self.binary().to_string(),
            args,
        }
    }

    pub fn test_command(self) -> (String, String) {
        let label = match self {
            Self::Bun => "Bun",
            Self::Pnpm => "Pnpm",
            Self::Yarn => "Yarn",
            Self::Npm => "NPM",
        };
        (format!("{label} Test"), format!("{} test", self.binary()))
    }
}

/// Lockfile precedence: Bun, then pnpm, then Yarn, then npm (a
/// `package-lock.json` or a bare `package.json`).
pub fn detect_js_package_manager(dir: &Path) -> Option<JsPackageManager> {
    if dir.join("bun.lock").exists() || dir.join("bun.lockb").exists() {
        Some(JsPackageManager::Bun)
    } else if dir.join("pnpm-lock.yaml").exists() {
        Some(JsPackageManager::Pnpm)
    } else if dir.join("yarn.lock").exists() {
        Some(JsPackageManager::Yarn)
    } else if dir.join("package-lock.json").exists() || dir.join("package.json").exists() {
        Some(JsPackageManager::Npm)
    } else {
        None
    }
}

pub fn detect_install_command(dir: &Path) -> Option<InstallCommand> {
    if let Some(manager) = detect_js_package_manager(dir) {
        return Some(manager.install_command(dir));
    }

    if dir.join("Cargo.toml").exists() {
        return Some(InstallCommand {
            cmd: "cargo".to_string(),
            args: vec!["check".to_string()],
        });
    }

    if dir.join("go.mod").exists() {
        return Some(InstallCommand {
            cmd: "go".to_string(),
            args: vec!["mod".to_string(), "download".to_string()],
        });
    }

    if dir.join("requirements.txt").exists() {
        return Some(InstallCommand {
            cmd: "pip".to_string(),
            args: vec![
                "install".to_string(),
                "-r".to_string(),
                "requirements.txt".to_string(),
            ],
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::tempdir;

    #[test]
    fn test_detect_bun() {
        let dir = tempdir().unwrap();
        File::create(dir.path().join("bun.lock")).unwrap();
        let cmd = detect_install_command(dir.path()).unwrap();
        assert_eq!(cmd.cmd, "bun");
    }

    #[test]
    fn test_detect_js_managers_match_install_commands() {
        let cases = [
            ("bun.lock", JsPackageManager::Bun, "bun"),
            ("pnpm-lock.yaml", JsPackageManager::Pnpm, "pnpm"),
            ("yarn.lock", JsPackageManager::Yarn, "yarn"),
            ("package-lock.json", JsPackageManager::Npm, "npm"),
        ];
        for (lockfile, manager, binary) in cases {
            let dir = tempdir().unwrap();
            File::create(dir.path().join("package.json")).unwrap();
            File::create(dir.path().join(lockfile)).unwrap();
            assert_eq!(detect_js_package_manager(dir.path()), Some(manager));
            assert_eq!(detect_install_command(dir.path()).unwrap().cmd, binary);
            assert_eq!(manager.test_command().1, format!("{binary} test"));
        }
    }

    #[test]
    fn test_detect_js_manager_precedence() {
        // Bun wins over pnpm/Yarn/npm lockfiles present at the same time.
        let dir = tempdir().unwrap();
        for file in ["bun.lock", "pnpm-lock.yaml", "yarn.lock", "package.json"] {
            File::create(dir.path().join(file)).unwrap();
        }
        assert_eq!(
            detect_js_package_manager(dir.path()),
            Some(JsPackageManager::Bun)
        );
        // pnpm wins over Yarn.
        let dir = tempdir().unwrap();
        for file in ["pnpm-lock.yaml", "yarn.lock", "package.json"] {
            File::create(dir.path().join(file)).unwrap();
        }
        assert_eq!(
            detect_js_package_manager(dir.path()),
            Some(JsPackageManager::Pnpm)
        );
    }

    #[test]
    fn test_detect_cargo() {
        let dir = tempdir().unwrap();
        File::create(dir.path().join("Cargo.toml")).unwrap();
        let cmd = detect_install_command(dir.path()).unwrap();
        assert_eq!(cmd.cmd, "cargo");
        assert_eq!(cmd.args, vec!["check"]);
    }
}
