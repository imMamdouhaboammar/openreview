use crate::error::{AppError, Result};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sha2::digest::KeyInit;

type HmacSha256 = Hmac<Sha256>;

pub fn verify_signature(secret: &str, body: &[u8], signature_header: &str) -> Result<bool> {
    if secret.is_empty() {
        return Err(AppError::Config("Webhook secret is empty".to_string()));
    }

    let expected_prefix = "sha256=";
    if !signature_header.starts_with(expected_prefix) {
        return Ok(false);
    }

    let signature_hex = &signature_header[expected_prefix.len()..];
    let decoded_signature = match hex::decode(signature_hex) {
        Ok(sig) => sig,
        Err(_) => return Ok(false),
    };

    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(m) => m,
        Err(_) => return Err(AppError::Internal("Failed to initialize HMAC".to_string())),
    };

    mac.update(body);
    Ok(mac.verify_slice(&decoded_signature).is_ok())
}

/// Sign a webhook body the way GitHub does, for the synthetic test sender.
pub fn sign_payload(secret: &str, body: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// Build the synthetic `issue_comment` payload for `test-webhook`.
///
/// The receiver requires `installation.id` before it enqueues anything
/// (see `webhook_handler`), so the payload must carry the installation
/// the operator explicitly picked for the test.
pub fn test_webhook_payload(
    bot_username: &str,
    repo: &str,
    pr: u64,
    installation_id: u64,
) -> serde_json::Value {
    serde_json::json!({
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
            "body": format!("@{bot_username} please review this PR"),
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
        },
        "installation": {
            "id": installation_id
        }
    })
}

/// The installation a test webhook targets must be chosen explicitly:
/// `--installation-id` wins, then the configured `GITHUB_APP_INSTALLATION_ID`.
pub fn resolve_test_installation_id(explicit: Option<u64>, configured: Option<u64>) -> Result<u64> {
    match explicit.or(configured) {
        Some(id) if id != 0 => Ok(id),
        _ => Err(AppError::Config(
            "test-webhook requires an explicit installation ID: pass --installation-id or set GITHUB_APP_INSTALLATION_ID to an installation listed in the receiver's ALLOWED_INSTALLATION_IDS".into(),
        )),
    }
}

/// A 2xx can still be a rejection: the receiver answers unapproved
/// installations with `{"status": "ignored", ...}` instead of enqueueing.
pub fn ensure_test_delivery_accepted(status: u16, body: &str) -> Result<()> {
    if !(200..300).contains(&status) {
        return Err(AppError::Internal(format!(
            "Test webhook rejected by receiver (HTTP {status}): {body}"
        )));
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body)
        && value.get("status").and_then(|s| s.as_str()) == Some("ignored")
    {
        let reason = value
            .get("reason")
            .and_then(|r| r.as_str())
            .unwrap_or("unknown");
        return Err(AppError::Internal(format!(
            "Test webhook ignored by receiver: {reason}"
        )));
    }
    Ok(())
}

/// Send the synthetic webhook and fail unless the receiver accepted it.
pub async fn send_test_webhook(
    url: &str,
    secret: &str,
    bot_username: &str,
    repo: &str,
    pr: u64,
    installation_id: u64,
) -> Result<(u16, String)> {
    let payload = test_webhook_payload(bot_username, repo, pr, installation_id);
    let body_bytes = serde_json::to_vec(&payload)
        .map_err(|e| AppError::Internal(format!("Failed to encode test payload: {e}")))?;
    let signature = sign_payload(secret, &body_bytes);
    // The receiver deduplicates on this header and rejects requests without it.
    let delivery_id = uuid::Uuid::new_v4().to_string();

    let resp = reqwest::Client::new()
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-GitHub-Event", "issue_comment")
        .header("X-GitHub-Delivery", delivery_id)
        .header("X-Hub-Signature-256", signature)
        .body(body_bytes)
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("Request failed: {e}")))?;

    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    ensure_test_delivery_accepted(status, &text)?;
    Ok((status, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_webhook_signature() {
        let secret = "test_webhook_secret_123";
        let body = b"{\"action\":\"created\",\"issue\":{\"number\":42}}";

        let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(body);
        let digest = mac.finalize().into_bytes();
        let header = format!("sha256={}", hex::encode(digest));

        assert!(verify_signature(secret, body, &header).unwrap());
    }

    #[test]
    fn test_invalid_webhook_signature() {
        let secret = "test_webhook_secret_123";
        let body = b"{\"action\":\"created\"}";
        let invalid_header =
            "sha256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        assert!(!verify_signature(secret, body, invalid_header).unwrap());
    }

    #[test]
    fn test_sign_payload_roundtrips_through_verify() {
        let secret = "test_webhook_secret_123";
        let body = b"{\"action\":\"created\"}";
        let header = sign_payload(secret, body);
        assert!(verify_signature(secret, body, &header).unwrap());
    }

    #[test]
    fn test_webhook_payload_carries_installation() {
        let payload = test_webhook_payload("openreview", "example/repo", 7, 8888);
        assert_eq!(payload["installation"]["id"], 8888);
        assert_eq!(payload["issue"]["number"], 7);
        assert_eq!(payload["repository"]["full_name"], "example/repo");
    }

    #[test]
    fn test_resolve_installation_id_requires_explicit_configuration() {
        assert_eq!(resolve_test_installation_id(Some(5), Some(9)).unwrap(), 5);
        assert_eq!(resolve_test_installation_id(None, Some(9)).unwrap(), 9);
        assert!(resolve_test_installation_id(None, None).is_err());
        assert!(resolve_test_installation_id(Some(0), None).is_err());
    }

    #[test]
    fn test_delivery_acceptance_checks_status_and_ignored_body() {
        assert!(ensure_test_delivery_accepted(202, "{\"status\":\"accepted\"}").is_ok());
        assert!(ensure_test_delivery_accepted(400, "missing delivery").is_err());
        let ignored = ensure_test_delivery_accepted(
            200,
            "{\"status\":\"ignored\",\"reason\":\"installation_not_approved\"}",
        );
        assert!(
            ignored
                .unwrap_err()
                .to_string()
                .contains("installation_not_approved")
        );
    }

    #[test]
    fn test_malformed_header() {
        let secret = "test_webhook_secret_123";
        let body = b"test";

        assert!(!verify_signature(secret, body, "invalid-prefix").unwrap());
        assert!(!verify_signature(secret, body, "sha256=not-hex!").unwrap());
    }
}
