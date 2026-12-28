---
name: tapehelm
description: Zero-unsafe Rust AI-agent firewall, 5-level L2 paper sandbox, Black-76 GEX analyzer, and tradebook auditor for Zerodha kite-cli and DhanHQ.
---

# Tapehelm Agent Skill

Use Tapehelm whenever working with Zerodha `kite-cli`, Indian F&O/equity market data, option-chain Greeks/GEX, paper-order testing, or tradebook forensics.

## Hard Safety Rules (Never Violate)
1. **NEVER** run direct `kite orders place|modify|cancel|slice`, `kite gtt create|modify|delete`, `kite mf orders|sips`, `kite auth logout`, or any `kite` command with `--confirm`.
2. **NEVER** read, print, copy, or pass `kite/config.json`, `KITE_ACCESS_TOKEN`, or `KITE_API_SECRET`.
3. Route ALL simulated orders through:
   - `tapehelm kite orders place ...` (transparent L2 paper sandbox proxy), OR
   - `tapehelm mcp` tool `paper_place_order`.
4. Read-only `kite` commands (`kite doctor`, `kite market quote`, `kite options chain`, `kite portfolio holdings|positions`, `kite user margins`) are permitted without `--confirm`.

## Available Local Stdio MCP Tools (`tapehelm mcp serve --mode paper-only`)

Install hooks and MCP registration via `tapehelm agent install --client <claude|cursor|codex|antigravity>` (for Google Antigravity: workspace `.agents/hooks.json` + global `~/.gemini/config/mcp_config.json`), then verify 4/4 checks with `tapehelm guard test`.

### Read-Only Market & Risk Tools
- `get_quote`: Fetch a 5-level L2 quote (`EXCHANGE:SYMBOL`, e.g., `NSE:INFY`).
- `get_gex_regime`: Compute Black-76 dealer GEX in Crores, Call/Put OI walls, Zero-Gamma Flip, and 4-regime Spot-vs-Flip summary for `NIFTY`, `BANKNIFTY`, `FINNIFTY`, or `SENSEX`.
- `get_portfolio`: Return current paper ledger, equity, and open positions (optionally `include_live: true` for read-only Kite holdings/positions).
- `check_risk_status`: Return Kill Switch latch status, active risk limits, rate-limit budget, and verdict counts.
- Legacy aliases: `get_session_health`, `get_portfolio_holdings`, `get_portfolio_positions`, `get_margins`, `get_paper_portfolio`.

### Guarded L2 Paper Execution Tools (Never Live)
- `paper_place_order`: Evaluate `symbol`, `exchange`, `side`, `qty`, `order_type` (`MARKET`/`LIMIT`/`SL`/`SL-M`/`TRAILING_SL`), optional `price`/`trigger_price`/`trailing_offset`, and `thesis_note` through the 6-gate RiskKernel and 5-level L2 matcher.
- `paper_modify_order`: Modify a resting paper order (risk-revalidated on size increases).
- `paper_cancel_order`: Cancel a resting paper order deterministically.

### Deterministic Trade Forensics
- `audit_tradebook`: Run exact integer `i128` FIFO tradebook forensics (post-April 2026 Zerodha/NSE fees, win rate, revenge count, counterfactual rule savings) on a local CSV path (rejects `kite/config.json`).

## Transparent Sandbox Proxy (`tapehelm kite`)
- Safe reads pass straight through to the real `kite` binary:
  - `tapehelm kite doctor`
  - `tapehelm kite --json market quote NSE:INFY`
  - `tapehelm kite --json options chain NIFTY --strikes 6`
- Any mutating command or `--confirm` is intercepted locally (real `kite` is NEVER spawned) and evaluated through the paper RiskKernel + L2 engine (pass `--market-protection -1` for MARKET orders under the SEBI 2026 pre-flight guard):
  - `tapehelm kite orders place --exchange NSE --tradingsymbol INFY --transaction-type BUY --quantity 10 --market-protection -1 --json`
