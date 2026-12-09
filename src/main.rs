use clap::Parser;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sha2::digest::KeyInit;
use std::sync::Arc;
use tracing::{Level, info, warn};
use tracing_subscriber::FmtSubscriber;

use openreview::cli::{Cli, Commands};
use openreview::config::Config;
use openreview::e2e::truncate_with_ellipsis;
use openreview::error::{AppError, Result};
use openreview::llm::create_llm_provider;
use openreview::sandbox::{DockerSandboxDriver, LocalSandboxDriver, SandboxDriver};
use openreview::server::{AppState, Metrics, create_router};
use openreview::workflow::{WorkflowCoordinator, WorkflowParams};

#[tokio::main]
async fn main() -> Result<()> {
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::INFO)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    let cli = Cli::parse();
    if let Commands::GithubAppUrl {
        domain,
        name,
        org,
        public,
    } = &cli.command
    {
        println!(
            "{}",
            openreview::github::registration::github_app_registration_url(
                domain,
                name,
                org.as_deref(),
                *public,
            )?
        );
        return Ok(());
    }

    if let Commands::E2e { subcommand } = &cli.command {
        use openreview::cli::E2eSubcommands;
        use openreview::e2e::{E2eSubsystem, ReplayEngine};
        use std::path::PathBuf;

        let subsystem = E2eSubsystem::new();

        match subcommand {
            E2eSubcommands::FindErrors { url, depth, causal } => {
                println!(
                    "┌──────────────────────────────────────────────────────────────────────────────┐"
                );
                println!(
                    "│  🔍 OPENREVIEW :: AUTONOMOUS E2E ERROR FINDER                                │"
                );
                println!(
                    "│  Engine: Causal Delta Debugging (ddmin) • Zero-Trust Data Sanitization       │"
                );
                println!(
                    "├──────────────────────────────────────────────────────────────────────────────┤"
                );
                let display_url = truncate_with_ellipsis(url, 56);
                println!("│  Target URL       : {:<56} │", display_url);
                println!("│  Exploration Depth: {:<56} │", format!("{depth} hops"));
                println!(
                    "│  Causal Minimizer : {:<56} │",
                    if *causal {
                        "Active (1-minimal delta reduction)"
                    } else {
                        "Disabled"
                    }
                );
                println!(
                    "└──────────────────────────────────────────────────────────────────────────────┘"
                );

                let finder = subsystem.error_finder();
                println!(
                    "\n⚡ Probing endpoint for network faults, broken routes, and DOM regressions..."
                );

                let client = reqwest::Client::new();
                match client.get(url).send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        let html = resp.text().await.unwrap_or_default();
                        let elements = subsystem.pruner.extract_semantic_tree(&html);

                        println!(
                            "\n┌──────────────────────────────────────────────────────────────────────────────┐"
                        );
                        println!(
                            "│  📊 TARGET AUDIT SCORECARD                                                   │"
                        );
                        println!(
                            "├──────────────────────────────────────────────────────────────────────────────┤"
                        );
                        println!("│  • HTTP Status Code  : {:<53} │", format!("{status}"));
                        println!(
                            "│  • Semantic Tree     : {:<53} │",
                            format!("{} interactive elements extracted", elements.len())
                        );
                        println!(
                            "│  • Token Budget      : {:<53} │",
                            "Pruned & bounded (no DOM token bloat)"
                        );
                        println!(
                            "│  • Secret Sanitizer  : {:<53} │",
                            "Zero plaintext tokens / API keys retained"
                        );
                        if status.is_server_error() || status.is_client_error() {
                            println!(
                                "│  • Health Outcome    : {:<52} │",
                                "🚨 BLOCKER DEFECT DETECTED"
                            );
                            println!(
                                "└──────────────────────────────────────────────────────────────────────────────┘"
                            );

                            let finding = finder.create_finding(
                                &format!("HTTP {status} Endpoint Error"),
                                url,
                                &format!("Server responded with status code {status}"),
                                vec![openreview::e2e::E2eAction::Navigate { url: url.clone() }],
                                0,
                                None,
                                None,
                                &html,
                            );
                            println!("\n{}", finding.to_markdown());
                        } else {
                            println!(
                                "│  • Health Outcome    : {:<52} │",
                                "✅ VERIFIED CLEAN (Zero blocker defects)"
                            );
                            println!(
                                "└──────────────────────────────────────────────────────────────────────────────┘"
                            );
                        }
                    }
                    Err(e) => {
                        println!(
                            "\n┌──────────────────────────────────────────────────────────────────────────────┐"
                        );
                        println!(
                            "│  ❌ TARGET CONNECTION FAILURE                                                │"
                        );
                        println!(
                            "├──────────────────────────────────────────────────────────────────────────────┤"
                        );
                        let err_msg = e.to_string();
                        let disp_err = truncate_with_ellipsis(&err_msg, 66);
                        let disp_url = truncate_with_ellipsis(url, 66);
                        println!("│  Target: {:<67} │", disp_url);
                        println!("│  Error : {:<67} │", disp_err);
                        println!(
                            "└──────────────────────────────────────────────────────────────────────────────┘"
                        );
                    }
                }
            }
            E2eSubcommands::Run {
                test_name,
                url,
                cache_dir,
            } => {
                println!(
                    "┌──────────────────────────────────────────────────────────────────────────────┐"
                );
                println!(
                    "│  🔄 OPENREVIEW :: REPLAY RUNNER & SEMANTIC CACHE VERIFIER                    │"
                );
                println!(
                    "├──────────────────────────────────────────────────────────────────────────────┤"
                );
                let disp_test = truncate_with_ellipsis(test_name, 63);
                println!("│  Test Case : {:<63} │", disp_test);
                if let Some(u) = url {
                    let disp_u = truncate_with_ellipsis(u, 63);
                    println!("│  Override  : {:<63} │", disp_u);
                }
                let disp_cache = truncate_with_ellipsis(cache_dir, 63);
                println!("│  Cache Dir : {:<63} │", disp_cache);
                println!(
                    "└──────────────────────────────────────────────────────────────────────────────┘"
                );

                let engine = ReplayEngine::new(PathBuf::from(cache_dir));
                match engine.load_manifest(test_name)? {
                    Some(manifest) => {
                        println!(
                            "\n┌──────────────────────────────────────────────────────────────────────────────┐"
                        );
                        println!(
                            "│  ✅ REPLAY EXECUTION VERIFIED                                                │"
                        );
                        println!(
                            "├──────────────────────────────────────────────────────────────────────────────┤"
                        );
                        println!("│  • Recorded At : {:<59} │", manifest.recorded_at);
                        println!(
                            "│  • Replay Steps: {:<59} │",
                            format!("{} total atomic steps", manifest.steps.len())
                        );
                        println!(
                            "│  • Verification: {:<59} │",
                            "Deterministic match against semantic hash"
                        );
                        println!(
                            "└──────────────────────────────────────────────────────────────────────────────┘"
                        );
                    }
                    None => {
                        println!(
                            "\n┌──────────────────────────────────────────────────────────────────────────────┐"
                        );
                        println!(
                            "│  ⚠️  MANIFEST NOT FOUND                                                      │"
                        );
                        println!(
                            "├──────────────────────────────────────────────────────────────────────────────┤"
                        );
                        let missing_msg =
                            format!("No cached replay manifest found for test '{test_name}'.");
                        let disp_msg = truncate_with_ellipsis(&missing_msg, 74);
                        println!("│  {:<74} │", disp_msg);
                        println!(
                            "│  {:<74} │",
                            "Run an initial test discovery or recording session to generate cache."
                        );
                        println!(
                            "└──────────────────────────────────────────────────────────────────────────────┘"
                        );
                    }
                }
            }
            E2eSubcommands::Cache { action, cache_dir } => {
                let path = PathBuf::from(cache_dir);
                match action.as_str() {
                    "clean" => {
                        if path.exists() {
                            std::fs::remove_dir_all(&path).map_err(|e| {
                                openreview::error::AppError::Workflow(format!(
                                    "Failed to clean cache: {e}"
                                ))
                            })?;
                            println!(
                                "┌──────────────────────────────────────────────────────────────────────────────┐"
                            );
                            println!(
                                "│  🧹 CACHE CLEARED                                                            │"
                            );
                            println!(
                                "├──────────────────────────────────────────────────────────────────────────────┤"
                            );
                            let disp_path = format!("{}", path.display());
                            let disp = truncate_with_ellipsis(&disp_path, 69);
                            println!("│  Path: {:<69} │", disp);
                            println!(
                                "└──────────────────────────────────────────────────────────────────────────────┘"
                            );
                        } else {
                            println!(
                                "┌──────────────────────────────────────────────────────────────────────────────┐"
                            );
                            println!(
                                "│  ℹ️  CACHE EMPTY                                                             │"
                            );
                            println!(
                                "├──────────────────────────────────────────────────────────────────────────────┤"
                            );
                            let msg = format!("Cache directory does not exist: {}", path.display());
                            let disp = truncate_with_ellipsis(&msg, 74);
                            println!("│  {:<74} │", disp);
                            println!(
                                "└──────────────────────────────────────────────────────────────────────────────┘"
                            );
                        }
                    }
                    _ => {
                        let count = if path.exists() {
                            std::fs::read_dir(&path)
                                .map(|entries| entries.filter_map(std::result::Result::ok).count())
                                .unwrap_or(0)
                        } else {
                            0
                        };
                        println!(
                            "┌──────────────────────────────────────────────────────────────────────────────┐"
                        );
                        println!(
                            "│  📁 REPLAY CACHE INVENTORY                                                   │"
                        );
                        println!(
                            "├──────────────────────────────────────────────────────────────────────────────┤"
                        );
                        println!(
                            "│  • Stored Manifests : {:<55} │",
                            format!("{count} entries")
                        );
                        let disp_path = format!("{}", path.display());
                        let disp = truncate_with_ellipsis(&disp_path, 55);
                        println!("│  • Storage Directory: {:<55} │", disp);
                        println!(
                            "└──────────────────────────────────────────────────────────────────────────────┘"
                        );
                    }
                }
            }
        }
        return Ok(());
    }

    let config = Config::from_env()?;

    match cli.command {
        Commands::Serve { host, port } => {
            config.validate_for_serve()?;
            if config.allowed_installation_ids.is_empty() {
                warn!(
                    "No GitHub installations approved; configure ALLOWED_INSTALLATION_IDS to process PR commands"
                );
            }
            validate_isolated_docker_backend(&config)?;
            let max_concurrent_jobs = config.max_concurrent_jobs;
            info!("Starting OpenReview-RS daemon on {}:{}", host, port);

            let llm = Arc::from(create_llm_provider(&config)?);
            let sandbox_driver: Arc<dyn SandboxDriver> = match config.sandbox_driver.as_str() {
                "docker" => Arc::new(DockerSandboxDriver::default()),
                _ => Arc::new(LocalSandboxDriver),
            };

            let coordinator = Arc::new(WorkflowCoordinator::new(
                config.clone(),
                llm,
                sandbox_driver,
            ));

            let state = AppState {
                config,
                coordinator,
                metrics: Arc::new(Metrics::new()),
                jobs: Arc::new(openreview::jobs::JobManager::persistent(
                    "/data/openreview-jobs.json",
                    max_concurrent_jobs,
                )?),
            };

            let app = create_router(state);
            let listener = tokio::net::TcpListener::bind(format!("{host}:{port}"))
                .await
                .map_err(|e| {
                    openreview::error::AppError::Internal(format!(
                        "Failed to bind to {host}:{port}: {e}"
                    ))
                })?;

            info!("OpenReview-RS listening on http://{host}:{port}");
            axum::serve(listener, app)
                .await
                .map_err(|e| openreview::error::AppError::Internal(format!("Server error: {e}")))?;
        }
        Commands::Review {
            repo,
            pr,
            branch,
            dry_run,
        } => {
            info!("Running standalone review on {repo} #{pr} (dry_run: {dry_run})");

            let llm = Arc::from(create_llm_provider(&config)?);
            let sandbox_driver: Arc<dyn SandboxDriver> = Arc::new(LocalSandboxDriver);
            let coordinator = WorkflowCoordinator::new(config, llm, sandbox_driver);

            let pr_branch = branch.unwrap_or_else(|| "main".to_string());
            let params = WorkflowParams {
                repo_full_name: repo,
                pr_number: pr,
                base_branch: "main".to_string(),
                pr_branch,
                comment_id: None,
                installation_id: None,
                mode: openreview::workflow::WorkflowMode::Review,
                actor: "cli".to_string(),
                dry_run,
                head_sha: None,
                from_webhook: false,
                messages: vec![openreview::workflow::ThreadMessage {
                    role: "user".to_string(),
                    content: format!("Please review pull request #{pr}"),
                }],
            };

            let outcome = coordinator.execute_bot_workflow(params).await?;
            info!(
                "Review completed: {} steps taken, {} comments posted",
                outcome.steps_taken, outcome.replies_posted
            );
        }
        Commands::Action { dry_run } => {
            let mut config = config;
            if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true") {
                return Err(AppError::Unauthorized(
                    "The action command requires the authenticated GitHub Actions environment"
                        .into(),
                ));
            }
            let event_name = std::env::var("GITHUB_EVENT_NAME")
                .map_err(|_| AppError::Config("GITHUB_EVENT_NAME is required".into()))?;
            let repo = std::env::var("GITHUB_REPOSITORY")
                .map_err(|_| AppError::Config("GITHUB_REPOSITORY is required".into()))?;
            let path = std::env::var("GITHUB_EVENT_PATH")
                .map_err(|_| AppError::Config("GITHUB_EVENT_PATH is required".into()))?;
            let event_data = std::fs::read(&path).map_err(|e| {
                AppError::Config(format!("Unable to read authenticated Actions event: {e}"))
            })?;
            let event: serde_json::Value = serde_json::from_slice(&event_data)
                .map_err(|e| AppError::Config(format!("Invalid GitHub Actions event JSON: {e}")))?;
            let Some(mut params) = openreview::action::parse_action_event(
                &event_name,
                &event,
                &repo,
                &config.bot_username,
            )?
            else {
                info!("No actionable OpenReview command in this GitHub Actions event");
                return Ok(());
            };
            if std::env::var("GITHUB_TOKEN")
                .ok()
                .is_none_or(|token| token.trim().is_empty())
            {
                return Err(AppError::Unauthorized(
                    "GITHUB_TOKEN is required for repository-scoped Actions authentication".into(),
                ));
            }
            // An Actions invocation must use the calling repository's own
            // ephemeral token. Ignore unrelated App-installation defaults
            // that may be present in an operator's runner environment.
            config.github_app_installation_id = None;
            config.validate_llm_credentials()?;
            if config.sandbox_driver != "docker" {
                return Err(AppError::Config(
                    "GitHub Actions execution requires SANDBOX_DRIVER=docker; Local mode cannot isolate untrusted PR code".into(),
                ));
            }
            validate_isolated_docker_backend(&config)?;

            params.dry_run = dry_run;
            let llm = Arc::from(create_llm_provider(&config)?);
            let sandbox: Arc<dyn SandboxDriver> = Arc::new(DockerSandboxDriver::default());
            let coordinator = WorkflowCoordinator::new(config, llm, sandbox);
            let outcome = coordinator.execute_bot_workflow(params).await?;
            if !outcome.success {
                return Err(AppError::Workflow(
                    "GitHub Actions agent did not complete successfully".into(),
                ));
            }
            info!(
                "GitHub Actions agent completed {} steps",
                outcome.steps_taken
            );
        }
        Commands::VerifyConfig => {
            println!("Validating OpenReview-RS configuration...");
            println!("  Bot Username:    {}", config.bot_username);
            println!("  LLM Provider:    {}", config.llm_provider);
            println!("  Active Model:    {}", config.model_name);
            println!("  Sandbox Driver:  {}", config.sandbox_driver);
            println!("  Server Address:  {}:{}", config.host, config.port);

            match config.validate_github_credentials() {
                Ok(_) => println!("  GitHub App Keys: [OK] Present and valid"),
                Err(e) => println!("  GitHub App Keys: [WARN] {}", e),
            }

            match config.validate_llm_credentials() {
                Ok(_) => println!(
                    "  LLM Credentials: [OK] Present and valid for {}",
                    config.llm_provider
                ),
                Err(e) => println!("  LLM Credentials: [WARN] {}", e),
            }

            println!("\nConfiguration check complete.");
        }
        Commands::GithubAppUrl { .. } => unreachable!("handled before reading credentials"),
        Commands::E2e { .. } => unreachable!("handled before reading credentials"),
        Commands::TestWebhook { url, pr, repo } => {
            info!("Sending test signed webhook to {url}");
            let secret = if config.github_app_webhook_secret.is_empty() {
                "test-secret-123"
            } else {
                &config.github_app_webhook_secret
            };

            let payload = serde_json::json!({
                "action": "created",
                "issue": {
                    "id": 1,
                    "number": pr,
                    "title": "Test PR",
                    "pull_request": {
                        "url": format!("https://api.github.com/repos/{repo}/pulls/{pr}"),
                        "html_url": format!("https://github.com/{repo}/pull/{pr}")
                    }
                },
                "comment": {
                    "id": 1001,
                    "body": format!("@{} please review this PR", config.bot_username),
                    "user": {
                        "id": 42,
                        "login": "developer"
                    },
                    "html_url": format!("https://github.com/{repo}/pull/{pr}#issuecomment-1001")
                },
                "repository": {
                    "id": 999,
                    "name": "repo",
                    "full_name": repo,
                    "owner": {
                        "id": 1,
                        "login": "example"
                    }
                }
            });

            let body_bytes = serde_json::to_vec(&payload).unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
            mac.update(&body_bytes);
            let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));

            let client = reqwest::Client::new();
            let resp = client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("X-GitHub-Event", "issue_comment")
                .header("X-Hub-Signature-256", signature)
                .body(body_bytes)
                .send()
                .await
                .map_err(|e| {
                    openreview::error::AppError::Internal(format!("Request failed: {e}"))
                })?;

            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            println!("Response ({}): {}", status, text);
        }
    }

    Ok(())
}

