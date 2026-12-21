//! Captures the commit and build date reported by `--version`.
//!
//! Neither value is part of the protocol (`/version` stays the package version, as the
//! OpenAPI describes); they help an operator identify exactly which binary is running.

use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::path::Path::new(".git/HEAD").exists() {
        println!("cargo:rerun-if-changed=.git/HEAD");
    }

    let commit = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let date = env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|epoch| {
            Command::new("date")
                .args(["-u", "-d", &format!("@{epoch}"), "+%Y-%m-%d"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
        })
        .or_else(|| {
            Command::new("date")
                .args(["-u", "+%Y-%m-%d"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
        })
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=GOTENBERG_RS_COMMIT={commit}");
    println!("cargo:rustc-env=GOTENBERG_RS_BUILD_DATE={date}");
}
