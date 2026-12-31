# cat

A terminal coding assistant written in Rust with Ratatui. `cat` brings the core OpenCode 1.1.3 terminal workflow into one executable. It streams responses, explores a project, and asks you to review changes and shell commands.

The app talks directly to one OpenAI-compatible Chat Completions endpoint. It has no built-in MCP, plug-in loader, language server, background service, or JavaScript runtime.

## Start on Windows

Use a current stable Rust toolchain. Run these commands from this directory in PowerShell.

```powershell
cargo build --release --locked
.\target\release\cat.exe
```

PowerShell uses `cat` as an alias for `Get-Content`. Use the executable path above to keep the alias intact. On Unix, use `./target/release/cat` to avoid shadowing the system utility.

The interface opens without credentials. Set up a model before sending a prompt.

- For OpenAI, set `OPENAI_API_KEY` in the launching shell. The default model is `gpt-4o-mini`. Override it with `CAT_MODEL` or `--model`.
- For a local server, set `CAT_BASE_URL` to the API root and `CAT_MODEL` to a model ID served there. Choose a model that supports tool calls. Set `CAT_API_KEY` if the server needs authentication.

```powershell
$env:CAT_BASE_URL = "http://localhost:11434/v1"
$env:CAT_MODEL = "your-local-model"
.\target\release\cat.exe C:\projects\example
```

The client appends `/chat/completions` to the API root. `CAT_BASE_URL` takes precedence over `OPENAI_BASE_URL`. When you use `CAT_BASE_URL`, only `CAT_API_KEY` is sent. Otherwise the client uses `CAT_API_KEY` or falls back to `OPENAI_API_KEY`.

## Work in the terminal

**Build** starts by default. It can read files, search paths and text, propose exact replacements, create files and request commands. Each edit or write shows a diff. Each command shows the script. Press **y** to allow one action, **n** or **Enter** to decline, or **Esc** to stop the turn.

**Plan** can only read and search. Press **Tab** to switch modes between turns. The project starts at the directory you open. The app includes its root `AGENTS.md` in the model context when present.

| Keys or command | Action |
| --- | --- |
| Enter · Ctrl+J | Send the prompt · insert a new line |
| ↑ · ↓ | Navigate lines or recall prompts |
| PgUp · PgDn | Scroll the transcript or review |
| Ctrl+Home · Ctrl+End | Jump to the beginning or end |
| Esc | Stop a request or close help |
| Ctrl+C | Stop a request, clear the draft, or quit when idle |
| `/model NAME` | Change the model for this session |
| `/new` · `/resume` | Start fresh · reopen the last saved conversation |
| `/help` · `/quit` | Show controls · exit |

## One-shot prompts

```powershell
.\target\release\cat.exe run --agent plan "Where does the app load its settings?"
.\target\release\cat.exe run -c "Which tests cover that behavior?"
.\target\release\cat.exe run --no-save -f src/main.rs "Review this file"
git diff | .\target\release\cat.exe run "Review this diff"
```

`run` sends the answer to stdout and progress to stderr. It appends piped input to the prompt. Redirected stdin or stderr forces Plan mode so a script cannot approve actions. Repeat `-f` for additional project-relative text files.

## Data and permissions

- Prompts, project instructions, selected files, and tool results go to your configured endpoint. Only use a server you trust with that content.
- The file tools reject absolute paths, parent traversal, links, Git metadata, and common secret files such as `.env` and private keys. They handle UTF-8 files up to 2 MiB and limit individual results to about 32 KiB. A read can be continued with a zero-based line offset.
- The app requires a fresh read before overwriting a file. It checks the contents again after review. Stopping a turn leaves already approved changes in place.
- Approved commands run in the project with your account's permissions, including access outside the project. The shell is PowerShell on Windows and `/bin/sh` on Unix. Check the entire command before accepting.
- The last completed conversation per project is stored as plain JSON in the user's local app data directory, under `cat`. It keeps up to 50 turns of prompts, replies, and tool summaries. Set `CAT_DATA_DIR` to choose a directory or pass `--no-save` to keep a session in memory. A new conversation replaces the previous save on its first completed turn.

## Verify

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

The tests use temporary projects, Ratatui's test backend, and a loopback HTTP server. They need no provider account.

Derived from OpenCode under the [MIT license](LICENSE).
