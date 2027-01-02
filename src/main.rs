//! Terminal coding assistant. `start` opens the project and selects the
//! interactive [ui], the one-shot `run` loop or the saved-session list.
//!
//! To follow a prompt, start at [agent::Agent::start]. The agent asks [provider]
//! for a reply, dispatches tool calls through [tools] or [mcp], and sends
//! [agent::Update] events back to the caller. Both interfaces use those events
//! for streaming, approval prompts and the [session] transcript.

mod agent;
mod browser;
mod extensions;
mod mcp;
mod provider;
mod question;
mod session;
mod shell;
mod tasks;
#[cfg(test)]
mod test_server;
mod theme;
mod tools;
mod ui;
mod update;
mod web_search;
mod workspace;

use std::{
    env,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, Parser, Subcommand, error::ErrorKind};
use directories::ProjectDirs;

use agent::{Agent, Mode, Update};
use provider::{Provider, Service};
use session::{Session, Store};
use workspace::Workspace;

#[derive(Parser)]
#[command(
    name = "cat",
    version,
    about = "A terminal coding assistant. Launch without arguments to open the TUI.",
    subcommand_precedence_over_arg = true,
    after_help = "Type / in the TUI to pick a provider, model or theme, or /connect to save an API key.\nSet GEMINI_API_KEY, OPENROUTER_API_KEY, OPENAI_API_KEY, or configure CAT_BASE_URL.\nUse cat run --help for one-shot prompts."
)]
struct Args {
    /// Trusted JSON file with agent profiles, hooks and MCP servers. Build may run its commands.
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Working directory for this project
    #[arg(value_name = "PROJECT")]
    project: Option<PathBuf>,

    /// Submit an initial prompt in the TUI
    #[arg(short, long)]
    prompt: Option<String>,

    /// Model service (overrides CAT_PROVIDER)
    #[arg(long, global = true, value_enum, ignore_case = true)]
    provider: Option<Service>,

    /// Model name (overrides CAT_MODEL)
    #[arg(short, long, global = true)]
    model: Option<String>,

    /// Color theme (overrides CAT_THEME)
    #[arg(long, global = true, value_name = "NAME")]
    theme: Option<String>,

    /// Build asks before edits, commands, web searches and browser actions. Plan only reads.
    #[arg(long, global = true, value_enum)]
    agent: Option<Mode>,

    /// Continue the last saved conversation in this project
    #[arg(short = 'c', long = "continue", global = true)]
    resume: bool,

    /// Resume a project conversation by ID from "cat list"
    #[arg(short, long, global = true, value_name = "ID", value_parser = session::parse_id)]
    session: Option<String>,

    /// Keep this session in memory only
    #[arg(long, global = true, conflicts_with = "resume")]
    no_save: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Update this executable from the latest stable GitHub release
    Update(update::Options),

    /// Show session IDs and first prompts for this project, newest first
    List,

    /// Show saved conversations with timestamps and short previews
    Sessions,

    /// Send a prompt and stream the answer. Piped stdin is appended and uses Plan mode.
    Run {
        #[arg(value_name = "MESSAGE")]
        message: Vec<String>,
        /// Attach a project-relative text file. Repeat for multiple files.
        #[arg(short, long = "file", value_name = "PATH")]
        files: Vec<String>,
    },
}

// Keep terminal control bytes out of labels, output and permission prompts.
fn display_text(s: &str) -> String {
    s.chars()
        .map(|ch| match ch {
            '\n' | '\t' => ch,
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '�',
            c if c.is_control() => '�',
            c => c,
        })
        .collect()
}

fn data_dir() -> Option<PathBuf> {
    env::var_os("CAT_DATA_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| ProjectDirs::from("", "", "cat").map(|p| p.data_local_dir().to_owned()))
}

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let args = Args::parse();
    // Clap validates each command's conflicts before propagating global flags.
    let mut selections = [
        (args.resume, "--continue"),
        (args.session.is_some(), "--session"),
        (args.no_save, "--no-save"),
        (matches!(args.command, Some(Command::List)), "list"),
        (matches!(args.command, Some(Command::Sessions)), "sessions"),
        (matches!(args.command, Some(Command::Update(_))), "update"),
    ]
    .into_iter()
    .filter_map(|(set, flag)| set.then_some(flag));
    if let (Some(first), Some(second)) = (selections.next(), selections.next()) {
        Args::command()
            .error(
                ErrorKind::ArgumentConflict,
                format!("'{first}' cannot be used with '{second}'"),
            )
            .exit();
    }
    match start(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("cat: {}", display_text(&format!("{err:#}")));
            ExitCode::FAILURE
        }
    }
}