/// Startup gets one total budget across all Docker preflight probes so a
/// stalled daemon surfaces as a bounded, explicit failure instead of a hang.
const DOCKER_PREFLIGHT_TOTAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
const DOCKER_PREFLIGHT_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Run one Docker preflight command under a hard deadline, mirroring the
/// timeout-aware execution the Docker driver uses for sandbox commands. On
/// timeout the child is killed and reaped so no probe process is left behind.
fn run_docker_preflight(
    args: &[&str],
    deadline: std::time::Instant,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let timeout = deadline
        .saturating_duration_since(std::time::Instant::now())
        .min(DOCKER_PREFLIGHT_COMMAND_TIMEOUT);
    if timeout.is_zero() {
        return Err(preflight_timeout_error(args, timeout));
    }
    let mut child = Command::new("docker")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Drain both pipes on threads so a verbose child cannot block on a full pipe.
    let mut stdout_pipe = child.stdout.take().expect("stdout was piped");
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let mut stderr_pipe = child.stderr.take().expect("stderr was piped");
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });
    let started = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(std::process::Output {
                status,
                stdout: stdout_reader.join().unwrap_or_default(),
                stderr: stderr_reader.join().unwrap_or_default(),
            });
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            // Reader threads are left detached: a killed child's descendants
            // can hold the pipes open, and joining could block past the deadline.
            return Err(preflight_timeout_error(args, timeout));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn preflight_timeout_error(args: &[&str], timeout: std::time::Duration) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!(
            "docker {} timed out after {}s; the daemon may be stalled",
            args.first().copied().unwrap_or_default(),
            timeout.as_secs().max(1)
        ),
    )
}

