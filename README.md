# cat

A terminal coding assistant written in Rust with Ratatui. `cat` brings the core OpenCode 1.1.3 terminal workflow into one executable. It streams responses, explores a project, and asks you to review changes and shell commands.

The app talks directly to one OpenAI-compatible Chat Completions endpoint, with presets for OpenAI, Gemini, OpenRouter, or a custom local server. It has no built-in MCP, plug-in loader, language server, background service, or JavaScript runtime.

## Start on Windows

Use a current stable Rust toolchain. Run these commands from this directory in PowerShell.

```powershell
cargo build --release --locked
.\target\release\cat.exe
```

PowerShell uses `cat` as an alias for `Get-Content`. Use the executable path above to keep the alias intact. On Unix, use `./target/release/cat` to avoid shadowing the system utility.

The interface opens without credentials. Set up a provider and model before sending a prompt. In the TUI, type `/` to pick a command, `/provider` to switch services, `/connect` to save a key for the current provider, and `/model` to choose a model. Choosing a provider that has no key opens a Connect dialog where you can paste the key; `/connect` reopens it for the current provider. After you save a key or switch to a provider with no model chosen yet, the model picker opens and loads that provider's `/models` list. Type to filter, use ↑/↓ to scroll, Enter to select, or Esc to keep the current model. Models are sorted with the current model first, then tool-capable models alphabetically, then models marked `no tools`. The list is cached for the session and reloaded when you change the key. `/model NAME` still sets a model directly. Keys entered with `/connect` are saved in `auth.json` and reused on later launches; environment variables take precedence over stored keys.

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

The client appends `/chat/completions` and `/models` to the API root. `CAT_BASE_URL` takes precedence over `OPENAI_BASE_URL`. A provider selection binds its credentials and API root together: custom roots only receive `CAT_API_KEY`, never another provider's key. Otherwise OpenAI uses `CAT_API_KEY` or falls back to `OPENAI_API_KEY` when no `CAT_BASE_URL` is set.

## Work in the terminal

**Build** starts by default. It can read files, search paths and text, propose exact replacements, create files and request commands. Each edit or write shows a diff. Each command shows the script. Press **y** to allow one action, **n** or **Enter** to decline, or **Esc** to stop the turn.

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
| `/new` · `/resume` | Start fresh · reopen the last saved conversation |
| `/help` · `/quit` | Show controls · exit |

`/theme` opens a picker of built-in themes; `/theme NAME` sets one directly, for example `/theme nord`. Choose `--theme NAME` at launch or set `CAT_THEME` to override the saved theme. Built-in themes are `opencode` (default), `tokyo-night`, `catppuccin`, `gruvbox`, `nord`, `dracula`, `one-dark`, `solarized-dark`, `monokai`, `github-dark`, `solarized-light`, and `github-light`. The selected theme is saved in `settings.json` in the app data directory.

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
- The last completed conversation per project is stored as plain JSON in the user's local app data directory, under `cat`. It keeps up to 50 turns of prompts, replies, and tool summaries. Each request includes up to 96 KiB of recent prompt and reply text in complete turns. If the newest turn alone exceeds this budget, the app warns that the request has no prior messages. Set `CAT_DATA_DIR` to choose a directory or pass `--no-save` to keep a session in memory. A new conversation replaces the previous save on its first completed turn.
- The selected color theme is stored in `settings.json` in the same app data directory. It contains no credentials; delete the file to return to the default theme.

## Verify

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The tests use temporary projects, Ratatui's test backend, and a loopback HTTP server. They need no provider account.

Derived from OpenCode under the [MIT license](LICENSE).
