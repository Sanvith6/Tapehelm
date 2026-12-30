export interface HealthResponse {
  kite_ok: boolean;
  kite_version: string;
  authenticated: boolean;
  kite_session_status?: 'active' | 'expired' | 'mock';
  user_id: string | null;
  session_nudge: string | null;
  mode: string;
  guard_mode?: 'readonly' | 'paper' | 'approve';
  max_order_value_paise?: number | null;
  approval_ttl_secs?: number;
  expires_at_epoch_ms?: number | null;
  remaining_secs?: number | null;
  shield_enabled?: boolean;
  demo_replay?: boolean;
  kill_switch_tripped: boolean;
  wal_seq: number;
  warehouse_stats: {
    tick_files: number;
    candle_files: number;
    options_files: number;
    total_bytes: number;
  };
}

export interface KiteHoldingSummary {
  symbol: string;
  exchange: string;
  total_qty: number;
  cnc_qty: number;
  mtf_qty: number;
  avg_paise: number;
  ltp_paise: number;
  pnl_paise: number;
}

export interface KiteAccountResponse {
  authenticated: boolean;
  demo_replay: boolean;
  fetched_at_utc_ms: number;
  stale: boolean;
  error: string | null;
  available_margin_paise: number;
  used_margin_paise: number;
  holdings_count: number;
  holdings_invested_paise: number;
  holdings_current_paise: number;
  holdings_pnl_paise: number;
  open_orders_count: number;
  top_holdings: KiteHoldingSummary[];
}

export interface DepthLevel {
  price: number;
  quantity: number;
  orders: number;
}

export interface L2Tick {
  instrument_token: number;
  ts_ns: number;
  last_price: number;
  last_qty: number;
  volume: number;
  oi: number;
  bids: DepthLevel[];
  asks: DepthLevel[];
}

export interface PaperPosition {
  instrument_token: number;
  symbol: string;
  qty: number;
  avg_entry_price_e4: number;
  thesis_note?: string | null;
}

export interface MarketSearchResult {
  instrument_token: number;
  exchange: string;
  symbol: string;
  display: string;
}

export interface OpenPaperOrder {
  order_id: string;
  client_order_id: string;
  symbol: string;
  exchange: string;
  instrument_token: number;
  side: string;
  order_type: string;
  product: string;
  qty: number;
  remaining_qty: number;
  limit_price_e4: number | null;
  trigger_price_e4: number | null;
  trailing_offset_e4: number | null;
  trail_anchor_e4: number | null;
  note?: string | null;
  created_ts_ns: number;
}

export interface PaperFill {
  client_order_id: string;
  symbol: string;
  side: string;
  filled_qty: number;
  remaining_qty: number;
  avg_fill_price_e4: number;
  slippage_raw: number;
  fees_paise: number;
  brokerage_paise: number;
  stt_paise: number;
  exchange_txn_paise: number;
  sebi_paise: number;
  stamp_duty_paise: number;
  gst_paise: number;
  note?: string | null;
}

export interface TokenSymbolInfo {
  exchange: string;
  symbol: string;
  display: string;
}

export interface PaperResponse {
  demo_replay?: boolean;
  kill_switch_tripped?: boolean;
  kill_switch_reason?: string | null;
  kill_switch_latched_at_ms?: number | null;
  ticks: L2Tick[];
  symbol_tokens: Record<string, number>;
  token_to_symbol?: Record<string, TokenSymbolInfo>;
  cash_paise: number;
  realized_pnl_paise: number;
  unrealized_mtm_paise: number;
  fees_paid_paise: number;
  equity_paise: number;
  positions: PaperPosition[];
  open_orders: OpenPaperOrder[];
  recent_fills: PaperFill[];
}

export interface RiskEvent {
  ts_ns: number;
  client_order_id: string;
  symbol: string;
  verdict: 'ALLOWED' | 'BLOCKED';
  rule: string | null;
  reason: string | null;
  latency_ns: number;
  source?: string;
}

export interface RiskFeedResponse {
  kill_switch_tripped: boolean;
  kill_switch_reason?: string | null;
  kill_switch_latched_at_ms?: number | null;
  p50_ns: number;
  p95_ns: number;
  p99_ns: number;
  events: RiskEvent[];
}

export interface Greeks {
  iv_bps: number;
  delta_e4: number;
  gamma_e6: number;
  theta_e4: number;
  vega_e4: number;
}

export interface GexRow {
  strike: number;
  expiry: string;
  call_oi: number;
  put_oi: number;
  call_price: number;
  put_price: number;
  call_greeks: Greeks;
  put_greeks: Greeks;
  call_gex_inr: number;
  put_gex_inr: number;
  net_gex_inr: number;
}

export interface GexResponse {
  underlying: string;
  spot_price: number;
  expiry: string;
  lot_size: number;
  total_net_gex_inr: number;
  gamma_flip_price: number | null;
  top_call_wall: [number, number] | null;
  top_put_wall: [number, number] | null;
  /** True when served from the deterministic offline `--demo-replay` synthetic chain. */
  is_synthetic?: boolean;
  rows: GexRow[];
}

export interface AuditRoundTrip {
  symbol: string;
  entry_date: string;
  side?: string;
  qty?: number;
  entry_ts_secs: number;
  exit_ts_secs?: number;
  entry_minute_of_day: number;
  entry_hour?: number;
  entry_price?: number;
  exit_price?: number;
  gross_pnl_paise?: number;
  fees_paise?: number;
  net_pnl_paise: number;
  is_revenge: boolean;
  is_size_up: boolean;
}

export interface AuditReport {
  is_sample?: boolean;
  total_fills: number;
  broker_format?: string | null;
  round_trip_count: number;
  open_lots_remaining?: number;
  max_daily_loss_paise?: number;
  gross_pnl_paise: number;
  total_fees_paise: number;
  fee_drag_bps: number;
  net_pnl_paise: number;
  win_rate_bps: number;
  profit_factor_x100: number;
  max_drawdown_paise: number;
  revenge_trades: number;
  size_up_trades: number;
  hourly_buckets: { hour: number; trades: number; net_pnl_paise: number; expectancy_paise: number }[];
  counterfactuals: {
    rule: string;
    threshold: string;
    actual_net_pnl_paise: number;
    simulated_net_pnl_paise: number;
    delta_paise: number;
    kept_trades: number;
    skipped_trades: number;
  }[];
  round_trips: AuditRoundTrip[];
}

export interface PendingApprovalItem {
  id: string;
  code: string | null;
  argv: string[];
  command_family: string;
  payload_sha256: string;
  symbol: string | null;
  side: string | null;
  quantity: number | null;
  estimated_value_paise: number | null;
  status:
    | 'pending'
    | 'approved'
    | 'rejected'
    | 'expired'
    | 'consumed'
    | 'executed'
    | 'execution_failed';
  created_at_epoch_ms: number;
  expires_at_epoch_ms: number;
  remaining_ttl_secs: number;
  decided_at_epoch_ms: number | null;
  decided_by: string | null;
  reject_reason: string | null;
  consumed: boolean;
  exit_code: number | null;
}

export interface ApprovalsResponse {
  approvals: PendingApprovalItem[];
}

export type WorkspaceTab = 'l2' | 'gex' | 'risk' | 'audit';
export type UiOrderType = 'MARKET' | 'LIMIT' | 'SL' | 'SL-M' | 'TRAILING_SL';