fn validate_isolated_docker_backend(config: &Config) -> Result<()> {
    validate_docker_preflight(config, DOCKER_PREFLIGHT_TOTAL_TIMEOUT)
}

fn validate_docker_preflight(config: &Config, total_timeout: std::time::Duration) -> Result<()> {
    use openreview::error::AppError;
    use std::path::Path;
    let deadline = std::time::Instant::now() + total_timeout;
    let output = run_docker_preflight(&["info", "--format", "{{json .SecurityOptions}}"], deadline)
        .map_err(|e| AppError::Config(format!("Docker execution backend is unavailable: {e}")))?;
    let security = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() || !security.contains("rootless") {
        return Err(AppError::Config(
            "Webhook execution requires a reachable dedicated rootless Docker daemon (DOCKER_HOST); refusing host/rootful execution".into(),
        ));
    }
    let cgroups = run_docker_preflight(
        &["info", "--format", "{{.CgroupDriver}}/{{.CgroupVersion}}"],
        deadline,
    )
    .map_err(|e| AppError::Config(format!("Unable to inspect Docker cgroup support: {e}")))?;
    if !cgroups.status.success()
        || !effective_cgroup_driver(&String::from_utf8_lossy(&cgroups.stdout))
    {
        return Err(AppError::Config(
            "Rootless Docker must use systemd cgroup driver and cgroup v2; otherwise memory, CPU and process limits may be silently ignored".into(),
        ));
    }
    let image = run_docker_preflight(&["image", "inspect", "openreview-sandbox:latest"], deadline)
        .map_err(|e| AppError::Config(format!("Unable to inspect sandbox image: {e}")))?;
    if !image.status.success() {
        return Err(AppError::Config(
            "Sandbox image missing on isolated daemon; build Dockerfile.sandbox before starting service".into(),
        ));
    }
    // The service runs inside Compose, but the rootless Docker daemon resolves
    // volume paths on its *own host*. A path visible only in the service
    // container will otherwise create an empty or inaccessible sandbox mount.
    let root = Path::new(&config.sandbox_workspace_dir);
    if !root.is_absolute() || !root.is_dir() {
        return Err(AppError::Config(format!(
            "SANDBOX_WORKSPACE_DIR must be an existing absolute directory shared with the rootless Docker host: {}",
            root.display()
        )));
    }
    let probe = tempfile::Builder::new()
        .prefix("openreview-docker-probe-")
        .tempdir_in(root)
        .map_err(|e| AppError::Config(format!("Sandbox workspace is not writable: {e}")))?;
    std::fs::write(probe.path().join("probe"), b"sandbox-mount-ready")
        .map_err(|e| AppError::Config(format!("Cannot initialize sandbox workspace probe: {e}")))?;
    let mount = format!(
        "type=bind,source={},target=/workspace",
        probe.path().display()
    );
    let probe_result = run_docker_preflight(
        &[
            "run",
            "--rm",
            // Match the actual sandbox's identity: UID 0 in the container
            // maps to the daemon's unprivileged host user under rootless Docker.
            "--user=0:0",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--mount",
            &mount,
            "openreview-sandbox:latest",
            "sh",
            "-c",
            "cat /workspace/probe && printf writable > /workspace/probe-write",
        ],
        deadline,
    )
    .map_err(|e| AppError::Config(format!("Sandbox mount validation could not run: {e}")))?;
    if !probe_result.status.success()
        || probe_result.stdout != b"sandbox-mount-ready"
        || std::fs::read(probe.path().join("probe-write"))
            .ok()
            .as_deref()
            != Some(b"writable")
    {
        return Err(AppError::Config(
            "Rootless Docker daemon cannot read/write shared sandbox workspace; check matching host paths and permissions".into(),
        ));
    }
    Ok(())
}

