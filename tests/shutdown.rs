//! Process-level checks: the binary binds, honours the environment over the flags, and
//! drains on SIGTERM.

use std::{net::TcpListener, process::Stdio, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

static SPAWN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

async fn http_get(port: u16, path: &str) -> String {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to the server");
    let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or(response)
}

async fn wait_until_up(port: u16) -> bool {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[tokio::test]
async fn the_environment_overrides_the_flag_and_sigterm_exits_cleanly() {
    let _guard = SPAWN_LOCK.lock().await;
    let env_port = free_port();
    let flag_port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gotenberg-rs"))
        .args([
            "--api-bind-ip",
            "127.0.0.1",
            "--api-port",
            &flag_port.to_string(),
        ])
        .env("API_PORT", env_port.to_string())
        // Keep the drain budget short so the test cannot hang.
        .env("API_SHUTDOWN_TIMEOUT", "2s")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the binary starts");

    assert!(
        wait_until_up(env_port).await,
        "API_PORT must win over --api-port"
    );
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", flag_port))
            .await
            .is_err(),
        "the flag port must stay closed"
    );

    let pid = child.id().expect("the child has a pid");
    let killed = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .await
        .expect("kill is available");
    assert!(killed.success());

    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the process leaves on SIGTERM")
        .expect("the child is waitable");
    assert!(status.success(), "SIGTERM must exit 0, got {status}");
}

#[tokio::test]
async fn renderer_flags_environment_overrides_the_flags() {
    let _guard = SPAWN_LOCK.lock().await;
    let temp = tempfile::TempDir::new().unwrap();
    let fake = temp.path().join("obscura");
    std::fs::write(&fake, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gotenberg-rs"))
        .args([
            "--api-bind-ip",
            "127.0.0.1",
            "--api-port",
            &port.to_string(),
            "--renderer",
            "obscura",
            "--renderer-bin",
            "/nonexistent",
            "--renderer-max-queue-size",
            "1",
        ])
        .env("RENDERER", "none")
        .env("RENDERER_BIN", &fake)
        .env("RENDERER_MAX_QUEUE_SIZE", "7")
        .env("API_ENABLE_DEBUG_ROUTE", "true")
        .env("API_SHUTDOWN_TIMEOUT", "2s")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the binary starts");
    assert!(wait_until_up(port).await, "the server must listen");
    let health: serde_json::Value = serde_json::from_str(&http_get(port, "/health").await).unwrap();
    assert_eq!(health["details"]["engines"]["obscura"], "not-implemented");
    let debug: serde_json::Value = serde_json::from_str(&http_get(port, "/debug").await).unwrap();
    assert_eq!(debug["flags"]["renderer"], "none");
    assert_eq!(
        debug["flags"]["rendererBin"],
        fake.to_string_lossy().as_ref()
    );
    assert_eq!(debug["flags"]["rendererMaxQueueSize"], 7);

    let pid = child.id().expect("the child has a pid");
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the process leaves on SIGTERM")
        .unwrap();
    assert!(status.success());
}
