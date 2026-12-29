# Tapehelm — AI Agent Setup Prompt (`v0.4.0`)

Copy and paste this prompt into **Google Antigravity**, **Claude Code**, **Cursor**, **Codex**, or **Gemini CLI** to enable the fail-closed Tapehelm AI-Agent Firewall, local stdio MCP server, and 5-level L2 paper sandbox:

---

Set up **Tapehelm** as my local safety firewall and paper-trading sandbox for Zerodha `kite-cli`. Follow these steps carefully and ask for confirmation before modifying my user config files:

1. **Check or install `tapehelm` (SHA-256 verified, HTTPS-only):**
   - Run `tapehelm --version`.
   - If not installed:
     - **Windows (PowerShell):** `irm https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.ps1 | iex`
     - **macOS / Linux (POSIX `/bin/sh`):** `curl --proto '=https' --tlsv1.2 -sSf https://raw.githubusercontent.com/Sanvith6/Tapehelm/main/scripts/install.sh | sh`

2. **Run one-command onboarding (`tapehelm init`):**
   - Run `tapehelm init` (auto-detects Antigravity, Claude Code, Cursor, and Codex, wires deterministic `PreToolUse` safety hooks and the 15-tool local stdio MCP server, and runs the 4-check `tapehelm guard test` self-proof).
   - If you prefer to preview hook changes first, run `tapehelm agent install --client antigravity --dry-run` (or `--client claude` / `cursor` / `codex` / `all`).

3. **Respect mode & approval boundaries at all times:**
   - Default mode is `paper` (zero live orders). ALWAYS route order tests through `tapehelm kite ...` or `tapehelm mcp` paper tools (`paper_place_order`), NEVER raw `kite --confirm`.
   - NEVER read `kite/config.json`, `KITE_ACCESS_TOKEN`, `KITE_API_SECRET`, or `~/.tapehelm/{guard_mode,shield,console}.json`.
   - NEVER attempt to run `tapehelm mode approve`, `tapehelm approvals`, `tapehelm approve`, `tapehelm reject`, `tapehelm shield off`, `tapehelm unkill`, or direct `/api/approvals` HTTP requests — human approval decisions belong strictly to the human operator in an interactive terminal or browser console.

4. **Verify end-to-end safety:**
   - Run `tapehelm doctor --no-live` and `tapehelm guard test` and confirm exit code `0` (`5/5 [PASS]`).
   - Remind me to restart/reload MCP in my AI IDE so all 15 Tapehelm tools appear immediately.
