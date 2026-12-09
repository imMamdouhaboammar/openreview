# OpenReview Configuration Specification (`openreview.config.json`)

This document defines the schema, default values, and operational semantics for configuring OpenReview on any repository.

---

## Runtime Contract

The native engine loads this file at startup (`Config::from_env_with_file`).
It is **not** planning data: every field below has an observable runtime
effect, and the loader **rejects any field it does not read** instead of
silently ignoring it.

- **Location** (first match wins): `--config <path>` CLI flag →
  `OPENREVIEW_CONFIG` environment variable → `./openreview.config.json` →
  `/etc/openreview/openreview.config.json` (the path the bundled Compose
  asset mounts read-only).
- **Precedence**: environment variable > JSON file > built-in default.
- **Credentials are environment-only.** GitHub App keys, webhook secrets,
  and LLM API keys are never read from this file; a credential field in the
  JSON is an unknown field and is rejected.
- **Field mapping**: `bot_username` → `BOT_USERNAME`, `server.host` →
  `HOST`, `server.port` → `PORT`, `sandbox.driver` → `SANDBOX_DRIVER`,
  `llm.provider` → `LLM_PROVIDER`, `llm.model` → `LLM_MODEL`.
- Settings that have no JSON field (quotas, allowlists, ReAct loop fences,
  job limits) are environment-only; see the `.env.example` specification
  below and `src/config.rs`.

---

## JSON Schema Definition

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "OpenReviewConfig",
  "type": "object",
  "properties": {
    "version": {
      "type": "string",
      "enum": ["1.0.0"]
    },
    "bot_username": {
      "type": "string",
      "default": "openreview",
      "description": "GitHub username or bot mention handle (without '@') that triggers on-demand reviews."
    },
    "server": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "host": { "type": "string", "default": "0.0.0.0" },
        "port": { "type": "integer", "minimum": 1, "maximum": 65535, "default": 3000 }
      }
    },
    "sandbox": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "driver": {
          "type": "string",
          "enum": ["local", "docker"],
          "default": "docker",
          "description": "Sandbox isolation driver: 'docker' uses isolated OCI containers; 'local' runs in temporary subprocess directories."
        }
      }
    },
    "llm": {
      "type": "object",
      "additionalProperties": false,
      "properties": {
        "provider": {
          "type": "string",
          "enum": ["anthropic", "openai", "openrouter", "opencode", "opencode_go", "opencode_custom", "gemini", "ollama"],
          "default": "anthropic"
        },
        "model": {
          "type": "string",
          "default": "claude-3-7-sonnet-20250219"
        }
      }
    }
  },
  "additionalProperties": false
}
```

---

## Canonical `.env.example` Specification

```bash
# =================================================================
# OpenReview Server & Daemon Settings
# =================================================================
HOST=0.0.0.0
PORT=3000
BOT_USERNAME=openreview

# =================================================================
# GitHub App Authentication (Mandatory for Webhook Mode)
# =================================================================
GITHUB_APP_ID=123456
GITHUB_APP_PRIVATE_KEY="-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA..."
GITHUB_APP_WEBHOOK_SECRET=your_secure_hmac_secret_token
GITHUB_APP_INSTALLATION_ID=98765432

# =================================================================
# LLM Provider Configuration
# Choose: anthropic | openai | openrouter | opencode | opencode_go |
#         opencode_custom | gemini | ollama
# =================================================================
LLM_PROVIDER=anthropic
LLM_MODEL=claude-3-7-sonnet-20250219
ANTHROPIC_API_KEY=sk-ant-api03-...

# Alternative Providers:
# OPENAI_API_KEY=sk-...
# OPENAI_BASE_URL=https://api.openai.com/v1
# GEMINI_API_KEY=AIzaSy...
# OLLAMA_BASE_URL=http://localhost:11434

# =================================================================
# Sandbox Isolation Driver ("docker" | "local")
# =================================================================
SANDBOX_DRIVER=docker
```
