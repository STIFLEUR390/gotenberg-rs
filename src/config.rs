//! Command line and environment configuration.
//!
//! Flag names follow Gotenberg (`--api-port`, `--api-timeout`, ...) and every flag
//! has an environment twin (`API_PORT`, `API_TIMEOUT`, ...). As in Gotenberg, the
//! environment wins over the flag: `ApplyEnvOverrides` happens after the flags are
//! parsed, so a container that sets `API_PORT` is reproducible whatever the command
//! line says.

use std::{net::IpAddr, time::Duration};

use clap::Parser;

use crate::error::Error;

/// Version plus build metadata, shown by `--version`. `/version` keeps the package version
/// alone, as the OpenAPI describes.
pub const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("GOTENBERG_RS_COMMIT"),
    ", built ",
    env!("GOTENBERG_RS_BUILD_DATE"),
    ")"
);

/// Parse `30s`, `5m`, `1h`.
fn parse_duration(value: &str) -> Result<Duration, String> {
    humantime::parse_duration(value).map_err(|e| format!("invalid duration '{value}': {e}"))
}

/// Parse `50MB`, `25 MiB`, `1024`.
fn parse_bytes(value: &str) -> Result<u64, String> {
    byte_unit::Byte::parse_str(value.trim(), true)
        .map(|b| b.as_u64())
        .map_err(|e| format!("invalid size '{value}': {e}"))
}

#[derive(Debug, Clone, Parser)]
#[command(
    name = "gotenberg-rs",
    version = crate::config::LONG_VERSION,
    long_version = crate::config::LONG_VERSION,
    about = "Gotenberg 9 compatible document-to-PDF engine",
    long_about = "Serves the Gotenberg 9 HTTP API. Unsupported routes and documented options answer a \
                  typed 501 (an absent renderer answers 404); nothing degrades silently."
)]
pub struct Config {
    /// Port the HTTP server listens on.
    #[arg(long = "api-port", default_value_t = 3000)]
    pub api_port: u16,

    /// Address the HTTP server binds.
    #[arg(long = "api-bind-ip", default_value = "0.0.0.0")]
    pub api_bind_ip: IpAddr,

    /// Prefix every route, as behind a reverse proxy.
    #[arg(long = "api-root-path", default_value = "/")]
    pub api_root_path: String,

    /// Budget for one request, queue excluded.
    #[arg(long = "api-timeout", default_value = "30s", value_parser = parse_duration)]
    pub api_timeout: Duration,

    /// Largest request body accepted.
    #[arg(long = "api-body-limit", default_value = "50MB", value_parser = parse_bytes)]
    pub api_body_limit: u64,

    /// Largest single uploaded file accepted.
    #[arg(long = "api-max-file-size", default_value = "25MB", value_parser = parse_bytes)]
    pub api_max_file_size: u64,

    /// Header carrying the correlation id.
    #[arg(long = "api-correlation-id-header", default_value = "Gotenberg-Trace")]
    pub api_correlation_id_header: String,

    /// Time granted to in-flight requests after SIGTERM before the process leaves.
    #[arg(long = "api-shutdown-timeout", default_value = "10s", value_parser = parse_duration)]
    pub api_shutdown_timeout: Duration,

