//! Small, sequential Chrome DevTools Protocol client. Discover the loopback
//! socket from our own private profile, never from a running user browser.

use std::{env, fs, path::PathBuf, process::Stdio, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    net::TcpStream,
    process::{Child, Command},
    time::sleep,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

use super::{Snapshot, web_url};
use crate::shell;

fn executable() -> Result<PathBuf> {
    if let Some(value) = env::var_os("CAT_BROWSER") {
        let path = PathBuf::from(value);
        ensure!(
            path.is_absolute() && path.is_file(),
            "Set CAT_BROWSER to the absolute path of a browser executable"
        );
        return Ok(path);
    }

    #[cfg(windows)]
    let mut candidates = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(env::var_os)
        .flat_map(|root| {
            [
                r"Google\Chrome\Application\chrome.exe",
                r"Microsoft\Edge\Application\msedge.exe",
                r"Chromium\Application\chrome.exe",
            ]
            .map(|name| PathBuf::from(&root).join(name))
        });
    #[cfg(target_os = "macos")]
    let mut candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ]
    .into_iter()
    .map(PathBuf::from);
    #[cfg(not(any(windows, target_os = "macos")))]
    let path = env::var_os("PATH").unwrap_or_default();
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut candidates = env::split_paths(&path).flat_map(|root| {
        [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ]
        .map(|name| root.join(name))
    });

    candidates.find(|p| p.is_absolute() && p.is_file()).context(
        "Install Chrome, Edge or Chromium, or set CAT_BROWSER to its absolute executable path",
    )
}

// Drop in this order on cancellation: terminate the tree before removing its profile.
struct Process {
    guard: shell::Running,
    child: Child,
    profile: TempDir,
}

