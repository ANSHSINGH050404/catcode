# cat

A terminal coding assistant written in Rust with Ratatui. `cat` brings the core OpenCode 1.1.3 terminal workflow into one executable. It streams responses, explores a project, and asks you to review changes and shell commands.

The app talks directly to one OpenAI-compatible Chat Completions endpoint, with presets for OpenAI, Gemini, OpenRouter, or a custom local server. Build mode supports subagents, background jobs, MCP tools and shell hooks.

## Install and update

Download the archive for Windows x64, Linux x64 or macOS Apple silicon from [GitHub Releases](https://github.com/ANSHSINGH050404/catcode/releases/latest). Extract it and put the executable in a folder you own, such as `~/.cat/bin`. On Windows the executable is `cat.exe`. On Linux and macOS use `~/.cat/bin/cat` to keep the system `cat` utility available.

If you use Windows PowerShell, these commands work after copying the executable to `$HOME\.cat\bin`.

```powershell
& "$HOME\.cat\bin\cat.exe" update --check
& "$HOME\.cat\bin\cat.exe" update
& "$HOME\.cat\bin\cat.exe" --version
```

If you have already set up a PowerShell alias for the app, use `cat update`. Update any alias that still points at a versioned Downloads folder.

| Command | Behavior |
| --- | --- |
| `cat update --check` | Ask GitHub for the latest stable version without installing anything. |
| `cat update` | Install a newer version in place. Start cat again to use it. Open conversations keep running. |
| `cat update --rollback` | Restore the previous executable for this build from `~/.cat/backups` without contacting GitHub. |

The updater checks the download against GitHub's asset digest and the release's `SHA256SUMS`, then runs the staged binary with `--version` before replacing the current executable. Updates and rollbacks leave your sessions, keys and settings alone. Rollback only restores the executable, so keep a separate backup of important data before a database format change.

Interactive startup checks for a new version in the background at most once every 24 hours and caches the result in `~/.cat/update.json`. It only displays a notice. Set `CAT_AUTO_UPDATE=0` to disable startup checks. Explicit update commands still work. One-shot prompts, `list`, `sessions` and `--no-save` skip startup checks.

**Upgrading from 0.1.0** requires a one-time download of 0.1.1 or later. The 0.1.0 executable has no update command. If you roll back to it, repeat the manual installation to upgrade again.

## Start on Windows

Use a current stable Rust toolchain with a C compiler. SQLite builds into the executable. Run these commands from this directory in PowerShell.

```powershell
cargo build --release --locked
.\target\release\cat.exe
```

PowerShell uses `cat` as an alias for `Get-Content`. Use the executable path above to keep the alias intact. On Unix, use `./target/release/cat` to avoid shadowing the system utility.

Type `/provider` to choose a service and `/connect` to save a key for it. Keys entered in the terminal are saved in `auth.json` and reused on later launches. Environment variables take precedence over stored keys.

With a key configured, **`/model`** lists every model the active provider returns for that key, across all pages. The picker also opens the first time you connect to a provider. Type part of a name or ID to filter, use ↑/↓ or Page Up/Page Down to browse, and press Enter to select or Esc to keep your current model. The list is cached for the session. Press **Ctrl+R** to refresh it. Changing the key clears the cache.

The current model appears first when listed. Models marked `no tools` appear last. Some models in the catalog may not support chat or tool calls. You can still set an ID directly with `/model ID`. Without a key, hosted providers show presets.

- For OpenAI, set `OPENAI_API_KEY` in the launching shell. The default model is `gpt-4o-mini`. Override it with `CAT_MODEL` or `--model`.
- For Gemini, set `GEMINI_API_KEY` (or `GOOGLE_API_KEY`).
- For OpenRouter, set `OPENROUTER_API_KEY`.
- For a local or custom server, set `CAT_BASE_URL` to the API root and `CAT_MODEL` to a model ID served there. Choose a model that supports tool calls. Set `CAT_API_KEY` if the server needs authentication.

```powershell
$env:CAT_BASE_URL = "http://localhost:11434/v1"
$env:CAT_MODEL = "your-local-model"
.\target\release\cat.exe C:\projects\example
```

Choose a provider explicitly with `--provider gemini|openrouter|openai|custom` or `CAT_PROVIDER`. Without either, the client detects the provider from the environment: `CAT_BASE_URL`, then `OPENAI_BASE_URL` or `OPENAI_API_KEY`, then `GEMINI_API_KEY`, then `OPENROUTER_API_KEY`. If none of these or a saved provider is configured, `GOOGLE_API_KEY` selects Gemini. Use `--provider` to pin the service.

The client uses `/chat/completions` for chat and `/models` for discovery. OpenRouter uses `/models/user?output_modalities=all` for discovery. `CAT_BASE_URL` takes precedence over `OPENAI_BASE_URL`. A provider selection binds its credentials and API root together: custom roots only receive `CAT_API_KEY`, never another provider's key. Otherwise OpenAI uses `CAT_API_KEY` or falls back to `OPENAI_API_KEY` when no `CAT_BASE_URL` is set.

## Work in the terminal

**Build** starts by default. It can read files, search paths and text, propose exact replacements, create files, request commands, search the web and use a browser. Each edit or write shows a diff. Each command shows the script. Press **y** to allow one action, **n** or **Enter** to decline, or **Esc** to stop the turn.

**Plan** can only read and search. Press **Tab** to switch modes between turns. The project starts at the directory you open. The app includes its root `AGENTS.md` in the model context when present.

Typing `/` opens a command picker. It filters as you type; **↑**/**↓** select, **Tab** completes the selection, **Enter** applies it, and **Esc** closes the picker. Errors and notices appear as a top-right notification for five seconds; **Esc** dismisses it early.

| Keys or command | Action |
| --- | --- |
| Enter · Ctrl+J | Send the prompt · insert a new line |
| ↑ · ↓ | Navigate picker, lines, or recall prompts |
| PgUp · PgDn | Scroll the transcript or review |
| Ctrl+Home · Ctrl+End | Jump to the beginning or end |
| Esc | Stop a request, close a picker, or close help |
| Ctrl+C | Stop a request, clear the draft, or quit when idle |
| `/provider [NAME]` | Choose or switch provider with the picker |
| `/connect [NAME]` | Save an API key for the current or named provider |
| `/model [NAME]` | Search or set the model for this session |
| `/theme [NAME]` | Pick or switch the color theme |
| `/new` · `/sessions` | Start fresh · list saved chats for this project |
| `/resume [ID]` | Reopen the latest chat or a specific session |
| `/agents` · `/agent NAME PROMPT` | List profiles · run a subagent |
| `/bg-agent NAME PROMPT` · `/bg COMMAND` | Start a read-only subagent · review and start a shell command |
| `/tasks [ID]` · `/cancel ID` | List tasks or inspect output · cancel a task |
| `/mcp` · `/hooks` | Show the last server discovery and configured hooks |
| `/help` · `/quit` | Show controls · exit |

`/theme` opens a picker of built-in themes; `/theme NAME` sets one directly, for example `/theme nord`. Each theme row shows its palette swatches, and highlighting a theme with ↑/↓ previews it live alongside a sample card without saving; Enter applies and saves it, and Esc restores the previous theme. Choose `--theme NAME` at launch or set `CAT_THEME` to override the saved theme. Built-in themes are `opencode` (default), `tokyo-night`, `catppuccin`, `gruvbox`, `nord`, `dracula`, `one-dark`, `solarized-dark`, `monokai`, `github-dark`, `solarized-light`, and `github-light`. The selected theme is saved in `settings.json` in the app data directory.

## Web search

In Build, try “Search the web for the official Rust Vec documentation and cite the page that explains capacity.”

The `web_search` tool sends a query to [Exa](https://exa.ai/docs/get-started/exa-mcp) after you review it. It requests five results by default. The model can specify `numResults` from 1 to 10 and an optional `objective` to prioritize particular sources. The review shows all three fields. Keep secrets and private project details out of searches.

Search works without a browser, search API key or configuration file. Exa limits keyless usage. The model receives links and excerpts and can ask to open a result with `browser` separately. Configured tool hooks can see search arguments and results.

## Browser

In Build, ask cat to use the `browser` tool in your prompt. For example, with a local app running, try “Open http://localhost:3000, search for cats and tell me which results appear.”

Review each action before pressing **y**. Cat starts a headless browser on the first approved `open` and uses a temporary profile for that turn. It keeps the page and cookies between calls, then closes the browser when the turn ends. It has no access to your usual browser session.

| Action | What the model can do |
| --- | --- |
| `open` | Load an HTTP or HTTPS URL, including a local development server. |
| `snapshot` | Read the current title, URL, rendered text and numbered controls. Request the next page of long results with `page`. |
| `click` | Activate a numbered link or control. |
| `fill` | Replace the contents of a text field. |
| `press` | Focus a control and press Enter, Tab, Escape, ArrowUp or ArrowDown. |

Every action returns a fresh text snapshot of the main frame. Pages can run scripts, redirect, make network requests and submit forms. The provider receives the results and configured tool hooks can see the arguments and results. Avoid entering secrets or opening sensitive pages.

Cat looks for Chrome, Edge or Chromium in standard Windows and macOS installation directories or on the Linux `PATH`. To choose a different installation, set `CAT_BROWSER` to the absolute path of a trusted browser executable before starting cat. No driver or MCP server is required.

## Saved sessions

Each conversation gets a stable ID when its first turn is saved. IDs follow OpenCode 1.1.3's format with a `ses_` prefix, 12 hexadecimal characters encoding a descending timestamp and counter, and 14 random letters and digits. Open `/sessions` to see IDs, UTC update times and first-prompt previews. Close the list with Esc and enter `/resume ses_4301a9783ffeLY5jurZSV5LC8r` using your own ID. Use `/resume` or `--continue` to reopen the conversation most recently updated in this project.

Run `cat list` to see session IDs and names for the current project, most recently updated first. Copy an ID and run `cat -s <session_id>` to resume that chat. The long form `cat --session <session_id>` also works.

Each name comes from the first prompt. Line breaks and tabs appear as spaces so each chat fits on one row. Later prompts leave the name unchanged. Older chats may show only the saved preview if their original turn is no longer identifiable.

```text
session_id                      name
ses_4301a9783ffeLY5jurZSV5LC8r  Explain how the provider is selected
ses_4301a9784ffeBcGOubQ7O2HF77  Add tests for the session store
```

In PowerShell, `cat` is an alias for `Get-Content`. Use the executable path below and replace the example ID with one from the list. The `sessions` command shows timestamps and shorter previews.

```powershell
.\target\release\cat.exe list
.\target\release\cat.exe -s ses_4301a9783ffeLY5jurZSV5LC8r
.\target\release\cat.exe run --session ses_4301a9783ffeLY5jurZSV5LC8r "Continue the review"
```

The [SQLite schema](src/session/schema.sql) stores conversations and their ordered turns in `sessions.sqlite3` under the local app data directory. Set `CAT_DATA_DIR` to change that directory. On first use, cat replaces older numeric IDs with `ses_` IDs in a single transaction, preserving names and history. Run `cat list` to find the new IDs. The first list, resume or save for a project also imports its existing `sessions/<hash>.json` conversation if one exists and leaves the original file in place. Projects are identified by their canonical directory path.

Use `--no-save` for an in-memory chat that never opens the session database. If two terminals resume the same chat, the second writer receives a warning when its copy is stale. Copy any unsaved work before reloading the chat.

## Subagents and background work

In Build, try these commands in the TUI. Use the actual task ID shown by `/tasks`.

```text
/agent explore Trace how the CLI chooses a provider
/bg-agent review Review the tool approval flow for regressions
/bg cargo test --locked --all-targets
/tasks
/tasks 1
/cancel 2
```

The model can also delegate with `subagent`. Each subagent gets the same provider, model, project and root instructions, a fresh file-read cache, and just its assigned prompt. The parent receives the final report. `explore` and `review` are read-only. Foreground `build` can propose edits and commands with the usual approvals. Each subagent has six tool rounds and cannot delegate, launch jobs or use MCP. A parent turn can delegate six times. Subagents make additional provider requests.

Commands and read-only subagents can run across turns in the TUI. The model can set `background: true` on `shell` or `subagent`, use `task_list` and `task_output` (optional `waitSeconds` up to 30), and request `task_cancel` with review. The task list shows the first line of each command or assignment. Build can request task details including output, so keep secrets out of commands. Use `/tasks ID` for live output, status and results. The TUI keeps up to four active jobs and 32 tasks in memory, with about 32 KiB of output per task. Background commands time out after an hour.

Esc stops the foreground turn. Started background work continues until completion, cancellation, `/new`, a successful `/resume` or exit. Stopping work leaves completed changes in place. Switching to Plan prevents new model actions beyond file inspection. It leaves already running tasks alone. Background jobs are unavailable in one-shot mode.

## Trusted extensions

Subagents and background jobs work out of the box. Pass `--config PATH` to enable custom profiles, MCP servers or hooks. The file is read once at startup. No project config is loaded automatically. **Only load a file you trust in a project you trust.** Passing the flag authorizes the listed programs to run automatically in Build with your account's permissions and the project as their working directory. Use absolute paths to trusted programs and scripts for shared configurations. Plan and redirected `cat run` never launch hooks or MCP servers.

### Try the local demo

From this repository's root, inspect [the sample config](examples/cat.json) and [the local MCP server](examples/mcp_demo.py), then launch with Python 3 available as `python` and Git on your path. These dependencies are specific to the example.

```powershell
.\target\release\cat.exe --config examples/cat.json
```

Ask “Use the demo MCP tool to count words in 'a quiet cat'.” Check the arguments before pressing **y**. The expected result is three words and eleven characters. Open `/mcp` after the turn to see the tool name. Try `/agent tester Suggest a test for Plan mode`. The example also runs `git diff --check` after edit and write attempts.

### MCP servers

Use `mcpServers` in the JSON file. Each entry accepts an executable with an optional argument array for stdio, or an HTTPS URL with an optional bearer token environment variable for Streamable HTTP. Loopback HTTP is accepted for local development. Replace these example locations with your own.

```json
{
  "mcpServers": {
    "local": { "command": "/path/to/server", "args": ["--stdio"] },
    "docs": { "url": "https://docs.example.com/mcp", "bearerEnv": "DOCS_TOKEN" }
  }
}
```

At the start of each main Build conversation turn, cat initializes the servers, lists their tools across pages, and sends the tool descriptions and schemas to the model. The model sees aliases like `mcp__demo__text_stats`. You review the server, original tool name and arguments before each call. The model receives text and structured results. Image and audio blocks are omitted. Discovery failures are shown separately so other tools remain available. Sessions are closed after the turn. The client supports [MCP tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) over [stdio and Streamable HTTP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports), with a maximum of 100 tools across 16 servers. Resources, prompts and interactive OAuth are outside this implementation.

### Hooks and custom profiles

Add entries under `agents` with a `description`, a `prompt`, and optionally `"writable": true` for a foreground Build profile. A configured name overrides a built-in profile. Agent and server names accept 1–32 ASCII letters, digits, underscores or hyphens.

Hooks run in order using PowerShell on Windows or `/bin/sh` on Unix. Each receives one UTF-8 JSON line on stdin with `hook_event_name`, `cwd`, `agent` (null for the parent) and the fields below. Treat all event data as untrusted. Never evaluate it as a script.

| Event | Extra fields | Failure behavior |
| --- | --- | --- |
| `UserPromptSubmit` | `prompt` including attached text | Stops the turn before contacting the model |
| `PreToolUse` | `tool_name`, `tool_input` | Blocks the action before review |
| `PostToolUse` | Tool fields plus `success`, `tool_response` | Reports a warning and preserves the result |
| `Stop` | `success`, `answer` | Reports a warning after the model loop ends |

Each hook needs a `command`. Tool hooks accept an optional glob `matcher` such as `{edit,write}` or `mcp__docs__*`. The default timeout is 10 seconds. Set `timeoutSeconds` from 1 to 120 to change it. A timeout, spawn error or nonzero exit fails the hook and skips later hooks for that event. Successful stdout is ignored. A failing pre-hook's diagnostic may reach the model. Background launch hooks describe starting the job. Abrupt cancellation can skip completion hooks.

## One-shot prompts

```powershell
.\target\release\cat.exe run --agent plan "Where does the app load its settings?"
.\target\release\cat.exe run -c "Which tests cover that behavior?"
.\target\release\cat.exe run --no-save -f src/main.rs "Review this file"
git diff | .\target\release\cat.exe run "Review this diff"
```

`run` sends the answer to stdout and progress to stderr. It appends piped input to the prompt. Redirected stdin or stderr forces Plan mode so a script cannot approve actions. Repeat `-f` for additional project-relative text files. Global options such as `--provider` and `--model` work with `run` too.

## Data and permissions

- Prompts, project instructions, selected files, and tool results go to your configured endpoint. Only use a server you trust with that content.
- Provider keys come from environment variables or `/connect`. Keys entered in the TUI are saved as plaintext JSON in `auth.json` in the app data directory under `cat` (override the directory with `CAT_DATA_DIR`) and are reused on later launches. Environment variables take precedence over stored keys. On Unix, `auth.json` is written with owner-only (`0600`) permissions. Each stored entry is bound to its provider and API base URL, so a custom endpoint's key is not sent to a different server. Saved keys are not written into sessions or passed to approved shell commands. Delete `auth.json` or use environment variables if you do not want keys stored on disk.
- The file tools reject absolute paths, parent traversal, links, Git metadata, and common secret files such as `.env` and private keys. They handle UTF-8 files up to 2 MiB and limit individual results to about 32 KiB. A read can be continued with a zero-based line offset.
- The app requires a fresh read before overwriting a file. It checks the contents again after review. Stopping a turn leaves already approved changes in place.
- Approved commands run in the project with your account's permissions, including access outside the project. The shell is PowerShell on Windows and `/bin/sh` on Unix. Check the entire command before accepting.
- The local SQLite database is unencrypted. Each new chat retains its full first prompt as its name, plus the latest 50 completed turns of prompts, replies and tool summaries. Model requests include up to 96 KiB of recent prompt and reply text in complete turns. If the newest turn alone exceeds this budget, the app warns that the request has no prior messages.
- The selected color theme is stored in `settings.json` in the same app data directory. It contains no credentials; delete the file to return to the default theme.

## Verify

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The tests use temporary projects, Ratatui's test backend, and a loopback HTTP server. They need no provider account. To also exercise a locally installed browser against a test page, run `cargo test --locked browse_local_app -- --ignored`.

Run `cargo test --locked live_web_search -- --ignored` to send a sample Rust documentation query to Exa and check the returned links.

## CI and releases

The [GitHub Actions workflow](.github/workflows/ci.yml) checks formatting on Linux and runs Clippy and the full test suite on Linux x86-64, Windows x86-64 and macOS arm64 for every branch push and pull request.

To try a release build without publishing, select **Actions → CI and release → Run workflow**. Download the three artifacts from the completed run. Each contains a platform archive with the executable, README and license.

To publish, commit the intended package version in `Cargo.toml` and the updated `Cargo.lock`. Push a matching `vMAJOR.MINOR.PATCH` tag on that commit. This example publishes version `0.1.1`.

```sh
git tag v0.1.1
git push origin v0.1.1
```

The tag run checks each executable's version and waits for every platform to pass before publishing the archives and `SHA256SUMS` to GitHub Releases. A branch push never publishes a release.

Derived from OpenCode under the [MIT license](LICENSE).
