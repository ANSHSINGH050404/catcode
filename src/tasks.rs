//! Background work owned by the interactive session. The UI and the model
//! use the same task IDs, so either can inspect work started by the other.
//! The registry outlives a single prompt and is cleared on a session change.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use tokio::{sync::watch, task::JoinHandle, time::timeout};

use crate::workspace::{MAX_OUTPUT, limited};

const MAX_RUNNING: usize = 4;
const MAX_RETAINED: usize = 32;

/// Keep the newest output so a long build's final diagnostic stays visible.
/// A read can split a UTF-8 character, so decode only when displaying the log.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<VecDeque<u8>>>);

impl Log {
    pub fn append(&self, bytes: &[u8]) {
        let mut buf = self.0.lock().unwrap();
        buf.extend(&bytes[bytes.len().saturating_sub(MAX_OUTPUT)..]);
        let extra = buf.len().saturating_sub(MAX_OUTPUT);
        buf.drain(..extra);
    }

    fn tail(&self) -> String {
        String::from_utf8_lossy(self.0.lock().unwrap().make_contiguous()).into_owned()
    }
}

struct Task {
    label: String,
    log: Log,
    result: watch::Receiver<Option<Result<String, String>>>,
    handle: JoinHandle<()>,
    cancelled: bool,
    announced: bool,
}

// Dropping a Tokio handle normally detaches its worker. Removing a task
// from this registry should stop its worker and release any process guard.
impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl Task {
    fn status(&self) -> &'static str {
        if self.cancelled {
            return "cancelled";
        }
        match &*self.result.borrow() {
            None if self.handle.is_finished() => "interrupted",
            None => "running",
            Some(Ok(_)) => "completed",
            Some(Err(_)) => "failed",
        }
    }

    fn summary(&self, id: u64) -> String {
        format!("#{id}  {}  ·  {}", self.status(), self.label)
    }

    fn output(&self, id: u64) -> String {
        let summary = self.summary(id);
        let result = self.result.borrow();
        let detail = match &*result {
            Some(Ok(value) | Err(value)) if !self.cancelled => value.as_str(),
            _ => "",
        };
        let mut output = format!("{summary}\n{detail}\n");
        let tail = self.log.tail();
        let available = MAX_OUTPUT.saturating_sub(output.len());
        let start = tail.ceil_char_boundary(tail.len().saturating_sub(available));
        output.push_str(&tail[start..]);
        limited(output)
    }
}

#[derive(Default)]
struct Registry {
    next: u64,
    items: BTreeMap<u64, Task>,
}

// Only the UI and the foreground turn hold this registry. Workers get a log
// and a one-way completion channel so dropping the session aborts all workers.
#[derive(Clone, Default)]
pub struct Tasks(Arc<Mutex<Registry>>);

impl Tasks {
    pub fn start<F, Fut>(&self, label: String, run: F) -> Result<String>
    where
        F: FnOnce(Log) -> Fut,
        Fut: Future<Output = Result<String>> + Send + 'static,
    {
        let mut registry = self.0.lock().unwrap();
        let items = &mut registry.items;
        let running = items.values().filter(|t| t.status() == "running").count();
        ensure!(
            running < MAX_RUNNING,
            "Already running {MAX_RUNNING} background tasks"
        );
        if items.len() >= MAX_RETAINED
            && let Some((&id, _)) = items.iter().find(|(_, task)| task.status() != "running")
        {
            items.remove(&id);
        }
        // Keep IDs increasing even after eviction or a session reset so an
        // old task reference cannot cancel a newer job in this process.
        registry.next += 1;
        let id = registry.next;
        let log = Log::default();
        let (tx, result) = watch::channel(None);
        let future = run(log.clone());
        let handle = tokio::spawn(async move {
            let value = future
                .await
                .map(limited)
                .map_err(|e| limited(format!("{e:#}")));
            let _ = tx.send(Some(value));
        });
        registry.items.insert(
            id,
            Task {
                label: label
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(100)
                    .collect(),
                log,
                result,
                handle,
                cancelled: false,
                announced: false,
            },
        );
        Ok(format!(
            "Started task #{id}. Check progress with /tasks {id} or the task_output tool."
        ))
    }