#[cfg(windows)]
impl Drop for Process {
    fn drop(&mut self) {
        // After taskkill returns, Edge can still hold profile files open for a
        // moment. Give the processes time to release them before TempDir drops.
        if let Some(pid) = self.guard.0.take() {
            drop(shell::Running(Some(pid)));
            for _ in 0..10 {
                if fs::remove_dir_all(self.profile.path()).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

impl Process {
    fn start() -> Result<Self> {
        let profile = tempfile::Builder::new().prefix("cat-browser-").tempdir()?;
        let mut cmd = Command::new(executable()?);
        shell::prepare(&mut cmd, profile.path());
        let mut user_data = std::ffi::OsString::from("--user-data-dir=");
        user_data.push(profile.path());
        let child = cmd
            .arg(user_data)
            .args([
                "--headless",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-extensions",
                "--disable-sync",
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "about:blank",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Could not start headless browser")?;
        Ok(Self {
            guard: shell::Running(child.id()),
            child,
            profile,
        })
    }

    async fn endpoint(&mut self) -> Result<String> {
        let file = self.profile.path().join("DevToolsActivePort");
        loop {
            if let Some(exit) = self.child.try_wait()? {
                self.guard.0 = None;
                bail!("Headless browser exited during startup ({exit}). Check CAT_BROWSER.")
            }
            if let Ok(info) = fs::read_to_string(&file) {
                let mut lines = info.lines();
                if let Some(port) = lines.next().and_then(|s| s.parse::<u16>().ok())
                    && let Some(path) = lines.next().filter(|s| s.starts_with("/devtools/browser/"))
                {
                    return Ok(format!("ws://127.0.0.1:{port}{path}"));
                }
            }
            sleep(Duration::from_millis(40)).await;
        }
    }
}

pub(super) struct Tab {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    process: Process,
    session: Option<String>,
    main_frame: Option<String>,
    navigating: bool,
    id: u64,
}

impl Tab {
    pub async fn launch() -> Result<Self> {
        let mut process = Process::start()?;
        let (socket, _) = connect_async(process.endpoint().await?)
            .await
            .context("Could not connect to headless browser")?;
        let mut tab = Self {
            socket,
            process,
            session: None,
            main_frame: None,
            navigating: false,
            id: 0,
        };
        tab.command("Browser.setDownloadBehavior", json!({"behavior":"deny"}))
            .await?;
        let target = tab
            .command("Target.createTarget", json!({"url":"about:blank"}))
            .await?;
        let attached = tab
            .command(
                "Target.attachToTarget",
                json!({"targetId":target["targetId"],"flatten":true}),
            )
            .await?;
        tab.session = Some(
            attached["sessionId"]
                .as_str()
                .context("Missing browser session")?
                .into(),
        );
        tab.command("Page.enable", json!({})).await?;
        Ok(tab)
    }

    async fn command(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let mut request = json!({"id":self.id,"method":method,"params":params});
        if let Some(session) = &self.session {
            request["sessionId"] = json!(session);
        }
        self.socket.send(Message::text(request.to_string())).await?;
        while let Some(packet) = self.socket.next().await {
            let Message::Text(text) = packet? else {
                continue;
            };
            let mut reply: Value = serde_json::from_str(&text)?;
            if reply["id"] != self.id {
                // A click can start navigation long before the new document
                // commits. Don't return the old page during a slow response.
                if let Some(frame) = &self.main_frame
                    && reply["params"]["frameId"] == *frame
                {
                    match reply["method"].as_str() {
                        Some("Page.frameStartedLoading") => self.navigating = true,
                        Some("Page.frameStoppedLoading") => self.navigating = false,
                        _ => (),
                    }
                }
                if reply["method"] == "Page.domContentEventFired" {
                    self.navigating = false;
                }
                continue;
            }
            if let Some(error) = reply["error"]["message"].as_str() {
                bail!("{method} failed: {error}");
            }
            return Ok(reply["result"].take());
        }
        bail!("Browser connection closed")
    }

    pub async fn navigate(&mut self, url: &str) -> Result<()> {
        let result = self.command("Page.navigate", json!({"url":url})).await?;
        if let Some(error) = result["errorText"].as_str() {
            bail!("Navigation failed: {error}");
        }
        self.main_frame = result["frameId"].as_str().map(str::to_owned);
        Ok(())
    }

    // Use a separate JS world so the page cannot replace the helper's functions
    // or control references. Arguments are always protocol values, never source.
    async fn page(&mut self, action: &Value) -> Result<Value> {
        let tree = self.command("Page.getFrameTree", json!({})).await?;
        if self.navigating {
            ensure!(
                action["action"] == "snapshot",
                "Page is navigating. Request a new snapshot."
            );
            return Ok(json!({"loading":true}));
        }
        let frame = &tree["frameTree"]["frame"];
        let url = frame["url"].as_str().context("Missing page URL")?;
        ensure!(
            !url.starts_with("chrome-error:"),
            "Browser could not load the page"
        );
        web_url(url)?;
        let world = self
            .command(
                "Page.createIsolatedWorld",
                json!({
                    "frameId":frame["id"], "worldName":"cat-browser"
                }),
            )
            .await?;
        let mut response = self
            .command(
                "Runtime.callFunctionOn",
                json!({
                    "executionContextId":world["executionContextId"],
                    "functionDeclaration":include_str!("page.js"),
                    "arguments":[{"value":action}], "returnByValue":true
                }),
            )
            .await?;
        ensure!(
            response.get("exceptionDetails").is_none(),
            "Could not inspect browser page"
        );
        let result = response["result"]["value"].take();
        if let Some(error) = result["error"].as_str() {
            bail!("{error}");
        }
        Ok(result)
    }

    pub async fn interact(&mut self, action: &Value) -> Result<()> {
        ensure!(
            self.page(action).await?["ok"] == true,
            "Browser action failed"
        );
        if let Some(key) = action["key"].as_str() {
            let code = match key {
                "Enter" => 13,
                "Tab" => 9,
                "Escape" => 27,
                "ArrowUp" => 38,
                "ArrowDown" => 40,
                _ => bail!("Unsupported browser key"),
            };
            for event in ["keyDown", "keyUp"] {
                let text = if key == "Enter" && event == "keyDown" {
                    "\r"
                } else {
                    ""
                };
                self.command(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type":event,"key":key,"code":key,"windowsVirtualKeyCode":code,"text":text
                    }),
                )
                .await?;
            }
        }
        Ok(())
    }

    pub async fn snapshot(&mut self, page: u16) -> Result<Snapshot> {
        // Allow click-triggered navigation and framework rendering to begin.
        sleep(Duration::from_millis(250)).await;
        loop {
            let result = self.page(&json!({"action":"snapshot","page":page})).await?;
            if result["loading"] != true {
                return serde_json::from_value(result).context("Invalid browser snapshot");
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn close(&mut self) {
        self.session = None;
        let _ = self.command("Browser.close", json!({})).await;
        if self.process.child.wait().await.is_ok() {
            self.process.guard.0 = None;
        }
    }
}

#[tokio::test]
#[ignore = "requires a locally installed Chromium browser"]
async fn browse_local_app_cancellation_removes_the_profile() -> Result<()> {
    let tab = tokio::time::timeout(Duration::from_secs(25), Tab::launch()).await??;
    let profile = tab.process.profile.path().to_owned();
    assert!(profile.exists());
    drop(tab);
    assert!(!profile.try_exists()?);
    Ok(())
}