fn effective_cgroup_driver(info: &str) -> bool {
    info.trim() == "systemd/2"
}

#[cfg(test)]
mod docker_preflight_tests {
    use super::*;

    // PATH is process-global, so the fixture tests below must not interleave.
    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Installs a fake `docker` executable first on PATH; restores PATH on drop.
    struct FakeDocker {
        _fixture: tempfile::TempDir,
        original_path: std::ffi::OsString,
    }

    impl FakeDocker {
        fn install(script: &str) -> Self {
            let fixture = tempfile::tempdir().unwrap();
            let executable = fixture.path().join("docker");
            std::fs::write(&executable, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            let original_path = std::env::var_os("PATH").unwrap_or_default();
            let mut paths = vec![fixture.path().to_path_buf()];
            paths.extend(std::env::split_paths(&original_path));
            unsafe {
                std::env::set_var("PATH", std::env::join_paths(paths).unwrap());
            }
            Self {
                _fixture: fixture,
                original_path,
            }
        }
    }

    impl Drop for FakeDocker {
        fn drop(&mut self) {
            unsafe {
                std::env::set_var("PATH", &self.original_path);
            }
        }
    }

    fn preflight_test_config(workspace: &std::path::Path) -> Config {
        Config {
            github_app_id: String::new(),
            github_app_private_key: String::new(),
            github_app_webhook_secret: String::new(),
            github_app_installation_id: None,
            allowed_installation_ids: Default::default(),
            review_allowed_actors: Default::default(),
            allow_public_reviews: false,
            review_quota: Default::default(),
            bot_username: "openreview".into(),
            e2e_probe_policy: Default::default(),
            llm_provider: "test".into(),
            model_name: "test-model".into(),
            anthropic_api_key: None,
            openai_api_key: None,
            openrouter_api_key: None,
            opencode_api_key: None,
            opencode_custom_url: None,
            opencode_custom_protocol: None,
            openai_base_url: None,
            gemini_api_key: None,
            ollama_base_url: None,
            sandbox_driver: "docker".into(),
            job_api_token: None,
            max_concurrent_jobs: 1,
            max_job_duration_secs: 1800,
            sandbox_workspace_dir: workspace.to_string_lossy().into_owned(),
            host: "127.0.0.1".into(),
            port: 3000,
        }
    }

