//! Ready-to-paste MCP client configuration snippets for Claude Code, Cursor, and Codex.

use serde_json::{json, Value};

/// Renders MCP configuration snippets pointing at `binary_path`.
#[must_use]
pub fn render_mcp_configs(binary_path: &str) -> Value {
    let args = json!(["mcp", "serve", "--mode", "paper-only"]);
    json!({
        "claude_code": {
            "mcpServers": {
                "tapehelm": {
                    "command": binary_path,
                    "args": args
                }
            }
        },
        "cursor": {
            "mcpServers": {
                "tapehelm": {
                    "command": binary_path,
                    "args": ["mcp", "serve", "--mode", "paper-only"]
                }
            }
        },
        "codex": format!(
            "[mcp_servers.tapehelm]\ncommand = \"{binary_path}\"\nargs = [\"mcp\", \"serve\", \"--mode\", \"paper-only\"]\n"
        )
    })
}
