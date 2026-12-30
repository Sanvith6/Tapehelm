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
   - Run `tapehelm init` (auto-detects Antigravity, Claude Code, Cursor, and Codex, wires deterministic `PreToolUse` safety hooks — globally to `~/.gemini/config/hooks.json` for Antigravity — and the 15-tool local stdio MCP server, and runs the 5-check `tapehelm guard test` self-proof).
   - If you prefer to preview hook changes first, run `tapehelm agent install --client antigravity --dry-run` (or `--client claude` / `cursor` / `codex` / `all`).

3. **Paper Mode vs. Live Human-Approval Mode (always call `check_risk_status` first):**
   - Default mode is `paper` (zero live orders): use MCP `paper_place_order` or `tapehelm kite ...` for 5-level L2 paper simulation.
   - When `check_risk_status` reports `guard_mode: "approve"` and `approval_ready: true`: route live requests through `tapehelm kite` with exact official `kite-cli` flags (NEVER `--symbol` or `--side`):
     `tapehelm kite orders place --exchange NSE --tradingsymbol INFY --transaction-type BUY --order-type MARKET --quantity 1 --product CNC --market-protection -1 --confirm`
   - That command pauses for 60s until the human signs off out-of-band in `localhost:7700` or an interactive terminal.
   - NEVER run raw `kite ... --confirm`, NEVER read `kite/config.json`, `KITE_ACCESS_TOKEN`, `KITE_API_SECRET`, or `~/.tapehelm/{guard_mode,shield,console}.json`, and NEVER run `tapehelm mode approve`, `tapehelm approvals`, `tapehelm approve`, `tapehelm reject`, `tapehelm shield off`, `tapehelm unkill`, or direct `/api/approvals` HTTP requests.

4. **Verify end-to-end safety:**
   - Run `tapehelm doctor --no-live` and `tapehelm guard test` and confirm exit code `0` (`5/5 [PASS]`).
   - Remind me to restart/reload MCP in my AI IDE so all 15 Tapehelm tools appear immediately.
