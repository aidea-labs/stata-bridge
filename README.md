# Stata Bridge

A native Rust bridge for Stata.

## Quick Start

### Installation

**macOS and Linux**

```bash
curl -LsSf https://github.com/aidea-labs/stata-bridge/releases/latest/download/stata-bridge-installer.sh | sh
```

**With Cargo**

```bash
cargo install stata-bridge --locked
```

### Usage
For AI Agent, you can send this message to your agent (suggested):
```text
Please help me install and use the latest version of `stata-bridge` with mcp-server format for yourself from "https://github.com/aidea-labs/stata-bridge".
```

Or connect your AI client manually.
Run `stata-cli --version` to check that you have Stata Bridge 1.0.0 or later.

**OpenAI Codex**

```bash
codex mcp add stata-mcp -- stata-cli mcp-server
```

This command configures Codex. [ChatGPT on the web](https://help.openai.com/en/articles/12584461-developer-mode-and-mcp-apps-in-chatgpt-beta) requires a remote MCP connection.

**Claude Code**

```bash
claude mcp add --scope user stata-mcp -- stata-cli mcp-server
```

**DeepSeek Harness**

1. Open **Plugins → Connectors → Add MCP server**. If the Connectors tab is missing, enable **Connectors** under **Experimental plugins**.
2. Enter `stata-mcp` as the name and select **Local command**.
3. Set **Launch command** to the full path printed by `command -v stata-cli`. Add `mcp-server` as the only argument.
4. Click **Save** and make sure the server is enabled. Open its settings and click **Test connection**.

To verify the setup, start a new chat and ask your agent to run `display 2 + 2` using Stata. It should return `4`.

### Isolated configuration and history

Set `STATA_BRIDGE_CONFIG_PATH` to the configuration file to read and write.
`STATA_APP_PATH` still takes precedence when choosing which Stata to run.
Set `STATA_BRIDGE_DATA_PATH` to a directory to store history and captured graphs
in `.stata-bridge/worker.db` under that directory. Both MCP entry points
(`stata-mcp` and `stata-cli mcp-server`) use the same override as `stata-cli run`.
`stata-cli run --db-path` prints the resolved database path without opening it.
Relative paths are resolved from the process's working directory. Empty or
unset overrides use each entry point's existing defaults.

### Live output on Windows

On Windows x64, live output is enabled for the verified StataNow/MP 19.5 library
build 521.19.5.048. Bridge checks the exact loaded library before enabling it.
Other builds use buffered output. Windows Stata uses its default output buffer,
so bursts that fill it between reads can lose text without a truncation alert.

## License

[AGPL-3.0 LICENSE](LICENSE)
