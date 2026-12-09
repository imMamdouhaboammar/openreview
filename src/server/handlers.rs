use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use sha2::digest::KeyInit;
use std::future::Future;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::{error, info, warn};

use crate::error::AppError;
use crate::github::types::{IssueCommentPayload, PullRequestReviewCommentPayload};
use crate::github::verify_signature;
use crate::jobs::JobStatus;
use crate::server::state::AppState;
use crate::workflow::WorkflowParams;
use crate::workflow::command::{WorkflowMode, parse_bot_command};

/// Cancel an over-budget review or fix before it can occupy the job pool indefinitely.
async fn run_with_job_deadline<T, F>(limit: Duration, workflow: F) -> Result<T, AppError>
where
    F: Future<Output = Result<T, AppError>>,
{
    tokio::time::timeout(limit, workflow).await.map_err(|_| {
        AppError::Workflow(format!(
            "Workflow deadline exceeded after {} seconds",
            limit.as_secs()
        ))
    })?
}

/// Contain workflow panics so the surrounding job task can persist Failed
/// and decrement active-workflow metrics through its existing error path.
async fn run_workflow_catching_panics<F, T>(future: F) -> Result<T, AppError>
where
    F: std::future::Future<Output = Result<T, AppError>> + Send + 'static,
    T: Send + 'static,
{
    tokio::spawn(future).await.map_err(|error| {
        AppError::Internal(format!(
            "Workflow execution terminated unexpectedly: {error}"
        ))
    })?
}