    pub fn list(&self) -> String {
        let registry = self.0.lock().unwrap();
        if registry.items.is_empty() {
            return "No background tasks.".into();
        }
        registry
            .items
            .iter()
            .rev()
            .map(|(&id, task)| task.summary(id))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn output(&self, id: u64) -> Result<String> {
        let registry = self.0.lock().unwrap();
        Ok(registry
            .items
            .get(&id)
            .context("Unknown task ID")?
            .output(id))
    }

    pub async fn wait(&self, id: u64, seconds: u64) -> Result<String> {
        ensure!(seconds <= 30, "waitSeconds must be between 0 and 30");
        if seconds > 0 {
            // Clone the completion receiver and release the registry lock
            // before waiting. The UI can still list or cancel the task.
            let mut result = {
                let registry = self.0.lock().unwrap();
                let task = registry.items.get(&id).context("Unknown task ID")?;
                task.result.clone()
            };
            let _ = timeout(
                Duration::from_secs(seconds),
                result.wait_for(Option::is_some),
            )
            .await;
        }
        self.output(id)
    }

    pub fn cancel(&self, id: u64) -> Result<String> {
        let mut registry = self.0.lock().unwrap();
        let task = registry.items.get_mut(&id).context("Unknown task ID")?;
        ensure!(task.status() == "running", "Task #{id} already finished");
        task.handle.abort();
        task.cancelled = true;
        task.announced = true;
        Ok(task.summary(id))
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().items.clear();
    }

    pub fn running(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .items
            .values()
            .filter(|t| t.status() == "running")
            .count()
    }

    pub fn notifications(&self) -> Vec<String> {
        let mut registry = self.0.lock().unwrap();
        registry
            .items
            .iter_mut()
            .filter_map(|(&id, task)| {
                if task.announced || task.status() == "running" {
                    return None;
                }
                task.announced = true;
                Some(format!("Task #{id} {} · /tasks {id}", task.status()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;

    #[tokio::test]
    async fn bounds_concurrency_handles_failures_and_cancels() -> Result<()> {
        let tasks = Tasks::default();
        for _ in 0..MAX_RUNNING {
            tasks.start("idle".into(), |_| pending())?;
        }
        assert!(tasks.start("overflow".into(), |_| pending()).is_err());
        assert!(tasks.cancel(1)?.contains("cancelled"));
        assert!(tasks.cancel(1).is_err());
        assert!(tasks.wait(1, 0).await?.contains("cancelled"));
        assert!(tasks.wait(1, 31).await.is_err());
        tasks.start("failure".into(), |_| async { anyhow::bail!("broken") })?;
        let output = tasks.wait(5, 2).await?;
        assert!(output.contains("failed") && output.contains("broken"));
        assert_eq!(tasks.notifications().len(), 1);
        assert!(tasks.notifications().is_empty());
        tasks.clear();
        assert_eq!(tasks.running(), 0);
        assert!(tasks.output(5).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn output_preserves_tail_and_progress_is_visible_before_completion() -> Result<()> {
        let tasks = Tasks::default();
        let (ready, seen) = tokio::sync::oneshot::channel();
        let (release, finish) = tokio::sync::oneshot::channel();
        tasks.start("test".into(), |log| async move {
            log.append(b"first");
            ready.send(()).unwrap();
            finish.await?;
            log.append("猫".repeat(MAX_OUTPUT).as_bytes());
            log.append(b"last");
            Ok("success".into())
        })?;
        seen.await?;
        assert!(tasks.list().contains("running"));
        assert!(tasks.output(1)?.contains("first"));
        release.send(()).unwrap();
        let output = tasks.wait(1, 2).await?;
        assert!(output.contains("completed") && output.ends_with("last"));
        assert!(!output.contains("first"));
        assert!(output.len() <= MAX_OUTPUT);
        Ok(())
    }

    #[tokio::test]
    async fn evicts_finished_jobs_but_keeps_running_tasks_and_unique_ids() -> Result<()> {
        let tasks = Tasks::default();
        tasks.start("running".into(), |_| pending())?;
        for _ in 0..MAX_RETAINED {
            tasks.start("done".into(), |_| async { Ok("ok".into()) })?;
            tokio::task::yield_now().await;
        }
        assert_eq!(tasks.list().lines().count(), MAX_RETAINED);
        assert!(tasks.output(1)?.contains("running"));
        assert!(tasks.output(2).is_err());
        assert!(tasks.output(33).is_ok());
        Ok(())
    }
}