    /// Serve `GET /debug`.
    #[arg(long = "api-enable-debug-route", value_parser = clap::builder::BoolishValueParser::new(),
          num_args = 0..=1, default_missing_value = "true", default_value_t = false)]
    pub api_enable_debug_route: bool,

    /// Require HTTP Basic credentials.
    #[arg(long = "api-enable-basic-auth", value_parser = clap::builder::BoolishValueParser::new(),
          num_args = 0..=1, default_missing_value = "true", default_value_t = false)]
    pub api_enable_basic_auth: bool,

    /// Basic auth username.
    #[arg(long = "api-basic-auth-username")]
    pub api_basic_auth_username: Option<String>,

    /// Basic auth password.
    #[arg(long = "api-basic-auth-password")]
    pub api_basic_auth_password: Option<String>,

    /// Require `Authorization: Bearer <token>`.
    #[arg(long = "api-bearer-token")]
    pub api_bearer_token: Option<String>,

    /// Hosts `downloadFrom` may reach, comma-separated: `example.com`, `*.example.com`.
    /// Unset means any public host.
    #[arg(long = "allow-list", value_delimiter = ',')]
    pub allow_list: Vec<String>,

    /// Hosts `downloadFrom` may never reach, same syntax as `--allow-list`.
    #[arg(long = "deny-list", value_delimiter = ',')]
    pub deny_list: Vec<String>,

    /// Refuse `downloadFrom` URLs that resolve to a private, loopback or link-local address.
    #[arg(long = "deny-private-ips", value_parser = clap::builder::BoolishValueParser::new(),
          num_args = 0..=1, default_missing_value = "true", default_value_t = true)]
    pub deny_private_ips: bool,

    /// Redirects followed while downloading; `0` follows none.
    #[arg(long = "download-from-max-redirects", default_value_t = 0)]
    pub download_from_max_redirects: usize,

    /// LibreOffice binary (`soffice`); absent from PATH ⇒ `/forms/libreoffice/*` answers 404.
    #[arg(long = "libreoffice-bin")]
    pub libreoffice_bin: Option<std::path::PathBuf>,

    /// Concurrent LibreOffice conversions allowed; `0` is unbounded (Gotenberg's default).
    /// Past this, a request answers 429 immediately instead of waiting.
    #[arg(long = "libreoffice-max-queue-size", default_value_t = 0)]
    pub libreoffice_max_queue_size: usize,

    /// HTTP renderer serving `/forms/chromium/*`: `obscura` (the only engine) or `none`.
    /// `none` makes the render routes answer 404, as a Gotenberg variant without Chromium.
    #[arg(long = "renderer", default_value = "obscura")]
    pub renderer: String,

    /// Obscura binary; absent from PATH or `--renderer none` ⇒ `/forms/chromium/*` answers 404.
    #[arg(long = "renderer-bin")]
    pub renderer_bin: Option<std::path::PathBuf>,

    /// Concurrent renderer conversions allowed; `0` is unbounded. Past this, a request
    /// answers 429 immediately instead of waiting.
    #[arg(long = "renderer-max-queue-size", default_value_t = 0)]
    pub renderer_max_queue_size: usize,

    /// Sentry DSN. Without it, no telemetry leaves the process.
    #[arg(long = "sentry-dsn")]
    pub sentry_dsn: Option<String>,

    /// Environment tag attached to every Sentry event.
    #[arg(long = "sentry-environment", default_value = "production")]
    pub sentry_environment: String,

    /// Release tag attached to every Sentry event; defaults to `gotenberg-rs@<version>`.
    #[arg(long = "sentry-release")]
    pub sentry_release: Option<String>,
}

impl Config {
    /// Parse the command line, then let the environment override it.
    ///
    /// Both `gotenberg-rs --api-port 3000` and `gotenberg-rs serve --api-port 3000` are
    /// accepted; `serve` is a compatibility alias with no effect on the flags.
    pub fn load() -> Result<Self, Error> {
        let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if args.get(1).and_then(|arg| arg.to_str()) == Some("serve") {
            args.remove(1);
        }
        let mut config = Self::parse_from(args);
        config.apply_env()?;
        config.validate()?;
        Ok(config)
    }