async fn start(args: Args) -> Result<()> {
    // Updating must also work with a missing provider or a broken session database.
    if let Some(Command::Update(options)) = args.command {
        return update::run(options).await;
    }
    let theme_store = theme::ThemeStore::discover();
    let theme = theme::resolve(args.theme.as_deref(), theme_store.as_ref())?;
    let workspace = Workspace::open(args.project.as_deref().unwrap_or(Path::new(".")))?;
    let store = if args.no_save {
        None
    } else {
        Some(Store::new(&workspace.root)?)
    };
    if let Some(command @ (Command::List | Command::Sessions)) = &args.command {
        let store = store.as_ref().context("Saving is disabled")?;
        let list = if matches!(command, Command::List) {
            store.list_names()?
        } else {
            store.list()?
        };
        println!("{}", display_text(&list));
        return Ok(());
    }
    let mut session = if args.resume || args.session.is_some() {
        store
            .as_ref()
            .context("Saving is disabled")?
            .load(args.session.as_deref())?
    } else {
        Session::default()
    };
    let mut agent = Agent {
        interactive: args.command.is_none(),
        workspace,
        provider: Provider::new(args.provider, args.model)?,
        mode: args.agent.unwrap_or_default(),
        extensions: extensions::Extensions::load(args.config.as_deref())?.into(),
        tasks: None,
    };
    if let Some(Command::Run { message, files }) = args.command {
        ensure!(
            args.prompt.is_none(),
            "Use cat run MESSAGE without --prompt"
        );
        let mut prompt = message.join(" ");
        if !io::stdin().is_terminal() {
            let mut input = String::new();
            io::stdin().read_to_string(&mut input)?;
            if !input.is_empty() {
                if !prompt.is_empty() {
                    prompt.push('\n');
                }
                prompt.push_str(&input);
            }
        }
        ensure!(
            !prompt.trim().is_empty(),
            "Provide a message or pipe text to cat run"
        );
        // The user must see the review on stderr and answer it on stdin.
        // Piped prompt text must never double as approval for a later command.
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            agent.mode = Mode::Plan;
        }
        run(&agent, &mut session, prompt, files).await?;
        if let Some(store) = store {
            store.save(&mut session).context("Could not save session")?;
        }
        return Ok(());
    }
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "The TUI needs a terminal. For scripts or piped input, use cat run."
    );
    ui::open(agent, session, store, args.prompt, theme, theme_store).await
}

/// Stream the answer to stdout so callers can pipe it to another program.
/// Progress, diagnostics and approval prompts share stderr.
async fn run(
    agent: &Agent,
    session: &mut Session,
    prompt: String,
    files: Vec<String>,
) -> Result<()> {
    let mut job = agent.start(session, prompt, files);
    let mut output = io::stdout();
    let mut line_open = false;
    let mut pending_cr = false;
    loop {
        let update = tokio::select! {
            update = job.next() => update,
            _ = tokio::signal::ctrl_c() => bail!("Interrupted"),
        };
        // A CRLF can span two deltas. Escape standalone carriage returns
        // just like other controls, without corrupting Windows line endings.
        if pending_cr && !matches!(&update, Update::Text(s) if s.starts_with('\n')) {
            write!(output, "�")?;
            line_open = true;
        }
        pending_cr = false;
        match update {
            Update::Text(text) => {
                pending_cr = text.ends_with('\r');
                let text = text.strip_suffix('\r').unwrap_or(&text);
                if text.is_empty() {
                    continue;
                }
                write!(output, "{}", display_text(&text.replace("\r\n", "\n")))?;
                output.flush()?;
                line_open = !text.ends_with('\n');
            }
            Update::Notice(message) => eprintln!("· {}", display_text(&message)),
            Update::Question(_) => bail!("Questions require the interactive terminal"),
            Update::Answered(_) => (),
            Update::Working(label) => {
                if line_open {
                    writeln!(output)?;
                    line_open = false;
                }
                eprintln!("· {}", display_text(&label));
            }
            Update::Review(review) => {
                eprintln!("{}", display_text(&review.preview));
                eprint!("Allow {}? [y/N] ", display_text(&review.label));
                io::stderr().flush()?;
                let mut choice = String::new();
                io::stdin().read_line(&mut choice)?;
                let _ = review.answer.send(matches!(
                    choice.trim().to_ascii_lowercase().as_str(),
                    "y" | "yes"
                ));
            }
            Update::Tool {
                success: false,
                detail,
            } => eprintln!("  {}", display_text(&detail)),
            Update::Tool { .. } => (),
            Update::Finished(result) => {
                if line_open {
                    writeln!(output)?;
                }
                result?;
                session.finish(job.into_turn());
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_project_or_run_and_global_options() {
        let cli = Args::parse_from(["cat", "my project", "-p", "hello"]);
        assert_eq!(cli.project, Some(PathBuf::from("my project")));
        assert!(cli.command.is_none());
        let cli = Args::parse_from([
            "cat",
            "-c",
            "run",
            "two words",
            "-f",
            "x",
            "--agent",
            "plan",
        ]);
        assert!(
            matches!(cli.command, Some(Command::Run {message, files}) if message == ["two words"] && files == ["x"])
        );
        assert_eq!(cli.agent, Some(Mode::Plan));
        assert!(cli.resume);
        assert!(Args::try_parse_from(["cat", "-c", "--no-save"]).is_err());
        let cli = Args::parse_from(["cat", "--provider", "gemini", "run", "hello"]);
        assert_eq!(cli.provider, Some(Service::Gemini));
        let cli = Args::parse_from(["cat", "run", "--provider", "google", "-m", "demo", "hello"]);
        assert_eq!(cli.provider, Some(Service::Gemini));
        assert_eq!(cli.model.as_deref(), Some("demo"));
        let cli = Args::parse_from(["cat", "run", "--theme", "nord", "hello"]);
        assert_eq!(cli.theme.as_deref(), Some("nord"));
    }

    #[test]
    fn escapes_untrusted_terminal_controls() {
        assert_eq!(display_text("猫\u{1b}[2J\n\u{202e}x"), "猫�[2J\n�x");
    }
}
