# Tapehelm — AI Agent Setup Prompt

Copy and paste this prompt into **Google Antigravity**, **Claude Code**, **Cursor**, **Codex**, or **Gemini CLI** to enable the fail-closed Tapehelm AI-Agent Firewall, local stdio MCP server, and 5-level L2 paper sandbox:

---

Set up **Tapehelm** as my local safety firewall and paper-trading sandbox for Zerodha `kite-cli`. Follow these steps carefully and ask for confirmation before modifying my user config files:

1. **Check or install `tapehelm` (SHA-256 verified, HTTPS-only):**
   - Run `tapehelm --version`.
   - If not installed:
     - **Windows (PowerShell):** `irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex`
     - **macOS / Linux:** `curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh`

2. **Preview and install the deterministic `PreToolUse` safety hook:**
   - First preview cleanly: `tapehelm agent install --client antigravity --dry-run` (for Google Antigravity: workspace `.agents/hooks.json` + global `~/.gemini/config/mcp_config.json`, add `--workspace-mcp` to also write `.agents/mcp_config.json`) or `--client claude` / `--client cursor` / `--client codex` / `--client all`.
   - Show me the exact diff, then run the install command after I confirm.
   - This hook blocks any direct `kite --confirm`, mutating `kite` orders/GTT/MF/logout commands, and reads of `kite/config.json` or `KITE_ACCESS_TOKEN`/`KITE_API_SECRET` while leaving all read-only `kite` commands untouched.

3. **Register the local stdio MCP server:**
   - For Google Antigravity, `tapehelm agent install --client antigravity` automatically merges `tapehelm` (`["mcp", "serve", "--mode", "paper-only"]`) into global `~/.gemini/config/mcp_config.json`. For other clients, run `tapehelm mcp config` and add the `tapehelm` entry (`tapehelm mcp serve --mode paper-only`) to my MCP client configuration.

4. **Verify end-to-end safety (must pass before trading research):**
   - Run `tapehelm doctor` to verify broker CLI status without touching credentials.
   - Run the built-in 4-check zero-side-effect self-proof and confirm exit code `0` (`PASS` on all 4 checks):
     `tapehelm guard test`
   - Remember: ALWAYS route any order tests through `tapehelm kite ...` or `tapehelm mcp` paper tools (`paper_place_order`), NEVER live `kite --confirm`, and NEVER read `kite/config.json` or `KITE_ACCESS_TOKEN`.
