pub mod detect;
pub mod docker;
pub mod local;
pub mod path;
pub mod traits;

pub use detect::{
    InstallCommand, JsPackageManager, detect_install_command, detect_js_package_manager,
};
pub use docker::{DockerSandbox, DockerSandboxDriver};
pub use local::{LocalSandbox, LocalSandboxDriver};
pub use path::safe_resolve_path;
pub use traits::{CommandOutput, SandboxDriver, SandboxInstance};
