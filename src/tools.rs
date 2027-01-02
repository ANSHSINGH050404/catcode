//! Built-in tools and the approval dialog shared with MCP. [schemas] describes
//! the available calls to the model. [execute] parses and checks incoming
//! arguments before accessing the workspace, shell or background tasks.
//! The agent dispatches stateful browser and MCP calls on its turn context.

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc::Sender, oneshot};

use crate::{
    agent::{Mode, Update},
    browser,
    extensions::Extensions,
    provider::Function,
    shell,
    tasks::Tasks,
    web_search,
    workspace::Workspace,
};

pub fn schemas(mode: Mode, extensions: Option<&Extensions>, background: bool) -> Vec<Value> {
    let function = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({"type":"function", "function":{
            "name":name, "description":description,
            "parameters":{"type":"object", "properties":properties,
                          "required":required, "additionalProperties":false}
        }})
    };
    let string = json!({"type":"string"});
    let mut tools = vec![
        function(
            "read",
            "Read numbered lines of a UTF-8 project file. Offset is zero-based. Limit defaults to 2000.",
            json!({"filePath":string,"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1}}),
            &["filePath"],
        ),
        function(
            "glob",
            "Find files by glob. Bare patterns search recursively. Use src/*.rs for direct children or src/**/*.rs for descendants. Optional path selects a subdirectory.",
            json!({"pattern":string,"path":string}),
            &["pattern"],
        ),
        function(
            "grep",
            "Search text by regular expression. Optional include is a glob (src/*.rs for direct children, src/**/*.rs for descendants), path a subdirectory.",
            json!({"pattern":string,"include":string,"path":string}),
            &["pattern"],
        ),
    ];
    if mode == Mode::Build {
        let mut command = json!({"command":string});
        if background {
            command["background"] = json!({"type":"boolean","description":"Start a background task and return its ID immediately."});
        }
        tools.extend([
            function("edit", "Replace exact text in a file you have read. Include enough context to match once or set replaceAll.",
                json!({"filePath":string,"oldString":string,"newString":string,"replaceAll":{"type":"boolean"}}),
                &["filePath","oldString","newString"]),
            function("write", "Create a file or replace a file you have read, subject to user approval.",
                json!({"filePath":string,"content":string}), &["filePath","content"]),
            function("shell", &format!("Run a noninteractive {} command in the project with explicit user approval.", shell::SHELL),
                command, &["command"]),
            function("web_search", "Search the public web with Exa for current information, sources and documentation. Returns links and excerpts. Cite the sources used. Open a result with browser for more detail. Never include secrets or private project data.",
                web_search::properties(), &["query"]),
            browser::schema(),
        ]);
        if let Some(config) = extensions {
            let mut params =
                json!({"agent":{"type":"string","enum":config.names()},"prompt":string});
            if background {
                params["background"] = json!({"type":"boolean","description":"Only read-only agents can run in the background."});
            }
            tools.push(function("subagent", &format!("Delegate a self-contained task in a fresh context. Only the final report is returned. Available profiles:\n{}", config.profiles()), params, &["agent","prompt"]));
        }
        if background {
            let id = json!({"type":"integer","minimum":1});
            tools.extend([
                function(
                    "task_list",
                    "List background tasks for this session.",
                    json!({}),
                    &[],
                ),
                function(
                    "task_output",
                    "Read task status and output. Optionally wait up to 30 seconds for completion.",
                    json!({"id":id,"waitSeconds":{"type":"integer","minimum":0,"maximum":30}}),
                    &["id"],
                ),
                function(
                    "task_cancel",
                    "Stop a running background task after review.",
                    json!({"id":id}),
                    &["id"],
                ),
            ]);
        }
    }
    tools
}

#[derive(Deserialize)]
#[serde(
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Tool {
    Read {
        file_path: String,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    Glob {
        pattern: String,
        path: Option<String>,
    },
    Grep {
        pattern: String,
        include: Option<String>,
        path: Option<String>,
    },
    Edit {
        file_path: String,
        old_string: String,
        new_string: String,
        replace_all: Option<bool>,
    },
    Write {
        file_path: String,
        content: String,
    },
    Shell {
        command: String,
        #[serde(default)]
        background: bool,
    },
    WebSearch(web_search::Search),
    TaskList {},
    TaskOutput {
        id: u64,
        wait_seconds: Option<u64>,
    },
    TaskCancel {
        id: u64,
    },
}

pub struct Review {
    pub label: String,
    pub preview: String,
    pub answer: oneshot::Sender<bool>,
}

/// Pause this call until the terminal answers. Only an explicit yes allows
/// the action. Dropping the review without answering leaves the action denied.
pub async fn approve(tx: &Sender<Update>, label: &str, preview: String) -> Result<()> {
    let (answer, response) = oneshot::channel();
    tx.send(Update::Review(Review {
        label: label.into(),
        preview,
        answer,
    }))
    .await
    .context("Approval cancelled")?;
    ensure!(
        response.await.unwrap_or(false),
        "User declined. Do not retry this action."
    );
    Ok(())
}

pub async fn execute(
    function: &Function,
    mode: Mode,
    ws: &mut Workspace,
    tx: &Sender<Update>,
    tasks: Option<&Tasks>,
) -> Result<String> {
    let args: Value =
        serde_json::from_str(&function.arguments).context("Invalid tool arguments")?;
    let tool: Tool = serde_json::from_value(json!({(function.name.as_str()):args}))?;
    let (label, write) = match &tool {
        Tool::Read { file_path, .. } => (format!("Read {file_path}"), false),
        Tool::Glob { pattern, .. } => (format!("Find {pattern}"), false),
        Tool::Grep { pattern, .. } => (format!("Search {pattern}"), false),
        Tool::Edit { file_path, .. } => (format!("Edit {file_path}"), true),
        Tool::Write { file_path, .. } => (format!("Write {file_path}"), true),
        Tool::Shell {
            background: true, ..
        } => (format!("Start background {} command", shell::SHELL), true),
        Tool::Shell { .. } => (format!("Run {} command", shell::SHELL), true),
        Tool::WebSearch(_) => ("Search the web with Exa".into(), true),
        Tool::TaskList {} => ("List background tasks".into(), true),
        Tool::TaskOutput { id, .. } => (format!("Inspect task #{id}"), true),
        Tool::TaskCancel { id } => (format!("Cancel task #{id}"), true),
    };
    ensure!(mode == Mode::Build || !write, "Plan mode is read-only");
    tx.send(Update::Working(label.clone()))
        .await
        .context("Request cancelled")?;
    let change = match tool {
        Tool::Read {
            file_path,
            offset,
            limit,
        } => {
            return ws.read(
                &file_path,
                offset.unwrap_or_default(),
                limit.unwrap_or(2000),
            );
        }
        Tool::Glob { pattern, path } => {
            return ws.search(path.as_deref().unwrap_or("."), &pattern, None);
        }
        Tool::Grep {
            pattern,
            include,
            path,
        } => {
            return ws.search(
                path.as_deref().unwrap_or("."),
                include.as_deref().unwrap_or("**/*"),
                Some(&pattern),
            );
        }
        Tool::WebSearch(search) => return search.run(tx, &label).await,
        Tool::TaskList {} => return Ok(tasks.context("Background tasks unavailable")?.list()),
        Tool::TaskOutput { id, wait_seconds } => {
            return tasks
                .context("Background tasks unavailable")?
                .wait(id, wait_seconds.unwrap_or(0))
                .await;
        }
        Tool::TaskCancel { id } => {
            let tasks = tasks.context("Background tasks unavailable")?;
            approve(tx, &label, tasks.output(id)?).await?;
            return tasks.cancel(id);
        }
        Tool::Shell {
            command,
            background,
        } => {
            ensure!(!command.trim().is_empty(), "Empty command");
            ensure!(
                !background || tasks.is_some(),
                "Background tasks unavailable"
            );
            if background {
                approve(tx, &label, format!("Build can request this command and its output during the session.\n\n{command}")).await?;
                let root = ws.root.clone();
                return tasks
                    .context("Background tasks unavailable")?
                    .start(command.clone(), move |log| async move {
                        shell::background(&root, &command, &log).await
                    });
            }
            approve(tx, &label, command.clone()).await?;
            return shell::run(&ws.root, &command).await;
        }
        Tool::Edit {
            file_path,
            old_string,
            new_string,
            replace_all,
        } => ws.change(
            &file_path,
            Some((&old_string, replace_all.unwrap_or(false))),
            &new_string,
        )?,
        Tool::Write { file_path, content } => ws.change(&file_path, None, &content)?,
    };
    // Both write and edit produce a Change. Keep that exact proposal across
    // the review so apply can recheck the original file before saving it.
    approve(tx, &label, change.preview()).await?;
    ws.apply(change)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write() -> Function {
        Function {
            name: "write".into(),
            arguments: json!({"filePath":"new.txt", "content":"猫"}).to_string(),
        }
    }

    #[tokio::test]
    async fn plan_denies_mutations_even_if_the_model_invents_one() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut ws = Workspace::open(dir.path())?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        assert_eq!(schemas(Mode::Plan, None, false).len(), 3);
        for function in [
            write(),
            Function {
                name: "web_search".into(),
                arguments: r#"{"query":"Rust documentation"}"#.into(),
            },
            Function {
                name: "shell".into(),
                arguments: r#"{"command":"echo hello"}"#.into(),
            },
        ] {
            let err = execute(&function, Mode::Plan, &mut ws, &tx, None)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("read-only"));
        }
        assert!(rx.try_recv().is_err());
        assert!(!dir.path().join("new.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn only_an_explicit_yes_applies_the_reviewed_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut ws = Workspace::open(dir.path())?;
        for yes in [false, true] {
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            let request = write();
            let (result, ()) =
                tokio::join!(execute(&request, Mode::Build, &mut ws, &tx, None), async {
                    assert!(matches!(rx.recv().await, Some(Update::Working(_))));
                    let Some(Update::Review(review)) = rx.recv().await else {
                        panic!("Missing review")
                    };
                    assert!(review.preview.contains("+猫"));
                    assert!(!dir.path().join("new.txt").exists());
                    review.answer.send(yes).unwrap();
                });
            assert_eq!(result.is_ok(), yes);
            assert_eq!(dir.path().join("new.txt").exists(), yes);
        }
        Ok(())
    }
}
