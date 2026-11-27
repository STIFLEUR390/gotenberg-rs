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
    // their connections die with it, which is the documented contract.
    let (signal_tx, signal_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = signal_tx.send(true);
    });
    let drained = {
        let mut signal_rx = signal_rx.clone();
        async move {
            let _ = signal_rx.wait_for(|signalled| *signalled).await;
            tokio::time::sleep(shutdown_timeout).await;
            tracing::warn!(
                "in-flight requests still running after {}, leaving anyway",
                humantime::format_duration(shutdown_timeout)
            );
        }
    };
    let graceful = {
        let mut signal_rx = signal_rx;
        async move {
            let _ = signal_rx.wait_for(|signalled| *signalled).await;
        }
    };

    tokio::select! {
        served = axum::serve(listener, api::router(config))
            .with_graceful_shutdown(graceful) => {
            served.map_err(|e| Error::Internal(format!("server failed: {e}")))
        }
        () = drained => Ok(()),
    }
}

/// Resolves on the first SIGTERM or SIGINT.
pub async fn shutdown_signal() {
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
        () = ctrl_c => tracing::info!("SIGINT received, draining"),
        () = terminate => tracing::info!("SIGTERM received, draining"),
    }
}
