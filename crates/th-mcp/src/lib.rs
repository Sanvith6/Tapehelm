//! `th-mcp`: Safe stdio JSON-RPC 2.0 MCP server for Tapehelm.

pub mod configs;
pub mod server;

pub use configs::render_mcp_configs;
pub use server::{McpError, McpServer};