    fn apply_env(&mut self) -> Result<(), Error> {
        if let Some(v) = env("API_PORT")? {
            self.api_port = v
                .parse()
                .map_err(|_| Error::Config(format!("API_PORT='{v}' is not a port")))?;
        }
        if let Some(v) = env("API_BIND_IP")? {
            self.api_bind_ip = v
                .parse()
                .map_err(|_| Error::Config(format!("API_BIND_IP='{v}' is not an IP address")))?;
        }
        if let Some(v) = env("API_ROOT_PATH")? {
            self.api_root_path = v;
        }
        if let Some(v) = env("API_TIMEOUT")? {
            self.api_timeout = parse_duration(&v).map_err(Error::Config)?;
        }
        if let Some(v) = env("API_BODY_LIMIT")? {
            self.api_body_limit = parse_bytes(&v).map_err(Error::Config)?;
        }
        if let Some(v) = env("API_MAX_FILE_SIZE")? {
            self.api_max_file_size = parse_bytes(&v).map_err(Error::Config)?;
        }
        if let Some(v) = env("API_CORRELATION_ID_HEADER")? {
            self.api_correlation_id_header = v;
        }
        if let Some(v) = env("API_SHUTDOWN_TIMEOUT")? {
            self.api_shutdown_timeout = parse_duration(&v).map_err(Error::Config)?;
        }
        if let Some(v) = env("API_ENABLE_DEBUG_ROUTE")? {
            self.api_enable_debug_route = parse_bool(&v, "API_ENABLE_DEBUG_ROUTE")?;
        }
        if let Some(v) = env("API_ENABLE_BASIC_AUTH")? {
            self.api_enable_basic_auth = parse_bool(&v, "API_ENABLE_BASIC_AUTH")?;
        }
        if let Some(v) = env("API_BASIC_AUTH_USERNAME")? {
            self.api_basic_auth_username = Some(v);
        }
        if let Some(v) = env("API_BASIC_AUTH_PASSWORD")? {
            self.api_basic_auth_password = Some(v);
        }
        if let Some(v) = env("API_BEARER_TOKEN")? {
            self.api_bearer_token = Some(v);
        }
        if let Some(v) = env("ALLOW_LIST")? {
            self.allow_list = split_list(&v);
        }
        if let Some(v) = env("DENY_LIST")? {
            self.deny_list = split_list(&v);
        }
        if let Some(v) = env("DENY_PRIVATE_IPS")? {
            self.deny_private_ips = parse_bool(&v, "DENY_PRIVATE_IPS")?;
        }
        if let Some(v) = env("LIBREOFFICE_BIN")? {
            self.libreoffice_bin = Some(v.into());
        }
        if let Some(v) = env("LIBREOFFICE_MAX_QUEUE_SIZE")? {
            self.libreoffice_max_queue_size = v.parse().map_err(|_| {
                Error::Config(format!("LIBREOFFICE_MAX_QUEUE_SIZE='{v}' is not a number"))
            })?;
        }
        if let Some(v) = env("RENDERER")? {
            self.renderer = v;
        }
        if let Some(v) = env("RENDERER_BIN")? {
            self.renderer_bin = Some(v.into());
        }
        if let Some(v) = env("RENDERER_MAX_QUEUE_SIZE")? {
            self.renderer_max_queue_size = v.parse().map_err(|_| {
                Error::Config(format!("RENDERER_MAX_QUEUE_SIZE='{v}' is not a number"))
            })?;
        }
        if let Some(v) = env("SENTRY_DSN")? {
            self.sentry_dsn = Some(v);
        }
        if let Some(v) = env("SENTRY_ENVIRONMENT")? {
            self.sentry_environment = v;
        }
        if let Some(v) = env("SENTRY_RELEASE")? {
            self.sentry_release = Some(v);
        }
        if let Some(v) = env("DOWNLOAD_FROM_MAX_REDIRECTS")? {
            self.download_from_max_redirects = v.parse().map_err(|_| {
                Error::Config(format!("DOWNLOAD_FROM_MAX_REDIRECTS='{v}' is not a number"))
            })?;
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), Error> {
        if !self.api_root_path.starts_with('/') {
            return Err(Error::Config(format!(
                "--api-root-path must start with '/', got '{}'",
                self.api_root_path
            )));
        }
        let trimmed = self.api_root_path.trim_matches('/');
        if !trimmed.is_empty() && trimmed.split('/').any(str::is_empty) {
            return Err(Error::Config(format!(
                "--api-root-path must not contain empty segments, got '{}'",
                self.api_root_path
            )));
        }
        if self.api_body_limit == 0 {
            return Err(Error::Config(
                "--api-body-limit must be greater than 0".into(),
            ));
        }
        if self.api_max_file_size > self.api_body_limit {
            return Err(Error::Config(
                "--api-max-file-size must not exceed --api-body-limit".into(),
            ));
        }
        for (flag, patterns) in [
            ("--allow-list", &self.allow_list),
            ("--deny-list", &self.deny_list),
        ] {
            for pattern in patterns {
                if pattern.trim().is_empty() || pattern.contains(' ') {
                    return Err(Error::Config(format!(
                        "{flag} holds an invalid host pattern"
                    )));
                }
                // A bare `*` allows or denies everything: that is the absence of a list.
                if pattern.trim() == "*" {
                    return Err(Error::Config(format!(
                        "{flag} does not accept '*': leave the list empty to allow every public host"
                    )));
                }
            }
        }
        if self.api_enable_basic_auth
            && (self.api_basic_auth_username.is_none() || self.api_basic_auth_password.is_none())
        {
            return Err(Error::Config(
                "--api-enable-basic-auth needs --api-basic-auth-username and --api-basic-auth-password".into(),
            ));
        }
        if !matches!(self.renderer.as_str(), "obscura" | "none") {
            return Err(Error::Config(format!(
                "--renderer must be 'obscura' or 'none', got '{}'",
                self.renderer
            )));
        }
        Ok(())
    }

    pub fn version() -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    /// Release reported to Sentry: the configured one, or `gotenberg-rs@<version>`.
    pub fn sentry_release(&self) -> String {
        self.sentry_release
            .clone()
            .unwrap_or_else(|| format!("gotenberg-rs@{}", Self::version()))
    }

    /// True when any authentication is configured.
    pub fn auth_enabled(&self) -> bool {
        self.api_enable_basic_auth || self.api_bearer_token.is_some()
    }

    /// Routes that stay reachable without credentials, as in Gotenberg.
    pub fn is_public_path(&self, path: &str) -> bool {
        let path = path
            .strip_prefix(self.api_root_path.trim_end_matches('/'))
            .unwrap_or(path);
        matches!(path, "" | "/" | "/health" | "/version")
    }
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// True when `host` matches `pattern`: exact, or `*.suffix` for subdomains only.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let pattern = pattern.trim().to_ascii_lowercase();
    match pattern.strip_prefix("*.") {
        Some(suffix) => host.ends_with(&format!(".{suffix}")) && host.len() > suffix.len() + 1,
        None => host == pattern,
    }
}

fn env(name: &str) -> Result<Option<String>, Error> {
    match std::env::var(name) {
        Ok(v) if v.is_empty() => Ok(None),
        Ok(v) => Ok(Some(v)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(Error::Config(format!("{name} is not valid UTF-8")))
        }
    }
}

fn parse_bool(value: &str, name: &str) -> Result<bool, Error> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(Error::Config(format!("{name}='{value}' is not a boolean"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_sizes_parse() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_bytes("50MB").unwrap(), 50 * 1000 * 1000);
        assert_eq!(parse_bytes("1MiB").unwrap(), 1024 * 1024);
    }

    #[test]
    fn root_path_must_be_clean() {
        let mut config = Config::parse_from(["gotenberg-rs", "--api-root-path", "api/"]);
        assert!(config.validate().is_err());
        config.api_root_path = "/api".into();
        assert!(config.validate().is_ok());
        config.api_root_path = "/".into();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn basic_auth_needs_both_credentials() {
        let mut config = Config::parse_from(["gotenberg-rs", "--api-enable-basic-auth"]);
        assert!(config.validate().is_err());
        config.api_basic_auth_username = Some("u".into());
        config.api_basic_auth_password = Some("p".into());
        assert!(config.validate().is_ok());
    }

    #[test]
    fn host_patterns_match_exact_names_and_subdomains_only() {
        assert!(host_matches("example.com", "EXAMPLE.com"));
        assert!(!host_matches("example.com", "api.example.com"));
        assert!(host_matches("*.example.com", "api.example.com"));
        assert!(!host_matches("*.example.com", "example.com"));
        assert!(!host_matches("*.example.com", "evil-example.com"));
        assert!(host_matches("127.0.0.1", "127.0.0.1"));
    }

    #[test]
    fn a_bare_star_is_refused_because_it_means_no_list() {
        let mut config = Config::parse_from(["gotenberg-rs", "--allow-list", "*"]);
        assert!(config.validate().is_err());
        config.allow_list = vec!["example.com".into()];
        assert!(config.validate().is_ok());
    }

    #[test]
    fn sentry_is_opt_in_and_has_a_default_release() {
        let mut config = Config::parse_from(["gotenberg-rs"]);
        assert!(config.sentry_dsn.is_none());
        assert_eq!(config.sentry_environment, "production");
        assert_eq!(
            config.sentry_release(),
            format!("gotenberg-rs@{}", Config::version())
        );
        config.sentry_dsn = Some("https://key@sentry.example.com/1".into());
        config.sentry_release = Some("api@42".into());
        assert_eq!(config.sentry_release(), "api@42");
    }

    #[test]
    fn public_paths_ignore_the_root_path() {
        let config = Config::parse_from(["gotenberg-rs", "--api-root-path", "/api"]);
        assert!(config.is_public_path("/api/health"));
        assert!(config.is_public_path("/api"));
        assert!(!config.is_public_path("/api/forms/pdf/merge"));
    }

    #[test]
    fn the_long_version_names_the_commit_and_build_date() {
        assert!(LONG_VERSION.starts_with(env!("CARGO_PKG_VERSION")));
        assert!(LONG_VERSION.contains("commit "), "{LONG_VERSION}");
        assert!(LONG_VERSION.contains("built "), "{LONG_VERSION}");
    }

    #[test]
    fn the_renderer_is_obscura_or_none_only() {
        let mut config = Config::parse_from(["gotenberg-rs"]);
        assert_eq!(config.renderer, "obscura");
        assert!(config.validate().is_ok());
        config.renderer = "none".into();
        assert!(config.validate().is_ok());
        config.renderer = "chrome".into();
        assert!(config.validate().is_err());
    }
}
