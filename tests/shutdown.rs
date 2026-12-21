//! Process-level checks: the binary binds, honours the environment over the flags, and
//! drains on SIGTERM.

use std::{
    net::TcpListener,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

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

async fn http_post_docx(port: u16) -> std::io::Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let boundary = "----gotenberg-rs-shutdown";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"a.docx\"\r\n\
         Content-Type: application/octet-stream\r\n\r\nx\r\n--{boundary}--\r\n"
    );
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let head = format!(
        "POST /forms/libreoffice/convert HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Content-Type: multipart/form-data; boundary={boundary}\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    Ok(response)
}

async fn wait_for_path(path: &Path) -> bool {
    for _ in 0..100 {
        if path.exists() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

async fn send_term(pid: u32) {
    let killed = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .await
        .expect("kill is available");
    assert!(killed.success());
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
            "serve",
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

#[tokio::test]
async fn sigterm_drains_an_in_flight_conversion() {
    let _guard = SPAWN_LOCK.lock().await;
    let temp = tempfile::TempDir::new().unwrap();
    let marker = temp.path().join("started");
    let script = temp.path().join("soffice");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
outdir=''
input=''
while [ $# -gt 0 ]; do
  case "$1" in
    --outdir) outdir="$2"; shift 2 ;;
    --convert-to) shift 2 ;;
    -env:*) shift ;;
    --*) shift ;;
    *) input="$1"; shift ;;
  esac
done
: > '{}'
sleep 0.4
base=$(basename "$input")
printf '%%PDF-1.7 fake' > "$outdir/$base.pdf"
"#,
            marker.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gotenberg-rs"))
        .args([
            "--api-bind-ip",
            "127.0.0.1",
            "--api-port",
            &port.to_string(),
            "--libreoffice-bin",
            script.to_str().unwrap(),
            "--api-shutdown-timeout",
            "3s",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the binary starts");
    assert!(wait_until_up(port).await, "the server must listen");
    let post = tokio::spawn(http_post_docx(port));
    assert!(wait_for_path(&marker).await, "the conversion must start");
    let pid = child.id().unwrap();
    send_term(pid).await;
    let response = post.await.unwrap().expect("the in-flight request answers");
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "drain must let the in-flight request finish: {response}"
    );
    assert!(response.contains("%PDF-1.7 fake"), "{response}");
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the process leaves after draining")
        .unwrap();
    assert!(status.success(), "SIGTERM must exit 0, got {status}");
}

#[tokio::test]
async fn a_second_signal_leaves_immediately() {
    let _guard = SPAWN_LOCK.lock().await;
    let temp = tempfile::TempDir::new().unwrap();
    let marker = temp.path().join("started");
    let script = temp.path().join("soffice");
    std::fs::write(
        &script,
        format!("#!/bin/sh\n: > '{}'\nexec sleep 5\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let port = free_port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gotenberg-rs"))
        .args([
            "--api-bind-ip",
            "127.0.0.1",
            "--api-port",
            &port.to_string(),
            "--libreoffice-bin",
            script.to_str().unwrap(),
            "--api-shutdown-timeout",
            "10s",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the binary starts");
    assert!(wait_until_up(port).await, "the server must listen");
    let post = tokio::spawn(http_post_docx(port));
    assert!(wait_for_path(&marker).await, "the conversion must start");
    let pid = child.id().unwrap();
    send_term(pid).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = Instant::now();
    send_term(pid).await;
    let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .expect("the second SIGTERM exits without waiting for the drain budget")
        .unwrap();
    assert!(status.success(), "second SIGTERM must exit 0, got {status}");
    assert!(started.elapsed() < Duration::from_secs(2));
    post.abort();
}
