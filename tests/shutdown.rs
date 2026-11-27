//! Process-level checks: the binary binds, honours the environment over the flags, and
//! drains on SIGTERM.

use std::{net::TcpListener, process::Stdio, time::Duration};

use tokio::process::Command;

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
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