pub async fn webhook_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    state
        .metrics
        .webhooks_received
        .fetch_add(1, Ordering::Relaxed);

    // 1. Signature Verification (Constant-Time HMAC SHA-256)
    let signature_header = headers
        .get("x-hub-signature-256")
        .and_then(|h| h.to_str().ok())
        .ok_or(AppError::MissingWebhookSignature)?;

    let is_valid = verify_signature(
        &state.config.github_app_webhook_secret,
        &body,
        signature_header,
    )?;

    if !is_valid {
        warn!("Invalid HMAC signature on GitHub webhook");
        return Err(AppError::InvalidWebhookSignature);
    }

    let event_type = headers
        .get("x-github-event")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    if matches!(event_type, "issue_comment" | "pull_request_review_comment") {
        let envelope: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| AppError::Internal(format!("Invalid webhook envelope: {e}")))?;
        let installation_id = envelope
            .pointer("/installation/id")
            .and_then(|v| v.as_u64())
            .ok_or(AppError::MissingInstallationId)?;
        if !state
            .config
            .allowed_installation_ids
            .contains(&installation_id)
        {
            warn!(
                "Ignoring webhook from unapproved GitHub installation {}",
                installation_id
            );
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "status": "ignored",
                    "reason": "installation_not_approved"
                })),
            )
                .into_response());
        }
    }

    // 2. Delivery Idempotency and Deduplication
    let delivery_id = headers
        .get("x-github-delivery")
        .and_then(|h| h.to_str().ok())
        .filter(|s| !s.is_empty())
        .ok_or(AppError::MissingDeliveryId)?
        .to_string();

    // 3. Identify Event Type

    match event_type {
        "issue_comment" => {
            let payload: IssueCommentPayload = serde_json::from_slice(&body)
                .map_err(|e| AppError::Internal(format!("Failed to parse issue_comment: {e}")))?;

            if payload.action == "created"
                && !is_bot_actor(&payload.comment.user, &state.config.bot_username)
                && payload.issue.pull_request.is_some()
                && let Some(cmd) =
                    parse_bot_command(&payload.comment.body, &state.config.bot_username)
            {
                let installation_id = payload.installation.map(|i| i.id);
                let repo_full_name = payload.repository.full_name.clone();
                let pr_number = payload.issue.number;
                let comment_id = payload.comment.id;
                let actor = payload.comment.user.login.clone();
                let comment_body = payload.comment.body.clone();

                if cmd.mode == WorkflowMode::Review && !state.config.review_actor_allowed(&actor) {
                    state.jobs.register_delivery(&delivery_id).await?;
                    state
                        .metrics
                        .reviews_rejected
                        .fetch_add(1, Ordering::Relaxed);
                    return Ok(review_rejected_response("review_actor_not_approved"));
                }

                info!(
                    "Bot commanded ({:?}) by @{} in comment #{} on repo {}",
                    cmd.mode, actor, pr_number, repo_full_name
                );

                let job = state
                    .jobs
                    .create_job_with_limits(
                        &delivery_id,
                        "issue_comment",
                        &repo_full_name,
                        pr_number,
                        installation_id,
                        &actor,
                        cmd.mode,
                        Some(state.config.review_quota),
                    )
                    .await;
                let job = match job {
                    Ok(job) => job,
                    Err(AppError::Unauthorized(_)) if cmd.mode == WorkflowMode::Review => {
                        state.jobs.register_delivery(&delivery_id).await?;
                        state
                            .metrics
                            .reviews_rejected
                            .fetch_add(1, Ordering::Relaxed);
                        return Ok(review_rejected_response("review_quota_exhausted"));
                    }
                    Err(err) => return Err(err),
                };
                let Some(job) = job else {
                    return Ok(duplicate_delivery_response(&delivery_id));
                };

                let coordinator = state.coordinator.clone();
                let metrics = state.metrics.clone();
                let jobs = state.jobs.clone();
                let job_id = job.id.clone();
                let mode = cmd.mode;
                let max_job_duration = Duration::from_secs(state.config.max_job_duration_secs);

                metrics.active_workflows.fetch_add(1, Ordering::Relaxed);

                tokio::spawn(async move {
                    let sem = jobs.semaphore();
                    let _permit = sem.acquire().await;
                    if !persist_job_status(&jobs, &job_id, JobStatus::Running, None).await {
                        // Never run side effects for a job whose state cannot
                        // be recorded; leave a durable terminal outcome instead.
                        record_job_outcome(
                            &jobs,
                            &metrics,
                            &job_id,
                            mode,
                            false,
                            Some(
                                "Job status persistence failed before execution started"
                                    .to_string(),
                            ),
                        )
                        .await;
                        metrics.active_workflows.fetch_sub(1, Ordering::Relaxed);
                        return;
                    }

                    let params = WorkflowParams {
                        repo_full_name: repo_full_name.clone(),
                        pr_number,
                        base_branch: "main".to_string(),
                        pr_branch: "HEAD".to_string(),
                        comment_id: Some(comment_id),
                        installation_id,
                        mode,
                        actor: actor.clone(),
                        dry_run: false,
                        head_sha: None,
                        from_webhook: true,
                        messages: vec![crate::workflow::ThreadMessage {
                            role: "user".to_string(),
                            content: if !cmd.prompt.is_empty() {
                                cmd.prompt
                            } else {
                                comment_body
                            },
                        }],
                    };

                    match run_workflow_catching_panics(async move {
                        run_with_job_deadline(
                            max_job_duration,
                            coordinator.execute_bot_workflow(params),
                        )
                        .await
                    })
                    .await
                    {
                        Ok(res) => {
                            if res.success {
                                if record_job_outcome(&jobs, &metrics, &job_id, mode, true, None)
                                    .await
                                {
                                    info!(
                                        "Job {} completed successfully for PR #{}",
                                        job_id, pr_number
                                    );
                                }
                            } else {
                                let err = res.error_message.unwrap_or_else(|| {
                                    "Agent loop terminated with error".to_string()
                                });
                                record_job_outcome(
                                    &jobs,
                                    &metrics,
                                    &job_id,
                                    mode,
                                    false,
                                    Some(err.clone()),
                                )
                                .await;
                                warn!("Job {} finished with failure: {}", job_id, err);
                            }
                        }
                        Err(e) => {
                            record_job_outcome(
                                &jobs,
                                &metrics,
                                &job_id,
                                mode,
                                false,
                                Some(e.to_string()),
                            )
                            .await;
                            error!("Job {} encountered critical error: {}", job_id, e);
                        }
                    }
                    metrics.active_workflows.fetch_sub(1, Ordering::Relaxed);
                });

                return Ok((
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "status": "accepted",
                        "job_id": job.id,
                        "delivery_id": delivery_id,
                        "mode": mode.to_string()
                    })),
                )
                    .into_response());
            }
        }
        "pull_request_review_comment" => {
            let payload: PullRequestReviewCommentPayload = serde_json::from_slice(&body)
                .map_err(|e| AppError::Internal(format!("Failed to parse review_comment: {e}")))?;

            if payload.action == "created"
                && !is_bot_actor(&payload.comment.user, &state.config.bot_username)
                && let Some(cmd) =
                    parse_bot_command(&payload.comment.body, &state.config.bot_username)
            {
                let installation_id = payload.installation.map(|i| i.id);
                let repo_full_name = payload.repository.full_name.clone();
                let pr_number = payload.pull_request.number;
                let comment_id = payload.comment.id;
                let actor = payload.comment.user.login.clone();
                let base_branch = payload.pull_request.base.r#ref.clone();
                let pr_branch = payload.pull_request.head.r#ref.clone();
                let head_sha = payload.pull_request.head.sha.clone();
                let comment_body = payload.comment.body.clone();

                if cmd.mode == WorkflowMode::Review && !state.config.review_actor_allowed(&actor) {
                    state.jobs.register_delivery(&delivery_id).await?;
                    state
                        .metrics
                        .reviews_rejected
                        .fetch_add(1, Ordering::Relaxed);
                    return Ok(review_rejected_response("review_actor_not_approved"));
                }

                let job = state
                    .jobs
                    .create_job_with_limits(
                        &delivery_id,
                        "pull_request_review_comment",
                        &repo_full_name,
                        pr_number,
                        installation_id,
                        &actor,
                        cmd.mode,
                        Some(state.config.review_quota),
                    )
                    .await;
                let job = match job {
                    Ok(job) => job,
                    Err(AppError::Unauthorized(_)) if cmd.mode == WorkflowMode::Review => {
                        state.jobs.register_delivery(&delivery_id).await?;
                        state
                            .metrics
                            .reviews_rejected
                            .fetch_add(1, Ordering::Relaxed);
                        return Ok(review_rejected_response("review_quota_exhausted"));
                    }
                    Err(err) => return Err(err),
                };
                let Some(job) = job else {
                    return Ok(duplicate_delivery_response(&delivery_id));
                };

                let coordinator = state.coordinator.clone();
                let metrics = state.metrics.clone();
                let jobs = state.jobs.clone();
                let job_id = job.id.clone();
                let mode = cmd.mode;
                let max_job_duration = Duration::from_secs(state.config.max_job_duration_secs);

                metrics.active_workflows.fetch_add(1, Ordering::Relaxed);

                tokio::spawn(async move {
                    let sem = jobs.semaphore();
                    let _permit = sem.acquire().await;
                    if !persist_job_status(&jobs, &job_id, JobStatus::Running, None).await {
                        // Never run side effects for a job whose state cannot
                        // be recorded; leave a durable terminal outcome instead.
                        record_job_outcome(
                            &jobs,
                            &metrics,
                            &job_id,
                            mode,
                            false,
                            Some(
                                "Job status persistence failed before execution started"
                                    .to_string(),
                            ),
                        )
                        .await;
                        metrics.active_workflows.fetch_sub(1, Ordering::Relaxed);
                        return;
                    }

                    let params = WorkflowParams {
                        repo_full_name,
                        pr_number,
                        base_branch,
                        pr_branch,
                        comment_id: Some(comment_id),
                        installation_id,
                        mode,
                        actor,
                        dry_run: false,
                        head_sha: Some(head_sha),
                        from_webhook: true,
                        messages: vec![crate::workflow::ThreadMessage {
                            role: "user".to_string(),
                            content: if !cmd.prompt.is_empty() {
                                cmd.prompt
                            } else {
                                comment_body
                            },
                        }],
                    };

                    match run_workflow_catching_panics(async move {
                        run_with_job_deadline(
                            max_job_duration,
                            coordinator.execute_bot_workflow(params),
                        )
                        .await
                    })
                    .await
                    {
                        Ok(res) => {
                            if res.success {
                                record_job_outcome(&jobs, &metrics, &job_id, mode, true, None)
                                    .await;
                            } else {
                                let err = res.error_message.unwrap_or_else(|| {
                                    "Agent loop terminated with error".to_string()
                                });
                                record_job_outcome(
                                    &jobs,
                                    &metrics,
                                    &job_id,
                                    mode,
                                    false,
                                    Some(err),
                                )
                                .await;
                            }
                        }
                        Err(e) => {
                            record_job_outcome(
                                &jobs,
                                &metrics,
                                &job_id,
                                mode,
                                false,
                                Some(e.to_string()),
                            )
                            .await;
                            error!("Review workflow failed: {e}");
                        }
                    }
                    metrics.active_workflows.fetch_sub(1, Ordering::Relaxed);
                });

                return Ok((
                    StatusCode::ACCEPTED,
                    Json(json!({
                        "status": "accepted",
                        "job_id": job.id,
                        "delivery_id": delivery_id,
                        "mode": mode.to_string()
                    })),
                )
                    .into_response());
            }
        }
        "installation" | "installation_repositories" => {
            // Revoke cached credentials when installation membership or access changes.
            if let Ok(envelope) = serde_json::from_slice::<serde_json::Value>(&body)
                && let Some(id) = envelope
                    .pointer("/installation/id")
                    .and_then(|v| v.as_u64())
            {
                state.coordinator.token_manager.invalidate(id).await;
            }
            info!("Received GitHub App installation lifecycle event: {event_type}");
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "status": "lifecycle_acknowledged",
                    "event": event_type
                })),
            )
                .into_response());
        }
        _ => {}
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ignored",
            "event": event_type
        })),
    )
        .into_response())
}

