use crate::error::{AppError, Result};
use crate::jobs::ReviewQuotaLimits;
use std::collections::HashSet;
use std::env;

// This structure holds installation private keys, webhook HMAC material, and
// provider credentials; never derive Debug and accidentally log the secrets.
#[derive(Clone)]
pub struct Config {
    pub github_app_id: String,
    pub github_app_private_key: String,
    pub github_app_webhook_secret: String,
    pub github_app_installation_id: Option<u64>,
    pub allowed_installation_ids: HashSet<u64>,
    pub review_allowed_actors: HashSet<String>,
    pub allow_public_reviews: bool,
    pub review_quota: ReviewQuotaLimits,
    pub bot_username: String,
    pub e2e_probe_policy: crate::e2e::probe::E2eProbePolicy,

    pub llm_provider: String,
    pub model_name: String,
    pub anthropic_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub openrouter_api_key: Option<String>,
    pub opencode_api_key: Option<String>,
    pub opencode_custom_url: Option<String>,
    pub opencode_custom_protocol: Option<String>,
    pub openai_base_url: Option<String>,
    pub gemini_api_key: Option<String>,
    pub ollama_base_url: Option<String>,

    pub sandbox_driver: String,
    pub job_api_token: Option<String>,
    pub max_concurrent_jobs: usize,
    pub max_job_duration_secs: u64,
    pub sandbox_workspace_dir: String,
    pub host: String,
    pub port: u16,
}

fn read_review_quota(name: &str, default: usize) -> Result<usize> {
    let value = match env::var(name) {
        Ok(raw) => raw.parse::<usize>().map_err(|_| {
            AppError::Config(format!(
                "{name} must be a positive integer between 1 and 10000"
            ))
        })?,
        Err(env::VarError::NotPresent) => default,
        Err(err) => return Err(AppError::Config(format!("Cannot read {name}: {err}"))),
    };
    if !(1..=10_000).contains(&value) {
        return Err(AppError::Config(format!(
            "{name} must be between 1 and 10000"
        )));
    }
    Ok(value)
}

