//! HTTP server lifecycle: bind, serve, drain on SIGTERM/SIGINT.

use tokio::net::TcpListener;

use crate::{api, config::Config, error::Error};

pub async fn run(config: Config) -> Result<(), Error> {
    let address = format!("{}:{}", config.api_bind_ip, config.api_port);
    let listener = TcpListener::bind(&address)
        .await
        .map_err(|e| Error::Config(format!("cannot listen on {address}: {e}")))?;
    let local = listener
        .local_addr()
        .map_err(|e| Error::Config(format!("cannot read the bound address: {e}")))?;
    let root = config.api_root_path.clone();
    let shutdown_timeout = config.api_shutdown_timeout;

    tracing::info!(address = %local, root_path = %root, "serving the Gotenberg 9 API");

    // In-flight requests keep running until done; past the budget the process leaves and
    // their connections die with it, which is the documented contract. A second signal
    // skips the drain and exits at once.
    let (signal_tx, signal_rx) = tokio::sync::watch::channel(0u8);
    tokio::spawn(async move {
        let first = shutdown_signal().await;
        tracing::info!("{first} received, draining");
        let _ = signal_tx.send(1);
        let second = shutdown_signal().await;
        tracing::warn!("{second} received while draining, leaving immediately");
        let _ = signal_tx.send(2);
    });
    let mut drained_rx = signal_rx.clone();
    let drained = async move {
        if drained_rx.wait_for(|level| *level >= 1).await.is_err() {
            return;
        }
        tokio::time::sleep(shutdown_timeout).await;
        tracing::warn!(
            "in-flight requests still running after {}, leaving anyway",
            humantime::format_duration(shutdown_timeout)
        );
    };
    let mut graceful_rx = signal_rx.clone();
    let graceful = async move {
        let _ = graceful_rx.wait_for(|level| *level >= 1).await;
    };
    let mut second_rx = signal_rx;
    let second_signal = async move {
        let _ = second_rx.wait_for(|level| *level >= 2).await;
    };

    tokio::select! {
        served = axum::serve(listener, api::router(config))
            .with_graceful_shutdown(graceful) => {
            served.map_err(|e| Error::Internal(format!("server failed: {e}")))
        }
        () = drained => Ok(()),
        () = second_signal => Ok(()),
    }
}

/// Resolves on the next SIGTERM or SIGINT and names the signal.
pub async fn shutdown_signal() -> &'static str {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(e) => tracing::warn!("cannot listen for SIGTERM: {e}"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => "SIGINT",
        () = terminate => "SIGTERM",
    }
}