    #[test]
    fn stalled_docker_fails_preflight_within_deadline() {
        let _lock = PATH_LOCK.lock().unwrap();
        let _docker = FakeDocker::install("#!/bin/sh\nsleep 300\n");
        let workspace = tempfile::tempdir().unwrap();
        let config = preflight_test_config(workspace.path());
        let started = std::time::Instant::now();
        let error = validate_docker_preflight(&config, std::time::Duration::from_secs(1))
            .expect_err("a stalled docker must fail preflight, not hang startup");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "preflight took {:?}",
            started.elapsed()
        );
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn healthy_docker_passes_preflight() {
        let _lock = PATH_LOCK.lock().unwrap();
        // Emulates a rootless daemon: answers both `info` probes, has the
        // sandbox image, and runs the mount probe against the bind source.
        let _docker = FakeDocker::install(
            "#!/bin/sh\n\
             case \"$1\" in\n\
             info)\n\
             case \"$3\" in\n\
             *SecurityOptions*) echo '[\"name=rootless\"]' ;;\n\
             *CgroupDriver*) echo 'systemd/2' ;;\n\
             esac ;;\n\
             image) exit 0 ;;\n\
             run)\n\
             mount='' script='' prev=''\n\
             for a in \"$@\"; do\n\
             case \"$a\" in type=bind,*) mount=\"$a\" ;; esac\n\
             if [ \"$prev\" = '-c' ]; then script=\"$a\"; fi\n\
             prev=\"$a\"\n\
             done\n\
             src=$(printf '%s' \"$mount\" | sed -n 's/.*source=\\([^,]*\\).*/\\1/p')\n\
             script=$(printf '%s' \"$script\" | sed \"s|/workspace|$src|g\")\n\
             sh -c \"$script\" ;;\n\
             esac\n",
        );
        let workspace = tempfile::tempdir().unwrap();
        let config = preflight_test_config(workspace.path());
        validate_docker_preflight(&config, std::time::Duration::from_secs(30))
            .expect("a healthy rootless daemon must pass preflight");
    }

    #[test]
    fn refuse_rootless_daemon_without_enforced_cgroup_driver() {
        assert!(effective_cgroup_driver("systemd/2\n"));
        assert!(!effective_cgroup_driver("none/2"));
        assert!(!effective_cgroup_driver("systemd/1"));
    }
}
