use gotenberg_rs::{config::Config, server};
use tracing_subscriber::{
    EnvFilter, Layer, filter::LevelFilter, layer::SubscriberExt, util::SubscriberInitExt,
};

/// Sentry is opt-in: without a DSN the client is never initialised and nothing leaves the
/// process. With one, every WARN/ERROR `tracing` event and every panic is captured; `INFO`
/// lines stay on the console so a request log never becomes an event.
fn init_telemetry(config: &Config) -> Option<sentry::ClientInitGuard> {
    let guard = config.sentry_dsn.as_ref().map(|dsn| {
        let mut options = sentry::ClientOptions::new();
        options.release = Some(config.sentry_release().into());
        options.environment = Some(config.sentry_environment.clone().into());
        // Never send cookies, authorization headers or request bodies: the DSN may be a
        // self-hosted instance, the inputs are still the client's documents.
        options.send_default_pii = false;
        options.attach_stacktrace = true;
        options.auto_session_tracking = false;
        sentry::init((dsn.clone(), options))
    });

    // Console gets everything `RUST_LOG` allows; Sentry gets WARN and ERROR only, as
    // decisions, not as a side effect of the log filter.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("gotenberg_rs=info,tower_http=warn"));
    let console = tracing_subscriber::fmt::layer().with_target(true);
    let sentry_events = sentry_tracing::ErrorLayer::new().with_filter(LevelFilter::WARN);
    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(sentry_events)
        .init();

    guard
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let config = match Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("gotenberg-rs: {error}");
            return std::process::ExitCode::FAILURE;
        }
    };

    // Bound to a name so the guard lives until the process exits: dropping it disables the
    // client and the queued events of the last requests are lost.
    let _sentry = init_telemetry(&config);

    match server::run(config).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
