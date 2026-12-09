use crate::error::{AppError, Result};
use crate::server::routes::create_router;
use crate::server::state::AppState;
use std::future::Future;
use std::time::Duration;
use tracing::{info, warn};

/// Resolve when the process is asked to terminate: SIGTERM (the Compose
/// stop signal) or Ctrl-C.
pub async fn wait_for_termination_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

/// Serve until `shutdown` resolves, then stop accepting connections and new
/// jobs and give tracked job tasks up to `drain_timeout` to persist a
/// durable outcome. Returns how many unfinished jobs the drain had to
/// interrupt (each persisted as failed for a fresh authorized request).
pub async fn serve_until_shutdown<F>(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: F,
    drain_timeout: Duration,
) -> Result<usize>
where
    F: Future<Output = ()> + Send + 'static,
{
    let jobs = state.jobs.clone();
    let drain_jobs = jobs.clone();
    axum::serve(listener, create_router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            info!("Shutdown requested; no new jobs will be accepted");
            jobs.begin_shutdown();
        })
        .await
        .map_err(|e| AppError::Internal(format!("Server error: {e}")))?;
    let interrupted = drain_jobs.drain(drain_timeout).await;
    if interrupted > 0 {
        warn!(
            "Shutdown drain interrupted {interrupted} unfinished job(s); \
             each was persisted as failed for a fresh authorized request"
        );
    }
    Ok(interrupted)
}