// An absent or empty LLM_MODEL means "use the provider's own default";
// Compose passes the variable through empty when the host omits it, so both
// spellings must resolve identically.
fn resolve_model_name(provider: &str, configured: Option<&str>) -> String {
    match configured {
        Some(model) if !model.trim().is_empty() => model.to_string(),
        _ => match provider {
            "openai" => "gpt-4o".to_string(),
            "gemini" => "gemini-2.5-flash".to_string(),
            "ollama" => "deepseek-r1:latest".to_string(),
            // Aggregators have no single safe default model; require an exact
            // identifier from the customer's own account / subscription.
            "openrouter" | "opencode" | "opencode_go" | "opencode_custom" => String::new(),
            _ => "claude-3-7-sonnet-20250219".to_string(),
        },
    }
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let github_app_id = env::var("GITHUB_APP_ID").unwrap_or_default();
        let github_app_private_key = env::var("GITHUB_APP_PRIVATE_KEY")
            .map(|k| k.replace("\\n", "\n"))
            .unwrap_or_default();
        let github_app_webhook_secret = env::var("GITHUB_APP_WEBHOOK_SECRET").unwrap_or_default();

        let github_app_installation_id = env::var("GITHUB_APP_INSTALLATION_ID")
            .ok()
            .and_then(|id| id.parse::<u64>().ok());
        // A public GitHub App can be installed by any GitHub account. Signed
        // webhooks alone do not grant permission to spend this operator's LLM
        // budget or launch sandboxes. Default deny until explicitly approved.
        let mut allowed_installation_ids = HashSet::new();
        if let Ok(ids) = env::var("ALLOWED_INSTALLATION_IDS") {
            for item in ids.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let id = item.parse::<u64>().map_err(|_| {
                    AppError::Config(format!(
                        "Invalid ALLOWED_INSTALLATION_IDS entry '{item}': expected numeric GitHub installation ID"
                    ))
                })?;
                if id == 0 {
                    return Err(AppError::Config(
                        "ALLOWED_INSTALLATION_IDS must contain nonzero installation IDs".into(),
                    ));
                }
                allowed_installation_ids.insert(id);
            }
        }

        // Paid review permissions are operator-controlled. No commenter is
        // authorized by default, even inside an approved installation.
        let review_allowed_actors: HashSet<String> = env::var("REVIEW_ALLOWED_ACTORS")
            .unwrap_or_default()
            .split(',')
            .map(|actor| actor.trim().trim_start_matches('@').to_ascii_lowercase())
            .filter(|actor| !actor.is_empty())
            .collect();
        for actor in &review_allowed_actors {
            if actor.len() > 39
                || actor.starts_with('-')
                || actor.ends_with('-')
                || !actor
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(AppError::Config(
                    "REVIEW_ALLOWED_ACTORS contains an invalid GitHub login".into(),
                ));
            }
        }
        let allow_public_reviews = match env::var("ALLOW_PUBLIC_REVIEWS").as_deref() {
            Ok("true" | "1") => true,
            Ok("false" | "0") | Err(env::VarError::NotPresent) => false,
            _ => {
                return Err(AppError::Config(
                    "ALLOW_PUBLIC_REVIEWS must be true or false".into(),
                ));
            }
        };
        let review_quota = ReviewQuotaLimits {
            actor_per_day: read_review_quota("REVIEW_ACTOR_DAILY_LIMIT", 2)?,
            repo_per_day: read_review_quota("REVIEW_REPO_DAILY_LIMIT", 10)?,
            installation_per_day: read_review_quota("REVIEW_INSTALLATION_DAILY_LIMIT", 30)?,
        };
        let bot_username = env::var("BOT_USERNAME").unwrap_or_else(|_| "openreview".to_string());
        let e2e_preview_config = env::var("E2E_ALLOWED_PREVIEWS").unwrap_or_default();
        let e2e_probe_policy = crate::e2e::probe::E2eProbePolicy::from_json(
            if e2e_preview_config.trim().is_empty() {
                "{}"
            } else {
                &e2e_preview_config
            },
        )?;

        let llm_provider = env::var("LLM_PROVIDER")
            .unwrap_or_else(|_| "anthropic".to_string())
            .to_lowercase();

        let model_name = resolve_model_name(&llm_provider, env::var("LLM_MODEL").ok().as_deref());

        let anthropic_api_key = env::var("ANTHROPIC_API_KEY").ok();
        let openai_api_key = env::var("OPENAI_API_KEY").ok();
        let openrouter_api_key = env::var("OPENROUTER_API_KEY").ok();
        let opencode_api_key = env::var("OPENCODE_API_KEY").ok();
        let opencode_custom_url = env::var("OPENCODE_CUSTOM_URL")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let opencode_custom_protocol = env::var("OPENCODE_CUSTOM_PROTOCOL")
            .ok()
            .filter(|value| !value.trim().is_empty());
        let openai_base_url = env::var("OPENAI_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let gemini_api_key = env::var("GEMINI_API_KEY").ok();
        let ollama_base_url = env::var("OLLAMA_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let sandbox_driver = env::var("SANDBOX_DRIVER")
            .unwrap_or_else(|_| "docker".to_string())
            .to_lowercase();
        let job_api_token = env::var("JOB_API_TOKEN")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let max_concurrent_jobs = match env::var("MAX_CONCURRENT_JOBS") {
            Ok(value) => value.parse::<usize>().map_err(|_| {
                AppError::Config(
                    "MAX_CONCURRENT_JOBS must be a positive integer between 1 and 100".into(),
                )
            })?,
            Err(env::VarError::NotPresent) => 10,
            Err(err) => {
                return Err(AppError::Config(format!(
                    "MAX_CONCURRENT_JOBS cannot be read: {err}"
                )));
            }
        };
        let max_job_duration_secs = match env::var("MAX_JOB_DURATION_SECS") {
            Ok(value) => value.parse::<u64>().map_err(|_| {
                AppError::Config(
                    "MAX_JOB_DURATION_SECS must be an integer between 1 and 86400".into(),
                )
            })?,
            Err(env::VarError::NotPresent) => 1800,
            Err(err) => {
                return Err(AppError::Config(format!(
                    "Cannot read MAX_JOB_DURATION_SECS: {err}"
                )));
            }
        };
        if !(1..=86_400).contains(&max_job_duration_secs) {
            return Err(AppError::Config(
                "MAX_JOB_DURATION_SECS must be between 1 and 86400".into(),
            ));
        }
        let sandbox_workspace_dir = env::var("SANDBOX_WORKSPACE_DIR")
            .unwrap_or_else(|_| "/srv/openreview/workspaces".into());

        let host = env::var("HOST").unwrap_or_else(|_| "0.0.0.0".to_string());

        let port = env::var("PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(3000);

        Ok(Self {
            github_app_id,
            github_app_private_key,
            github_app_webhook_secret,
            github_app_installation_id,
            allowed_installation_ids,
            review_allowed_actors,
            allow_public_reviews,
            review_quota,
            bot_username,
            e2e_probe_policy,
            llm_provider,
            model_name,
            anthropic_api_key,
            openai_api_key,
            openrouter_api_key,
            opencode_api_key,
            opencode_custom_url,
            opencode_custom_protocol,
            openai_base_url,
            gemini_api_key,
            ollama_base_url,
            sandbox_driver,
            job_api_token,
            max_concurrent_jobs,
            max_job_duration_secs,
            sandbox_workspace_dir,
            host,
            port,
        })
    }

    pub fn review_actor_allowed(&self, actor: &str) -> bool {
        !actor.trim().is_empty()
            && (self.allow_public_reviews
                || self
                    .review_allowed_actors
                    .contains(&actor.to_ascii_lowercase()))
    }

    pub fn validate_github_credentials(&self) -> Result<()> {
        if self.github_app_id.is_empty() {
            return Err(AppError::Config("GITHUB_APP_ID is missing".to_string()));
        }
        if self.github_app_private_key.is_empty() {
            return Err(AppError::Config(
                "GITHUB_APP_PRIVATE_KEY is missing".to_string(),
            ));
        }
        if self.github_app_webhook_secret.is_empty() {
            return Err(AppError::Config(
                "GITHUB_APP_WEBHOOK_SECRET is missing".to_string(),
            ));
        }
        Ok(())
    }

    pub fn validate_llm_credentials(&self) -> Result<()> {
        if self.model_name.trim().is_empty() {
            return Err(AppError::Config(format!(
                "LLM_MODEL must be set to an accessible model ID for provider '{}'",
                self.llm_provider
            )));
        }
        match self.llm_provider.as_str() {
            "anthropic" => {
                if self.anthropic_api_key.as_deref().unwrap_or("").is_empty() {
                    return Err(AppError::Config(
                        "ANTHROPIC_API_KEY is required for Anthropic provider".to_string(),
                    ));
                }
            }
            "openai" => {
                if self.openai_api_key.as_deref().unwrap_or("").is_empty() {
                    return Err(AppError::Config(
                        "OPENAI_API_KEY is required for OpenAI provider".to_string(),
                    ));
                }
            }
            "openrouter" => {
                if self
                    .openrouter_api_key
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                {
                    return Err(AppError::Config(
                        "OPENROUTER_API_KEY is required for OpenRouter provider".to_string(),
                    ));
                }
            }
            "opencode" | "opencode_go" | "opencode_custom" => {
                if self
                    .opencode_api_key
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                {
                    return Err(AppError::Config(
                        "OPENCODE_API_KEY is required for OpenCode Console provider".to_string(),
                    ));
                }
                if self.llm_provider == "opencode_custom" {
                    self.validated_opencode_custom_url()?;
                    match self.opencode_custom_protocol.as_deref() {
                        Some("chat" | "responses" | "anthropic" | "gemini") => {}
                        _ => return Err(AppError::Config(
                            "OPENCODE_CUSTOM_PROTOCOL must be chat, responses, anthropic, or gemini"
                                .into(),
                        )),
                    }
                }
            }
            "gemini" => {
                if self.gemini_api_key.as_deref().unwrap_or("").is_empty() {
                    return Err(AppError::Config(
                        "GEMINI_API_KEY is required for Gemini provider".to_string(),
                    ));
                }
            }
            "ollama" => {
                // Ollama local endpoint requires no API key
            }
            other => {
                return Err(AppError::Config(format!(
                    "Unsupported LLM provider '{other}'. Supported: anthropic, openai, openrouter, opencode, opencode_go, opencode_custom, gemini, ollama"
                )));
            }
        }
        Ok(())
    }

    /// Only send OPENCODE_API_KEY to OpenCode's HTTPS connection gateway.
    /// Never allow an arbitrary URL here: this token can access a user's models and budget.
    pub fn validated_opencode_custom_url(&self) -> Result<String> {
        let input = self
            .opencode_custom_url
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| AppError::Config("OPENCODE_CUSTOM_URL is required".into()))?;
        let url = reqwest::Url::parse(input).map_err(|_| {
            AppError::Config("OPENCODE_CUSTOM_URL must be an OpenCode connection URL".into())
        })?;
        let connection = url.path().strip_prefix("/inference/custom/conn_");
        if url.scheme() != "https"
            || url.host_str() != Some("opencode.ai")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || connection.is_none_or(|id| {
                id.is_empty()
                    || !id
                        .bytes()
                        .all(|character| character.is_ascii_alphanumeric())
            })
        {
            return Err(AppError::Config(
                "OPENCODE_CUSTOM_URL must be https://opencode.ai/inference/custom/conn_<id>".into(),
            ));
        }
        Ok(url.to_string().trim_end_matches('/').to_owned())
    }

    pub fn validate_for_serve(&self) -> Result<()> {
        self.validate_github_credentials()?;
        self.validate_llm_credentials()?;
        if self.sandbox_driver != "docker" {
            return Err(AppError::Config(
                "Webhook service requires SANDBOX_DRIVER=docker; local mode is for trusted CLI development only".to_string(),
            ));
        }
        if self.job_api_token.as_deref().unwrap_or("").len() < 32 {
            return Err(AppError::Config(
                "JOB_API_TOKEN must be configured with at least 32 characters to protect job metadata".to_string(),
            ));
        }
        if !(1..=100).contains(&self.max_concurrent_jobs) {
            return Err(AppError::Config(
                "MAX_CONCURRENT_JOBS must be between 1 and 100".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_model_name;

    #[test]
    fn omitted_model_uses_provider_specific_default() {
        assert_eq!(
            resolve_model_name("anthropic", None),
            "claude-3-7-sonnet-20250219"
        );
        assert_eq!(resolve_model_name("openai", None), "gpt-4o");
        assert_eq!(resolve_model_name("gemini", None), "gemini-2.5-flash");
        assert_eq!(resolve_model_name("ollama", None), "deepseek-r1:latest");
        // Aggregators have no safe default; the model stays empty so
        // validation can require an explicit identifier.
        for provider in ["openrouter", "opencode", "opencode_go", "opencode_custom"] {
            assert_eq!(resolve_model_name(provider, None), "", "{provider}");
        }
    }

    #[test]
    fn empty_model_is_treated_as_omitted() {
        // Compose passes LLM_MODEL through as an empty string when the host
        // does not set it; that must resolve exactly like an absent variable.
        assert_eq!(resolve_model_name("openai", Some("")), "gpt-4o");
        assert_eq!(resolve_model_name("gemini", Some("  ")), "gemini-2.5-flash");
        assert_eq!(resolve_model_name("openrouter", Some("")), "");
    }

    #[test]
    fn explicit_model_is_preserved_for_every_provider() {
        for provider in ["anthropic", "openai", "gemini", "ollama", "openrouter"] {
            assert_eq!(
                resolve_model_name(provider, Some("my-model-1")),
                "my-model-1",
                "{provider}"
            );
        }
    }

    #[test]
    fn compose_files_do_not_inject_a_provider_independent_model_default() {
        for (name, contents) in [
            ("docker-compose.yml", include_str!("../docker-compose.yml")),
            (
                "skills/openreview/assets/docker-compose.openreview.yml",
                include_str!("../skills/openreview/assets/docker-compose.openreview.yml"),
            ),
            (
                "skills/openreview-orchestrator/assets/docker-compose.openreview.yml",
                include_str!(
                    "../skills/openreview-orchestrator/assets/docker-compose.openreview.yml"
                ),
            ),
        ] {
            assert!(
                contents.contains("LLM_MODEL=${LLM_MODEL:-}"),
                "{name} must pass LLM_MODEL through without a baked-in default"
            );
            assert!(
                !contents.contains("LLM_MODEL=${LLM_MODEL:-claude"),
                "{name} must not inject the Anthropic model for other providers"
            );
        }
    }
}
