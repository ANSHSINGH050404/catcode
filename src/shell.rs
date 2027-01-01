//! Process setup and cleanup for local commands. Foreground commands return
//! captured output, hooks also receive JSON on stdin, and background commands
//! feed a live log. Local MCP servers reuse [prepare] and [Running].

use std::{io, path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

use crate::workspace::{MAX_OUTPUT, limited};

#[cfg(windows)]
pub const SHELL: &str = "PowerShell";
#[cfg(not(windows))]
pub const SHELL: &str = "sh";

#[cfg(windows)]
fn system(program: &str) -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::path::PathBuf::from(root)
        .join("System32")
        .join(program)
}

#[cfg(windows)]
fn command(script: &str) -> Command {
    let mut cmd = Command::new(system(r"WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]);
    cmd
}

#[cfg(not(windows))]
fn command(script: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", script]);
    cmd
}

// Cancelling the task drops the guard before the shell handle. Terminate the
// command's children as well as the shell, which might just be waiting for them.
pub struct Running(pub Option<u32>);

/// Start in the project and remove known model API keys from the inherited
/// environment. The child still runs with the current user's OS permissions.
pub fn prepare(cmd: &mut Command, root: &Path) {
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.current_dir(root)
        .env_remove("CAT_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .kill_on_drop(true);
}

impl Drop for Running {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        #[cfg(windows)]
        let _ = std::process::Command::new(system("taskkill.exe"))
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .output();
        #[cfg(unix)]
        let _ = std::process::Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .output();
    }
}

async fn capture(
    mut stream: impl AsyncRead + Unpin,
    log: Option<&crate::tasks::Log>,
) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut buf = [0; 4096];
    // Keep draining both pipes after the result limit. A live task keeps the tail.
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if let Some(log) = log {
            log.append(&buf[..n]);
        }
        bytes.extend_from_slice(&buf[..n.min(MAX_OUTPUT + 1 - bytes.len())]);
    }
    Ok(limited(String::from_utf8_lossy(&bytes).into_owned()))
}

pub async fn run(root: &Path, script: &str) -> Result<String> {
    execute(root, script, None, 120, None).await
}

pub async fn hook(root: &Path, script: &str, input: &[u8], seconds: u64) -> Result<String> {
    execute(root, script, Some(input), seconds, None).await
}

pub async fn background(root: &Path, script: &str, log: &crate::tasks::Log) -> Result<String> {
    execute(root, script, None, 3600, Some(log)).await
}

async fn execute(
    root: &Path,
    script: &str,
    input: Option<&[u8]>,
    seconds: u64,
    log: Option<&crate::tasks::Log>,
) -> Result<String> {
    let mut cmd = command(script);
    prepare(&mut cmd, root);
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Could not start the shell")?;
    let mut running = Running(child.id());
    let stdout = child.stdout.take().context("Missing stdout")?;
    let stderr = child.stderr.take().context("Missing stderr")?;
    let stdin = child.stdin.take();
    let write = async move {
        if let (Some(mut stream), Some(input)) = (stdin, input)
            && let Err(error) = stream.write_all(input).await
            && error.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(error);
        }
        Ok(())
    };
    // A hook may fill stdout before it finishes reading stdin. Pump all
    // three pipes concurrently so neither side waits on a full pipe.
    let (status, out, err, ()) = timeout(Duration::from_secs(seconds), async {
        tokio::try_join!(
            child.wait(),
            capture(stdout, log),
            capture(stderr, log),
            write
        )
    })
    .await
    .with_context(|| format!("Command timed out after {seconds} seconds"))??;
    // wait() has already reaped a command that finished normally.
    running.0 = None;
    if log.is_some() {
        ensure!(status.success(), "{status}");
        return Ok(status.to_string());
    }
    // An unsuccessful build can print pages of progress before its short
    // diagnostic. Keep stderr first when the two streams compete for space.
    let output = if !status.success() && !err.is_empty() {
        limited(format!("{status}\n{err}\n{out}"))
    } else {
        limited(format!("{status}\n{out}\n{err}"))
    };
    ensure!(status.success(), "{output}");
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn captures_output_and_reports_failed_exit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let output = run(root.path(), "echo hello").await?;
        assert!(output.contains("hello"));
        let error = run(root.path(), "exit 7").await.unwrap_err();
        assert!(error.to_string().contains('7'));
        Ok(())
    }

    #[tokio::test]
    async fn failed_commands_keep_stderr_after_large_stdout() -> Result<()> {
        let root = tempfile::tempdir()?;
        #[cfg(windows)]
        let script = "Write-Output ('x' * 32768); Write-Error 'build failed'; exit 1";
        #[cfg(not(windows))]
        let script = "printf '%32768s' x; echo 'build failed' >&2; exit 1";
        let result = run(root.path(), script).await.unwrap_err().to_string();
        assert!(result.contains("build failed"));
        assert!(result.ends_with("[Output truncated]"));
        assert!(result.len() < MAX_OUTPUT + 30);
        Ok(())
    }

    #[tokio::test]
    async fn limits_output_without_leaving_the_pipe_blocked() -> Result<()> {
        let bytes = vec![b'x'; MAX_OUTPUT * 10];
        let out = capture(bytes.as_slice(), None).await?;
        assert!(out.ends_with("[Output truncated]"));
        assert!(out.len() < MAX_OUTPUT + 30);
        Ok(())
    }
}
