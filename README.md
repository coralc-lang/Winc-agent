# Winc Agent

Winc Agent is a native AI coding-agent plugin for [Winc](https://winc.si). It runs as a Winc code plugin process and renders its chat and settings directly inside Winc's native panel UI.

## Features

- **Native Agent panel** in Winc with chat history, streaming responses, editable composer while the agent works, and auto-scroll that respects manual scrolling.
- **Multiple saved chats**: create, switch, and delete conversations from the top-bar chat list; optional per-workspace `.wincagent/history.json` storage for Git-tracked history.
- **Many providers**: OpenAI, Anthropic, Google Gemini, DeepSeek, OpenRouter, Groq, Mistral, xAI, Together AI, Fireworks AI, Z.ai (GLM API and Coding Plan), Ollama, LM Studio, and a generic custom OpenAI-compatible endpoint.
- **Custom providers**: add named OpenAI-compatible, Anthropic, or Gemini endpoints from Settings, including local models; optional default model fallback when `/models` is unavailable.
- **Live model lists**: selecting a provider loads models from its API. Keys are user supplied and stored separately from Winc's config.
- **Agent tools**: read files, list folders, search text, write/replace files, run shell commands in the workspace, and maintain a per-chat todo list that is saved in the chat JSON. File snippets in chat use syntax highlighting when the language is supported.
- **Configurable iteration limit**: set tool rounds from 1–500 in Agent Settings; the agent asks to Continue instead of stopping abruptly, even in YOLO mode.
- **Permission controls**: approval cards for edits and commands, plus bottom-panel permission modes: Default, Auto-approve edits, Auto-approve commands, and Allow all (YOLO). Settings and permission mode remain usable while the agent is running.
- **Diffs and review**: inline diff cards with per-file and per-hunk Accept/Reject, native Winc diff tabs, and rollback of rejected hunks to the original file output.
- **Thinking detail**: responses that expose reasoning have a clickable `Thinking` card; `/thinking` opens a subpanel with the latest reasoning, and `/thinking_level` still sets reasoning effort.
- **Live todo view**: `/todos` opens a subpanel that can be refreshed while the agent is working, and the compact inline todo card expands to a list.
- **Copy as Markdown**: every assistant response has a `Copy as Markdown` button that puts the original response text on the clipboard.
- **Structured compiler output**: JSON diagnostics/hover results from compiler or language-server tools render as native severity cards, Markdown details, and related-location tables instead of raw text.
- **Panel font size**: set the Agent panel text size from 9–24px in Settings.
- **Usage display**: input/output token totals and current context size in the footer, with `/usage` for details.
- **Compaction**: `/compact` or automatic compaction by message interval and/or context-token threshold. The model writes a JSON summary containing tasks, repository overview, decisions, files, context, next steps, and open questions. Compacted context is reused in later turns.
- **Slash commands**: typing `/` shows filtering, clickable suggestions. Commands include `/help`, `/compact`, `/model`, `/provider`, `/thinking`, `/thinking_level`, `/permissions`, `/yolo`, `/sessions`, `/session`, `/new`, `/delete`, `/usage`, `/todos`, `/history`, and `/settings`.
- **Provider correctness**: Gemini tool-call history preserves exact response parts including `thoughtSignature`; OpenAI-compatible and Anthropic use their native tool-call formats.
- **Open JSON files**: History and compaction JSON buttons open their files in Winc using the declared file permission.

## Requirements

- Winc with code-plugin support. As of this writing, code plugins are in Winc nightly/dev and not yet in stable `0.3.1030`. A future stable release will make this plugin installable from the normal Winc registry/package.
- `curl` on `PATH` for model provider requests.
- A supported desktop platform for the bundled plugin binary. This repository currently ships a Linux x86_64 binary at `bin/winc-agent`.

## Installation

### Normal Winc plugin install

Open **Settings > Plugins > Add Plugin** in Winc and select this folder, a Git repository URL, or the packaged ZIP.

```bash
cargo build --release
cp target/release/winc-agent bin/winc-agent
winc plugin pack . -o dist/cerie.winc-agent-0.1.0.zip
```

Then choose `dist/cerie.winc-agent-0.1.0.zip` in **Add Plugin** and approve the declared permissions. Restart Winc if prompted.

`install-local.sh` is only a development helper; normal installation should use Winc's Add Plugin flow.

### Quick local install during development

```bash
./install-local.sh
```

This installs into `~/.config/winc/plugins/cerie.winc-agent` and records the plugin approval in Winc's state. It is not the recommended distribution method.

## Usage

Open the Agent panel from the status-bar sparkle icon, with `Ctrl+Alt+A`, or from the command palette (`page:cerie.winc-agent.agent`). Open Agent Settings from the gear button in the Agent header, the status-bar settings icon, or `Ctrl+Alt+Shift+A`.

1. Open Agent Settings and choose a provider.
2. Enter your API key and press **Save key** or **Load models**.
3. Choose a model in the model selector.
4. Chat normally, or type `/` to see commands.

The composer stays editable while the agent is working so you can draft your next message.

## Compaction

Compaction saves a separate JSON file:

```json
{
  "summary": "...",
  "repo_overview": "...",
  "todos": [{"id": "t1", "text": "...", "status": "done"}],
  "tasks": [{ "title": "...", "status": "done", "details": "..." }],
  "decisions": ["..."],
  "files": ["..."],
  "important_context": ["..."],
  "next_steps": ["..."],
  "open_questions": ["..."]
}
```

Compaction files are written to local app data by default, or to `<project>/.wincagent/compaction.json` when History storage is set to **Workspace (.wincagent)**. The latest compacted JSON is injected into future model turns while the full chat remains viewable and saved.

## History and storage

- Default history: `~/.local/share/winc-agent/history/<workspace>-<hash>.json`
- Workspace history option: `<project>/.wincagent/history.json`
- Each saved chat is a session containing raw JSON messages, todos, and optional compacted context.
- Settings displays the active history/compaction paths and has buttons to open the JSON files.
- API keys and provider config live in `~/.config/winc-agent/config.json` with private permissions.

## Security

- File writes, replacements, and shell commands require approval unless the user explicitly enables the corresponding auto-approve mode or YOLO mode.
- Permission modes are persisted in the plugin config and shown in the chat footer.
- Tool paths are confined to the workspace; paths outside the workspace are rejected.
- Shell commands run non-interactively with a timeout and output limits.
- Winc's plugin process permissions and code-plugin activation approval are declared in `plugin.json`.

## Provider details

- **OpenAI-compatible**: `/chat/completions` with tool calls and `reasoning_effort` when thinking is set.
- **Anthropic**: `/messages` with `tool_use`/`tool_result` blocks and `output_config.effort`.
- **Google Gemini**: `generateContent` with exact response-part preservation for `thoughtSignature` and function calls.
- **Z.ai / GLM**: standard API at `https://api.z.ai/api/paas/v4` and Coding Plan endpoint at `https://api.z.ai/api/coding/paas/v4`; includes built-in GLM model fallback if `/models` is unavailable.
- **Custom providers**: add any name, base URL, and protocol in Settings. Custom providers are stored in config and listed alongside built-ins.

## Development

```bash
cargo fmt
cargo build --release
python3 tests/protocol_test.py
winc plugin check .
```

`tests/protocol_test.py` runs the plugin against a mock OpenAI-compatible provider and verifies protocol framing, provider/model selection, streaming tools, permission approval/denial, native diff requests, auto-scroll, YOLO/auto-approve behavior, slash recommendations, persisted sessions, token usage, and JSON compaction.

## Publishing

Winc Registry v1 currently accepts declarative plugins only. Code-plugin registry support is expected to arrive with a newer official Winc release; when it does, this repository is ready to register, with platform binaries declared under `main.binaries` for release ZIPs. Until then, users can install from this folder, a Git URL, or the packed ZIP.

## License

MIT
