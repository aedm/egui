//! Runs the egui_kittest browser tests in a VISIBLE Chrome window, automatically.
//!
//! `wasm-bindgen-test-runner` only offers headless+automatic or headful+manual. This tool wires up
//! the missing combination without patching wasm-bindgen. It does the whole orchestration itself:
//!   1. start chromedriver (on a free port)
//!   2. start the interactive (`NO_HEADLESS`) `wasm-bindgen-test` server (builds + serves the suite
//!      on an OS-picked free port)
//!   3. drive a real (visible) Chrome window via WebDriver: navigate to the page, wait for the
//!      harness result, print the summary, exit 0 (passed) / 1 (failed or timeout)
//!
//! All child processes are killed on exit (including the early-error and Ctrl-C paths).
//!
//! Requires: `chromedriver` on `PATH` (or `$CHROMEDRIVER`), the `wasm32-unknown-unknown` target.
//!
//! Usage: `cargo run --manifest-path tools/headful_wasm_driver/Cargo.toml`
//! Env overrides: `CHROMEDRIVER`, `REPO_ROOT`, `KITTEST_PACKAGE` (default `egui_kittest`),
//! `KITTEST_TEST` (default `wasm`).

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fantoccini::{ClientBuilder, Locator};
use serde_json::json;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("❌ headful wasm test driver failed: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let chromedriver_bin = std::env::var("CHROMEDRIVER").ok().unwrap_or_else(|| {
        which("chromedriver").unwrap_or_else(|| "chromedriver".to_owned())
    });
    if which(&chromedriver_bin).is_none() && !PathBuf::from(&chromedriver_bin).exists() {
        return Err(
            "chromedriver not found. Install it (brew install chromedriver) or set $CHROMEDRIVER."
                .into(),
        );
    }

    let repo_root = std::env::var("REPO_ROOT").map(PathBuf::from).unwrap_or_else(|_| {
        // tools/headful_wasm_driver -> repo root
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
    });
    let package = std::env::var("KITTEST_PACKAGE").unwrap_or_else(|_| "egui_kittest".to_owned());
    let test = std::env::var("KITTEST_TEST").unwrap_or_else(|_| "wasm".to_owned());

    // 1. chromedriver on a free port.
    let driver_port = free_port()?;
    eprintln!("→ starting chromedriver on :{driver_port}");
    let chromedriver = ChildGuard::spawn(
        Command::new(&chromedriver_bin)
            .arg(format!("--port={driver_port}"))
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )?;
    wait_for_port(driver_port, Duration::from_secs(10))?;
    let webdriver_url = format!("http://localhost:{driver_port}");

    // 2. interactive wasm test server. Address :0 -> OS picks a free port; we read the real URL
    //    from its output (pinning a port breaks on rerun: the old socket lingers in TIME_WAIT and
    //    the server binds without SO_REUSEADDR -> "Address already in use").
    eprintln!("→ starting interactive wasm test server (building…)");
    let mut server = ChildGuard::spawn(
        Command::new("cargo")
            .current_dir(&repo_root)
            .args([
                "test",
                "-p",
                &package,
                "--target",
                "wasm32-unknown-unknown",
                "--test",
                &test,
            ])
            .env("NO_HEADLESS", "1")
            .env("WASM_BINDGEN_TEST_ADDRESS", "127.0.0.1:0")
            .env(
                "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER",
                "wasm-bindgen-test-runner",
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;

    eprintln!("→ waiting for server to come up…");
    let page_url = wait_for_server_url(&mut server, Duration::from_secs(300))?;

    // 3. drive a visible Chrome at the page.
    eprintln!("→ driving visible Chrome at {page_url}");
    drive(&page_url, &webdriver_url).await?;

    // Explicit cleanup (also happens on drop / early return).
    drop(server);
    drop(chromedriver);
    Ok(())
}

async fn drive(page_url: &str, webdriver_url: &str) -> Result<(), Box<dyn std::error::Error>> {
    // Headed Chrome capabilities: crucially *no* `headless` arg, so a real window opens.
    let mut caps = serde_json::Map::new();
    caps.insert(
        "goog:chromeOptions".to_owned(),
        json!({ "args": ["--window-size=900,1000"] }),
    );

    let client = ClientBuilder::native()
        .capabilities(caps)
        .connect(webdriver_url)
        .await?;

    // The page runs the whole test suite on load.
    client.goto(page_url).await?;

    // Poll the page until the harness has printed its result line.
    let mut waited = Duration::ZERO;
    let poll = Duration::from_millis(300);
    let timeout = Duration::from_secs(90);
    let body_text = loop {
        let text = client.find(Locator::Css("body")).await?.text().await?;
        if text.contains("test result:") {
            break text;
        }
        if waited >= timeout {
            client.close().await.ok();
            return Err(format!("timed out after {timeout:?} waiting for test results").into());
        }
        tokio::time::sleep(poll).await;
        waited += poll;
    };

    // Let the human glance at the rendered egui canvases before the window closes.
    tokio::time::sleep(Duration::from_secs(2)).await;
    client.close().await.ok();

    // Echo the harness summary lines.
    for line in body_text.lines().filter(|l| {
        l.contains("running ") || l.starts_with("test ") || l.contains("test result:")
    }) {
        println!("{line}");
    }

    let passed = body_text.contains("test result: ok");
    if passed {
        println!("✅ headful wasm tests passed");
        Ok(())
    } else {
        Err("test run reported failures".into())
    }
}

/// Message from a stream-reader thread.
enum Msg {
    /// The page URL, found mid-stream.
    Url(String),
    /// The stream hit EOF; carries whatever text it saw (for error reporting).
    Eof(String),
}

/// Read the server's merged stdout+stderr until it prints its page URL (e.g.
/// "Interactive browsers tests are now available at http://127.0.0.1:54321"), the process exits, or
/// the timeout elapses.
///
/// The runner prints that line with a leading `\r` and NO trailing `\n` (it then blocks serving), so
/// we scan a running byte buffer rather than splitting on lines. We also keep draining both streams
/// after the URL is found — the OS pipe buffer is small and a blocked write would wedge the server.
fn wait_for_server_url(
    server: &mut ChildGuard,
    timeout: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let (tx, rx) = mpsc::channel::<Msg>();
    let stdout = server.0.stdout.take().expect("piped stdout");
    let stderr = server.0.stderr.take().expect("piped stderr");
    for stream in [
        Box::new(stdout) as Box<dyn Read + Send>,
        Box::new(stderr) as Box<dyn Read + Send>,
    ] {
        let tx = tx.clone();
        std::thread::spawn(move || drain(stream, &tx));
    }
    drop(tx);

    let deadline = Instant::now() + timeout;
    let mut eofs = 0;
    let mut log = String::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("timed out after {timeout:?} waiting for server URL\n{log}").into());
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(500))) {
            Ok(Msg::Url(url)) => return Ok(url),
            Ok(Msg::Eof(text)) => {
                log.push_str(&text);
                eofs += 1;
                if eofs == 2 {
                    let status = server.0.try_wait()?;
                    return Err(format!(
                        "server output closed before printing a URL (exit: {status:?})\n{log}"
                    )
                    .into());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(status) = server.0.try_wait()? {
                    return Err(format!("server exited early ({status})\n{log}").into());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(format!("server output closed before printing a URL\n{log}").into());
            }
        }
    }
}