fn review_rejected_response(reason: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({"status": "ignored", "reason": reason})),
    )
        .into_response()
}

fn duplicate_delivery_response(delivery_id: &str) -> Response {
    info!("Duplicate webhook delivery {} ignored", delivery_id);
    (
        StatusCode::OK,
        Json(json!({
            "status": "ignored", "reason": "duplicate_delivery", "delivery_id": delivery_id
        })),
    )
        .into_response()
}

async fn persist_job_status(
    manager: &crate::jobs::JobManager,
    id: &str,
    status: JobStatus,
    error: Option<String>,
) -> bool {
    // Bounded retry: a transient storage failure must not lose a status transition.
    for attempt in 0..3 {
        match manager.update_status(id, status, error.clone()).await {
            Ok(()) => return true,
            Err(e) => {
                error!(
                    "Cannot persist job {id} status (attempt {}): {e}",
                    attempt + 1
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    false
}

/// Count a terminal outcome in metrics only once it is durably persisted.
/// On failure the job keeps its previous non-terminal status (recoverable at
/// restart) and the failure is counted instead of a false completion.
async fn record_job_outcome(
    jobs: &crate::jobs::JobManager,
    metrics: &crate::server::state::Metrics,
    job_id: &str,
    mode: WorkflowMode,
    succeeded: bool,
    error: Option<String>,
) -> bool {
    let status = if succeeded {
        JobStatus::Completed
    } else {
        JobStatus::Failed
    };
    if !persist_job_status(jobs, job_id, status, error).await {
        metrics
            .job_persistence_failures
            .fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let counter = match (mode, succeeded) {
        (WorkflowMode::Fix, true) => &metrics.fixes_completed,
        (WorkflowMode::Fix, false) => &metrics.fixes_failed,
        (WorkflowMode::Review, true) => &metrics.reviews_completed,
        (WorkflowMode::Review, false) => &metrics.reviews_failed,
    };
    counter.fetch_add(1, Ordering::Relaxed);
    true
}

fn is_bot_actor(user: &crate::github::types::User, bot_username: &str) -> bool {
    user.r#type.eq_ignore_ascii_case("bot")
        || user
            .login
            .eq_ignore_ascii_case(&format!("{bot_username}[bot]"))
}

pub async fn get_job_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<crate::jobs::JobRecord>, StatusCode> {
    authorize_job_api(&headers, &state.config)?;
    match state.jobs.get_job(&id).await {
        Some(job) => Ok(Json(job)),
        None => Err(StatusCode::NOT_FOUND),
    }
}

pub async fn list_jobs_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<crate::jobs::JobRecord>>, StatusCode> {
    authorize_job_api(&headers, &state.config)?;
    Ok(Json(state.jobs.list_jobs().await))
}

fn authorize_job_api(
    headers: &HeaderMap,
    config: &crate::config::Config,
) -> Result<(), StatusCode> {
    let configured = config
        .job_api_token
        .as_deref()
        .filter(|token| token.len() >= 32)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    // Compare keyed digests without revealing a matching token prefix through timing.
    let mut mac = Hmac::<Sha256>::new_from_slice(configured.as_bytes())
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    mac.update(b"openreview-job-api-auth-v1");
    let mut expected = Hmac::<Sha256>::new_from_slice(provided.as_bytes())
        .map_err(|_| StatusCode::UNAUTHORIZED)?;
    expected.update(b"openreview-job-api-auth-v1");
    mac.verify_slice(&expected.finalize().into_bytes())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

pub async fn manifest_handler() -> Json<serde_json::Value> {
    Json(json!({
        "name": "OpenReview AI Agent",
        "url": "https://github.com/imMamdouhaboammar/openreview",
        "hook_attributes": {
            "url": "https://YOUR_DOMAIN/api/webhooks/github"
        },
        "redirect_url": "https://YOUR_DOMAIN/",
        "public": false,
        "default_permissions": {
            "pull_requests": "write",
            "issues": "write",
            "contents": "write",
            "metadata": "read"
        },
        "default_events": [
            "issue_comment",
            "pull_request",
            "pull_request_review_comment"
        ]
    }))
}

pub async fn health_handler(State(state): State<AppState>) -> Json<serde_json::Value> {
    let uptime = state.metrics.start_time.elapsed().as_secs();
    Json(json!({
        "status": "ok",
        "service": "openreview-rs",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": uptime,
        "llm_provider": state.config.llm_provider,
        "model": state.config.model_name,
        "sandbox_driver": state.config.sandbox_driver
    }))
}

pub async fn metrics_handler(State(state): State<AppState>) -> Response {
    let uptime = state.metrics.start_time.elapsed().as_secs();
    let webhooks = state.metrics.webhooks_received.load(Ordering::Relaxed);
    let rev_completed = state.metrics.reviews_completed.load(Ordering::Relaxed);
    let rev_failed = state.metrics.reviews_failed.load(Ordering::Relaxed);
    let rev_rejected = state.metrics.reviews_rejected.load(Ordering::Relaxed);
    let fix_completed = state.metrics.fixes_completed.load(Ordering::Relaxed);
    let fix_failed = state.metrics.fixes_failed.load(Ordering::Relaxed);
    let persistence_failures = state
        .metrics
        .job_persistence_failures
        .load(Ordering::Relaxed);
    let active = state.metrics.active_workflows.load(Ordering::Relaxed);

    let metrics_text = format!(
        "# HELP openreview_uptime_seconds Service uptime in seconds\n\
         # TYPE openreview_uptime_seconds gauge\n\
         openreview_uptime_seconds {}\n\
         # HELP openreview_webhooks_total Total GitHub webhooks received\n\
         # TYPE openreview_webhooks_total counter\n\
         openreview_webhooks_total {}\n\
         # HELP openreview_reviews_completed_total Total successful reviews\n\
         # TYPE openreview_reviews_completed_total counter\n\
         openreview_reviews_completed_total {}\n\
         # HELP openreview_reviews_failed_total Total failed reviews\n\
         # TYPE openreview_reviews_failed_total counter\n\
         openreview_reviews_failed_total {}\n\
         # HELP openreview_reviews_rejected_total Review admission and quota rejections\n\
         # TYPE openreview_reviews_rejected_total counter\n\
         openreview_reviews_rejected_total {}\n\
         # HELP openreview_fixes_completed_total Total successful code fixes\n\
         # TYPE openreview_fixes_completed_total counter\n\
         openreview_fixes_completed_total {}\n\
         # HELP openreview_fixes_failed_total Total failed code fixes\n\
         # TYPE openreview_fixes_failed_total counter\n\
         openreview_fixes_failed_total {}\n\
         # HELP openreview_active_workflows Current active workflows\n\
         # TYPE openreview_active_workflows gauge\n\
         openreview_active_workflows {}\n\
         # HELP openreview_job_status_persistence_failures_total Terminal job status writes that could not be persisted\n\
         # TYPE openreview_job_status_persistence_failures_total counter\n\
         openreview_job_status_persistence_failures_total {}\n",
        uptime,
        webhooks,
        rev_completed,
        rev_failed,
        rev_rejected,
        fix_completed,
        fix_failed,
        active,
        persistence_failures
    );

    (
        StatusCode::OK,
        [("content-type", "text/plain; version=0.0.4")],
        metrics_text,
    )
        .into_response()
}

pub async fn root_handler(State(state): State<AppState>) -> Html<String> {
    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>OpenReview-RS Microservice</title>
    <style>
        body {{
            background: #09090b;
            color: #fafafa;
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
            display: flex;
            align-items: center;
            justify-content: center;
            min-height: 100vh;
            margin: 0;
            padding: 24px;
        }}
        .card {{
            background: #18181b;
            border: 1px solid #27272a;
            border-radius: 8px;
            max-width: 600px;
            width: 100%;
            padding: 32px;
            box-shadow: 0 4px 20px rgba(0,0,0,0.5);
        }}
        h1 {{ font-size: 1.5rem; margin-top: 0; display: flex; align-items: center; gap: 8px; }}
        .badge {{
            background: #10b98122;
            color: #10b981;
            padding: 2px 8px;
            border-radius: 4px;
            font-size: 0.8rem;
            font-weight: 600;
        }}
        p {{ color: #a1a1aa; line-height: 1.5; }}
        ul {{ list-style: none; padding: 0; }}
        li {{ padding: 8px 0; border-bottom: 1px solid #27272a; display: flex; justify-content: space-between; }}
        span.label {{ color: #a1a1aa; }}
        code {{ font-family: monospace; color: #3b82f6; }}
    </style>
</head>
<body>
    <div class="card">
        <h1>OpenReview-RS <span class="badge">Online</span></h1>
        <p>Production-ready self-hosted AI code review and fix agent in Rust.</p>
        <ul>
            <li><span class="label">LLM Provider</span> <code>{}</code></li>
            <li><span class="label">Active Model</span> <code>{}</code></li>
            <li><span class="label">Sandbox Driver</span> <code>{}</code></li>
            <li><span class="label">Webhook Path</span> <code>/api/webhooks/github</code></li>
            <li><span class="label">App Manifest</span> <a href="/api/manifest" style="color:#3b82f6">/api/manifest</a></li>
            <li><span class="label">Health Check</span> <a href="/health" style="color:#3b82f6">/health</a></li>
            <li><span class="label">Metrics</span> <a href="/metrics" style="color:#3b82f6">/metrics</a></li>
        </ul>
    </div>
</body>
</html>"#,
        state.config.llm_provider, state.config.model_name, state.config.sandbox_driver
    );

    Html(html)
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::future::pending;
    use std::time::Duration;

    #[tokio::test]
    async fn stalled_workflow_fails_and_releases_the_next_job_permit() {
        let jobs = crate::jobs::JobManager::new(1);
        let semaphore = jobs.semaphore();
        struct DropSignal(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signal = DropSignal(dropped.clone());
        let (started, queued) = tokio::sync::oneshot::channel();
        let running = tokio::spawn({
            let semaphore = semaphore.clone();
            async move {
                let _permit = semaphore.acquire_owned().await.unwrap();
                started.send(()).unwrap();
                run_workflow_catching_panics(async move {
                    super::run_with_job_deadline(Duration::from_millis(20), async move {
                        let _signal = signal;
                        pending::<Result<(), AppError>>().await
                    })
                    .await
                })
                .await
            }
        });
        queued.await.unwrap();

        let next = tokio::time::timeout(Duration::from_millis(100), semaphore.acquire())
            .await
            .expect("next queued job should acquire permit after timed-out job")
            .unwrap();
        drop(next);
        let result = running.await.unwrap();
        assert!(matches!(result, Err(AppError::Workflow(message)) if message.contains("deadline")));
        assert!(
            dropped.load(Ordering::SeqCst),
            "expired workflow must be dropped, not detached"
        );
    }
}

#[cfg(test)]
mod workflow_panic_tests {
    use super::*;

    #[tokio::test]
    async fn unexpected_workflow_panic_can_persist_a_failed_job() {
        let jobs = crate::jobs::JobManager::new(1);
        let job = jobs
            .create_job(
                "",
                "issue_comment",
                "owner/repo",
                1,
                Some(10),
                "actor",
                WorkflowMode::Review,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(persist_job_status(&jobs, &job.id, JobStatus::Running, None).await);

        let result = run_workflow_catching_panics(async {
            panic!("intentional isolated task panic");
            #[allow(unreachable_code)]
            Ok::<(), AppError>(())
        })
        .await;
        let error = result.expect_err("panicking workflow must return an error to the job handler");
        assert!(format!("{error}").contains("Workflow execution terminated unexpectedly"));

        assert!(
            persist_job_status(&jobs, &job.id, JobStatus::Failed, Some(error.to_string())).await
        );
        let final_job = jobs.get_job(&job.id).await.unwrap();
        assert_eq!(final_job.status, JobStatus::Failed);
        assert!(
            final_job
                .error_message
                .unwrap()
                .contains("terminated unexpectedly")
        );
    }

    #[tokio::test]
    async fn normal_workflow_result_is_preserved() {
        let result = run_workflow_catching_panics(async { Ok::<u8, AppError>(7) }).await;
        assert_eq!(result.unwrap(), 7);
    }
}

#[cfg(test)]
mod persistence_failure_tests {
    use super::*;
    use crate::server::state::Metrics;

    /// Break the job store by replacing its directory with a regular file.
    fn sabotage(store_dir: &std::path::Path) {
        std::fs::remove_dir_all(store_dir).unwrap();
        std::fs::write(store_dir, b"blocked").unwrap();
    }

    fn restore(store_dir: &std::path::Path) {
        std::fs::remove_file(store_dir).unwrap();
    }

    async fn running_job(
        jobs: &crate::jobs::JobManager,
        mode: WorkflowMode,
    ) -> crate::jobs::JobRecord {
        let job = jobs
            .create_job(
                "",
                "issue_comment",
                "owner/repo",
                1,
                Some(10),
                "actor",
                mode,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(persist_job_status(jobs, &job.id, JobStatus::Running, None).await);
        job
    }

    #[tokio::test]
    async fn terminal_outcome_is_not_counted_until_it_is_persisted() {
        let temp = tempfile::tempdir().unwrap();
        let store_dir = temp.path().join("store");
        let path = store_dir.join("state.json");
        let jobs = crate::jobs::JobManager::persistent(&path, 1).unwrap();
        let metrics = Metrics::new();
        let job = running_job(&jobs, WorkflowMode::Review).await;

        sabotage(&store_dir);
        assert!(
            !record_job_outcome(&jobs, &metrics, &job.id, WorkflowMode::Review, true, None).await,
            "outcome must report the persistence failure"
        );
        assert_eq!(metrics.reviews_completed.load(Ordering::Relaxed), 0);
        assert_eq!(metrics.job_persistence_failures.load(Ordering::Relaxed), 1);
        assert_eq!(
            jobs.get_job(&job.id).await.unwrap().status,
            JobStatus::Running,
            "job must stay recoverable, not falsely completed"
        );

        restore(&store_dir);
        assert!(
            record_job_outcome(&jobs, &metrics, &job.id, WorkflowMode::Review, true, None).await
        );
        assert_eq!(metrics.reviews_completed.load(Ordering::Relaxed), 1);
        drop(jobs);
        let reloaded = crate::jobs::JobManager::persistent(&path, 1).unwrap();
        assert_eq!(
            reloaded.get_job(&job.id).await.unwrap().status,
            JobStatus::Completed,
            "recovered outcome must be durable on disk"
        );
    }

    #[tokio::test]
    async fn failed_running_transition_gets_a_durable_failure_once_store_recovers() {
        let temp = tempfile::tempdir().unwrap();
        let store_dir = temp.path().join("store");
        let path = store_dir.join("state.json");
        let jobs = crate::jobs::JobManager::persistent(&path, 1).unwrap();
        let metrics = Metrics::new();
        let job = jobs
            .create_job(
                "",
                "issue_comment",
                "owner/repo",
                1,
                Some(10),
                "actor",
                WorkflowMode::Fix,
            )
            .await
            .unwrap()
            .unwrap();

        sabotage(&store_dir);
        assert!(!persist_job_status(&jobs, &job.id, JobStatus::Running, None).await);
        assert!(
            !record_job_outcome(
                &jobs,
                &metrics,
                &job.id,
                WorkflowMode::Fix,
                false,
                Some("Job status persistence failed before execution started".to_string()),
            )
            .await
        );
        assert_eq!(metrics.fixes_failed.load(Ordering::Relaxed), 0);
        assert_eq!(metrics.job_persistence_failures.load(Ordering::Relaxed), 1);
        assert_eq!(
            jobs.get_job(&job.id).await.unwrap().status,
            JobStatus::Received
        );

        restore(&store_dir);
        assert!(
            record_job_outcome(
                &jobs,
                &metrics,
                &job.id,
                WorkflowMode::Fix,
                false,
                Some("Job status persistence failed before execution started".to_string()),
            )
            .await
        );
        assert_eq!(metrics.fixes_failed.load(Ordering::Relaxed), 1);
        let failed = jobs.get_job(&job.id).await.unwrap();
        assert_eq!(failed.status, JobStatus::Failed);
        assert!(failed.error_message.unwrap().contains("persistence failed"));
    }
}