/// Read `stream` in chunks, scanning a running buffer for the page URL. Sends `Msg::Url` once when
/// found, then keeps reading (discarding) so the child never blocks on a full pipe. Sends `Msg::Eof`
/// with the accumulated text when the stream ends.
fn drain(mut stream: Box<dyn Read + Send>, tx: &mpsc::Sender<Msg>) {
    let mut buf = [0u8; 4096];
    let mut acc = String::new();
    let mut found = false;
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if found {
                    continue; // draining only
                }
                acc.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(url) = parse_url(&acc) {
                    found = true;
                    let _ = tx.send(Msg::Url(url));
                }
            }
            Err(_) => break,
        }
    }
    if !found {
        let _ = tx.send(Msg::Eof(acc));
    }
}

/// Extract the first `http://host:port` token from a line.
fn parse_url(line: &str) -> Option<String> {
    let start = line.find("http://")?;
    let rest = &line[start..];
    let end = rest
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-' | '_' | '/')))
        .map_or(rest.len(), |(i, _)| i);
    let url = &rest[..end];
    // Require a port so we don't match the scheme alone.
    if url.rsplit(':').next().is_some_and(|p| p.parse::<u16>().is_ok()) {
        Some(url.to_owned())
    } else {
        None
    }
}

/// Ask the OS for a free TCP port, then release it for the child to bind.
fn free_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Poll until a TCP connection to the port succeeds, or the timeout elapses.
fn wait_for_port(port: u16, timeout: Duration) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("chromedriver did not come up on :{port} within {timeout:?}").into())
}

fn which(bin: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(bin))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Owns a child process and its process group, killing the whole group on drop so the
/// `wasm-bindgen-test-runner` server (a grandchild of `cargo test`) doesn't outlive us.
struct ChildGuard(Child);

impl ChildGuard {
    fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        Ok(Self(cmd.spawn()?))
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Negative pid targets the whole process group.
            let pid = self.0.id() as i32;
            let _ = Command::new("kill")
                .arg("-TERM")
                .arg(format!("-{pid}"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
