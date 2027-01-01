import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { apiFetch } from '../api';
import type { KiteAccountResponse, OpenPaperOrder, PaperResponse, UiOrderType } from '../types';
import {
  computeDepthMetrics,
  computeIntradayChart,
  estimateNotionalPaise,
  formatE4,
  formatInrPaise,
  formatKillSwitchBanner,
  formatPriceE4Inr,
  groupIndianInteger,
  resolveChartReadout,
  syncSamplesWithTick,
  type SparkSample,
} from './Formatters';
import {
  IconActivity,
  IconEdit,
  IconLayers,
  IconLock,
  IconRefresh,
  IconShield,
  IconShieldAlert,
  IconX,
} from './Icons';

interface L2WorkspaceProps {
  paper: PaperResponse | null;
  kiteAccount: KiteAccountResponse | null;
  kiteSessionStatus?: 'active' | 'expired' | 'mock';
  kiteAccountLoading: boolean;
  onRefreshKiteAccount: () => Promise<void>;
  selectedBookToken: number | null;
  onSelectBookToken: (tok: number) => void;
  priceHistory: Record<string, SparkSample[]>;
  killSwitchTripped: boolean;
  killSwitchReason?: string | null;
  killSwitchLatchedAtMs?: number | null;
  maxDailyLossPaise: number;
  symbol: string;
  setSymbol: (v: string) => void;
  exchange: string;
  setExchange: (v: string) => void;
  side: 'BUY' | 'SELL';
  setSide: (v: 'BUY' | 'SELL') => void;
  orderType: UiOrderType;
  setOrderType: (v: UiOrderType) => void;
  qty: string;
  setQty: (v: string) => void;
  limitPrice: string;
  setLimitPrice: (v: string) => void;
  triggerPrice: string;
  setTriggerPrice: (v: string) => void;
  trailingOffset: string;
  setTrailingOffset: (v: string) => void;
  orderNote: string;
  setOrderNote: (v: string) => void;
  submittingOrder: boolean;
  onSubmitOrder: () => Promise<void>;
  onCancelOrder: (orderId: string) => Promise<void>;
  onModifyOrder: (
    orderId: string,
    patch: { quantity?: number; limit_price?: string; trigger_price?: string },
  ) => Promise<void>;
  onQuickFlattenPosition: (symbol: string, side: 'BUY' | 'SELL', absQty: number) => Promise<void>;
  onPickDepthPrice: (priceStr: string) => void;
  onSubscribeSymbol: (symbol: string) => Promise<void>;
}

type BlotterTab = 'orders' | 'positions' | 'fills';

const ORDER_TYPE_PILLS: { id: UiOrderType; label: string; hint: string }[] = [
  { id: 'MARKET', label: 'Market', hint: 'Immediate L2 depth sweep' },
  { id: 'LIMIT', label: 'Limit', hint: 'Price-bounded resting limit' },
  { id: 'SL', label: 'SL', hint: 'Stop-Loss Limit (trigger + limit)' },
  { id: 'SL-M', label: 'SL-M', hint: 'Stop-Loss Market (trigger sweep)' },
  { id: 'TRAILING_SL', label: 'Trail', hint: 'Dynamic trailing stop offset' },
];

export function L2Workspace(props: L2WorkspaceProps) {
  const { paper } = props;
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [holdingsExpanded, setHoldingsExpanded] = useState(false);
  const [blotterTab, setBlotterTab] = useState<BlotterTab>('orders');
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editQty, setEditQty] = useState('');
  const [editLimit, setEditLimit] = useState('');
  const [editTrigger, setEditTrigger] = useState('');
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState('');
  const [searchResults, setSearchResults] = useState<
    { instrument_token: number; exchange: string; symbol: string; display: string }[]
  >([]);
  const [searching, setSearching] = useState(false);

  useEffect(() => {
    if (!searchOpen) return;
    const trimmed = searchQuery.trim();
    if (!trimmed) {
      setSearchResults([]);
      return;
    }
    const timer = window.setTimeout(() => {
      setSearching(true);
      void apiFetch<{
        results: { instrument_token: number; exchange: string; symbol: string; display: string }[];
      }>(`/api/market/search?q=${encodeURIComponent(trimmed)}`)
        .then((res) => setSearchResults(res.results ?? []))
        .catch(() => setSearchResults([]))
        .finally(() => setSearching(false));
    }, 180);
    return () => window.clearTimeout(timer);
  }, [searchOpen, searchQuery]);

  const availableBooks = useMemo(() => {
    const ticks = paper?.ticks ?? [];
    const revSym = new Map<number, string>();
    for (const [sym, tok] of Object.entries(paper?.symbol_tokens ?? {})) {
      revSym.set(tok, sym);
    }
    return ticks.map((t) => {
      const tok = t.instrument_token;
      const meta = paper?.token_to_symbol?.[String(tok)];
      if (meta) {
        return {
          token: tok,
          symbol: meta.symbol,
          exchange: meta.exchange,
          display: paper?.demo_replay ? meta.symbol : meta.display,
        };
      }
      const fallbackSym = revSym.get(tok);
      if (fallbackSym) {
        const ex =
          fallbackSym.endsWith('CE') || fallbackSym.endsWith('PE') || fallbackSym.endsWith('FUT')
            ? 'NFO'
            : 'NSE';
        return {
          token: tok,
          symbol: fallbackSym,
          exchange: ex,
          display: paper?.demo_replay ? fallbackSym : `${ex}:${fallbackSym}`,
        };
      }
      const raw = String(tok);
      return { token: tok, symbol: raw, exchange: 'NSE', display: raw };
    });
  }, [paper]);

  const activeBook = useMemo(() => {
    if (availableBooks.length === 0) return null;
    if (props.selectedBookToken !== null) {
      const found = availableBooks.find((b) => b.token === props.selectedBookToken);
      if (found) return found;
    }
    return availableBooks[0];
  }, [availableBooks, props.selectedBookToken]);

  const activeSymbol = activeBook?.display ?? props.symbol;

  const activeTick = useMemo(() => {
    const ticks = paper?.ticks ?? [];
    if (ticks.length === 0) return null;
    if (activeBook) {
      return ticks.find((t) => t.instrument_token === activeBook.token) ?? ticks[0];
    }
    return ticks[0];
  }, [paper, activeBook]);

  const activeSamples = activeTick
    ? props.priceHistory[String(activeTick.instrument_token)] ??
      props.priceHistory[activeSymbol] ??
      props.priceHistory[activeBook?.symbol ?? '']
    : props.priceHistory[activeSymbol];
  const syncedSamples = useMemo(() => {
    return syncSamplesWithTick(activeSamples ?? [], activeTick, 120);
  }, [activeSamples, activeTick]);

  const chart = useMemo(() => {
    return computeIntradayChart(syncedSamples, 468, 138);
  }, [syncedSamples]);

  // Clear hover index on symbol/token switch, window blur/scroll, or replay wrap.
  useEffect(() => {
    setHoverIdx(null);
  }, [activeBook?.token, activeSymbol]);

  useEffect(() => {
    const clearHover = () => setHoverIdx(null);
    window.addEventListener('blur', clearHover);
    window.addEventListener('scroll', clearHover, true);
    return () => {
      window.removeEventListener('blur', clearHover);
      window.removeEventListener('scroll', clearHover, true);
    };
  }, []);

  useEffect(() => {
    if (hoverIdx !== null && (!chart || hoverIdx >= chart.points.length)) {
      setHoverIdx(null);
    }
  }, [chart, hoverIdx]);

  const readout = useMemo(() => resolveChartReadout(chart, hoverIdx), [chart, hoverIdx]);
  const liveLtpE4 = chart ? chart.latestLtp : activeTick?.last_price ?? null;
  const legendLtpE4 = readout?.isHovering ? readout.point.price : chart?.latestLtp ?? null;
  const legendVwapE4 = readout?.isHovering ? readout.point.vwap : chart?.latestVwap ?? null;

  const depth = useMemo(() => {
    return computeDepthMetrics(activeTick?.bids ?? [], activeTick?.asks ?? []);
  }, [activeTick]);

  const isLiveMarketClosed = useMemo(() => {
    if (!paper || paper.demo_replay || !activeTick) return false;
    const bidsZero = (activeTick.bids ?? []).every((b) => b.price === 0 && b.quantity === 0);
    const asksZero = (activeTick.asks ?? []).every((a) => a.price === 0 && a.quantity === 0);
    return bidsZero && asksZero;
  }, [paper, activeTick]);

  const markMap = useMemo(() => {
    const m = new Map<number, number>();
    for (const t of paper?.ticks ?? []) {
      m.set(t.instrument_token, t.last_price);
    }
    return m;
  }, [paper]);

  const showLimit = props.orderType === 'LIMIT' || props.orderType === 'SL';
  const showTrigger =
    props.orderType === 'SL' || props.orderType === 'SL-M' || props.orderType === 'TRAILING_SL';
  const showTrailing = props.orderType === 'TRAILING_SL';
  const conditionalFieldCount =
    (showLimit ? 1 : 0) + (showTrigger ? 1 : 0) + (showTrailing ? 1 : 0);

  const parsedQty = Math.max(0, Number.parseInt(props.qty, 10) || 0);
  const refPriceE4 = useMemo(() => {
    if (showLimit && props.limitPrice.trim()) {
      const n = Number.parseFloat(props.limitPrice.trim());
      if (Number.isFinite(n) && n > 0) return Math.round(n * 10000);
    }
    if (props.side === 'BUY' && depth.bestAsk) return depth.bestAsk;
    if (props.side === 'SELL' && depth.bestBid) return depth.bestBid;
    return activeTick?.last_price ?? 0;
  }, [showLimit, props.limitPrice, props.side, depth, activeTick]);

  const estNotionalPaise = estimateNotionalPaise(parsedQty, refPriceE4);

  const totalPnlPaise = (paper?.realized_pnl_paise ?? 0) + (paper?.unrealized_mtm_paise ?? 0);
  const lossUsedPaise = totalPnlPaise < 0 ? Math.abs(totalPnlPaise) : 0;
  const lossCapPaise = Math.max(100, Math.abs(props.maxDailyLossPaise || 300000));
  const lossUtilPct = Math.min(100, Math.round((lossUsedPaise / lossCapPaise) * 100));

  const adjustQty = (delta: number) => {
    const cur = Math.max(0, Number.parseInt(props.qty, 10) || 0);
    props.setQty(String(Math.max(1, cur + delta)));
  };

  const handleTicketSubmit = (e: FormEvent) => {
    e.preventDefault();
    void props.onSubmitOrder();
  };

  const startModify = (o: OpenPaperOrder) => {
    setEditingId(o.order_id);
    setEditQty(String(o.qty));
    setEditLimit(o.limit_price_e4 !== null ? formatE4(o.limit_price_e4) : '');
    setEditTrigger(o.trigger_price_e4 !== null ? formatE4(o.trigger_price_e4) : '');
  };

  const commitModify = async (orderId: string) => {
    const q = Number.parseInt(editQty, 10);
    await props.onModifyOrder(orderId, {
      quantity: Number.isFinite(q) && q > 0 ? q : undefined,
      limit_price: editLimit.trim() || undefined,
      trigger_price: editTrigger.trim() || undefined,
    });
    setEditingId((cur) => (cur === orderId ? null : cur));
  };

  const openOrders = paper?.open_orders ?? [];
  const openPositions = (paper?.positions ?? []).filter((p) => p.qty !== 0);
  const recentFills = paper?.recent_fills ?? [];

  const ticketSymUpper = props.symbol.trim().toUpperCase();
  const ticketPosQty = useMemo(() => {
    let net = 0;
    for (const p of openPositions) {
      if ((p.symbol || '').trim().toUpperCase() === ticketSymUpper) {
        net += p.qty;
      }
    }
    return net;
  }, [openPositions, ticketSymUpper]);

  const willFirewallBlock =
    props.killSwitchTripped &&
    (ticketPosQty === 0 ||
      (ticketPosQty > 0 && props.side === 'BUY') ||
      (ticketPosQty < 0 && props.side === 'SELL') ||
      (ticketPosQty !== 0 && parsedQty > Math.abs(ticketPosQty)));

  const kiteAcct = props.kiteAccount;

  return (
    <div id="panel-l2" role="tabpanel" aria-labelledby="tab-l2" className="flex flex-col gap-3">
      {/* Compact Read-Only My Kite Account Summary Strip */}
      <section
        className="th-panel"
        aria-label="My Kite Read-Only account summary"
      >
        <div className="px-3.5 py-2 flex items-center justify-between gap-2.5 flex-wrap">
          {kiteAcct?.authenticated ? (
            <div className="flex items-center gap-x-4 gap-y-1 flex-wrap text-[12px] min-w-0">
              <div className="inline-flex items-center gap-1.5 font-semibold" style={{ color: 'var(--text-primary)' }}>
                <IconLock size={13} />
                <span>My Kite (Read-Only)</span>
              </div>
              <span className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                Available Margin{' '}
                <strong style={{ color: 'var(--text-primary)' }}>
                  {formatInrPaise(kiteAcct.available_margin_paise)}
                </strong>
              </span>
              <span className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                Holdings ({kiteAcct.holdings_count}){' '}
                <strong
                  style={{
                    color: kiteAcct.holdings_pnl_paise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
                  }}
                >
                  {formatInrPaise(kiteAcct.holdings_pnl_paise, true)}
                </strong>
              </span>
              <span className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                Live Open Orders{' '}
                <strong style={{ color: 'var(--text-primary)' }}>
                  {kiteAcct.open_orders_count}
                </strong>
              </span>
              <span className="th-badge th-badge-info">Read-Only · No Live Orders Sent</span>
              {kiteAcct.stale && <span className="th-badge th-badge-warn">Cached</span>}
            </div>
          ) : props.kiteSessionStatus === 'expired' && !paper?.demo_replay ? (
            <div className="flex items-center gap-2 text-[12px] min-w-0 flex-wrap" data-testid="kite-session-expired-banner">
              <span className="th-dot th-dot-warn" />
              <span style={{ color: 'var(--text-secondary)' }}>
                Kite session expired — run{' '}
                <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                  kite auth login
                </code>{' '}
                in your terminal, then click Refresh
              </span>
            </div>
          ) : (
            <div className="flex items-center gap-2 text-[12px] min-w-0 flex-wrap">
              <span className="inline-flex items-center shrink-0" style={{ color: 'var(--text-muted)' }}>
                <IconLock size={13} />
              </span>
              <span style={{ color: 'var(--text-secondary)' }}>
                Kite Read-Only: Not connected — run &quot;kite auth login&quot; to view real margin &amp; holdings (paper practice below uses ₹10L fake cash)
              </span>
            </div>
          )}

          <div className="flex items-center gap-1.5 shrink-0">
            {kiteAcct?.authenticated && kiteAcct.top_holdings.length > 0 && (
              <button
                type="button"
                aria-expanded={holdingsExpanded}
                onClick={() => setHoldingsExpanded((v) => !v)}
                className="th-chip-btn !h-[26px] !px-2 text-[11.5px]"
              >
                {holdingsExpanded ? 'Hide Holdings' : 'Top Holdings'}
              </button>
            )}
            <button
              type="button"
              onClick={() => void props.onRefreshKiteAccount()}
              disabled={props.kiteAccountLoading}
              aria-label="Refresh My Kite summary"
              title="Refresh read-only Kite account summary"
              className="th-icon-btn !w-[26px] !h-[26px]"
            >
              <span className={props.kiteAccountLoading ? 'inline-flex animate-spin' : 'inline-flex'}>
                <IconRefresh size={13} />
              </span>
            </button>
          </div>
        </div>

        {kiteAcct?.authenticated && holdingsExpanded && kiteAcct.top_holdings.length > 0 && (
          <div
            className="border-t th-table-wrap"
            style={{ borderColor: 'var(--border-hairline)' }}
          >
            <table className="th-table">
              <thead>
                <tr>
                  <th>Symbol</th>
                  <th className="num">Total Qty</th>
                  <th className="num">CNC / MTF</th>
                  <th className="num">Avg ₹</th>
                  <th className="num">LTP ₹</th>
                  <th className="num">Unrealized P&amp;L</th>
                </tr>
              </thead>
              <tbody>
                {kiteAcct.top_holdings.map((h) => (
                  <tr key={`${h.exchange}:${h.symbol}`}>
                    <td className="font-mono-num font-medium">
                      {h.symbol}{' '}
                      <span style={{ color: 'var(--text-muted)', fontWeight: 400 }}>
                        · {h.exchange}
                      </span>
                    </td>
                    <td className="num">{groupIndianInteger(h.total_qty)}</td>
                    <td className="num" style={{ color: 'var(--text-secondary)' }}>
                      {groupIndianInteger(h.cnc_qty)} / {groupIndianInteger(h.mtf_qty)}
                    </td>
                    <td className="num">{formatInrPaise(h.avg_paise)}</td>
                    <td className="num">{formatInrPaise(h.ltp_paise)}</td>
                    <td
                      className="num font-medium"
                      style={{ color: h.pnl_paise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                    >
                      {formatInrPaise(h.pnl_paise, true)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {/* Asymmetric 3-Column Execution Desk */}
      <div className="th-desk-grid">
        {/* COLUMN 1: Market Microstructure (Symbol, Intraday Chart, Imbalance, 5-Level L2) */}
        <section className="th-panel">
          <div className="th-panel-header">
            <div className="flex items-center gap-2.5 min-w-0">
              {availableBooks.length > 0 ? (
                <select
                  aria-label="Active symbol"
                  value={String(activeBook?.token ?? availableBooks[0].token)}
                  onChange={(e) => {
                    const tok = Number.parseInt(e.target.value, 10);
                    if (Number.isFinite(tok)) {
                      props.onSelectBookToken(tok);
                    }
                  }}
                  className="th-select font-mono-num font-semibold !h-[28px] !py-0 !w-auto max-w-[196px]"
                >
                  {availableBooks.map((b) => (
                    <option key={b.token} value={String(b.token)}>
                      {b.display}
                    </option>
                  ))}
                </select>
              ) : (
                <span className="th-panel-title font-mono-num">{props.symbol}</span>
              )}
              <div className="relative">
                <button
                  type="button"
                  aria-label="Search symbols"
                  aria-expanded={searchOpen}
                  onClick={() => setSearchOpen((v) => !v)}
                  className="th-chip-btn !h-[26px] !px-2 text-[11.5px]"
                >
                  Search
                </button>
                {searchOpen && (
                  <div
                    role="dialog"
                    aria-label="Symbol search"
                    className="absolute left-0 top-8 z-30 w-[230px] rounded-md border p-2 shadow-xl flex flex-col gap-1.5"
                    style={{
                      background: 'var(--bg-panel)',
                      borderColor: 'var(--border-strong)',
                    }}
                  >
                    <input
                      aria-label="Search symbol ticker"
                      value={searchQuery}
                      onChange={(e) => setSearchQuery(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Escape') {
                          setSearchOpen(false);
                        }
                      }}
                      placeholder="RELIANCE, TCS, SBIN…"
                      className="th-input !h-[28px] !text-[12px]"
                      autoFocus
                    />
                    <div className="flex flex-col gap-0.5 max-h-[180px] overflow-y-auto">
                      {searching && (
                        <div className="text-[11.5px] px-1.5 py-1" style={{ color: 'var(--text-muted)' }}>
                          Searching…
                        </div>
                      )}
                      {!searching && searchQuery.trim() && searchResults.length === 0 && (
                        <div className="text-[11.5px] px-1.5 py-1" style={{ color: 'var(--text-muted)' }}>
                          No matches found
                        </div>
                      )}
                      {searchResults.map((r) => (
                        <button
                          key={r.display}
                          type="button"
                          onClick={async () => {
                            await props.onSubscribeSymbol(r.display);
                            setSearchOpen(false);
                            setSearchQuery('');
                          }}
                          className="text-left px-2 py-1 rounded text-[12px] font-mono-num border-0 bg-transparent cursor-pointer hover:opacity-90"
                          style={{ color: 'var(--text-primary)' }}
                        >
                          {r.display}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>
              {chart && (
                <span
                  className={`th-badge th-badge-mono ${
                    chart.vwapDeltaBps >= 0 ? 'th-badge-bid' : 'th-badge-ask'
                  }`}
                  title="Live LTP vs session VWAP"
                >
                  VWAP {chart.vwapDeltaBps >= 0 ? '+' : ''}
                  {chart.vwapDeltaBps} bps
                </span>
              )}
            </div>

            <div className="flex items-baseline gap-1.5 shrink-0">
              <span className="text-[11.5px] font-medium" style={{ color: 'var(--text-muted)' }}>
                LTP
              </span>
              <span
                className="font-mono-num text-[18px] font-semibold tracking-[-0.02em]"
                style={{ color: 'var(--text-primary)' }}
              >
                {liveLtpE4 !== null ? formatPriceE4Inr(liveLtpE4) : '—'}
              </span>
            </div>
          </div>

          <div className={`th-panel-body ${isLiveMarketClosed ? '!gap-2.5 !py-2.5' : ''}`}>
            {/* TradingView-Style Intraday LTP + Running VWAP Chart */}
            <div className={`th-chart-well ${isLiveMarketClosed ? '!py-1.5 !px-2.5' : ''}`}>
              <div
                className={`flex items-center justify-between gap-2 text-[12px] flex-wrap ${
                  isLiveMarketClosed ? 'mb-1' : 'mb-1.5'
                }`}
              >
                <div className="flex items-center gap-3 font-mono-num">
                  <span
                    className="inline-flex items-center gap-1.5 font-medium"
                    style={{ color: 'var(--text-primary)' }}
                  >
                    <span
                      className="inline-block w-2.5 h-[2px]"
                      style={{ background: 'var(--chart-line)' }}
                    />
                    LTP {legendLtpE4 !== null ? formatE4(legendLtpE4) : '—'}
                  </span>
                  <span
                    className="inline-flex items-center gap-1.5"
                    style={{ color: 'var(--vwap-fg)' }}
                  >
                    <span
                      className="inline-block w-2.5 h-0 border-t-2 border-dashed"
                      style={{ borderColor: 'var(--vwap-fg)' }}
                    />
                    VWAP {legendVwapE4 !== null ? formatE4(legendVwapE4) : '—'}
                  </span>
                </div>
                <div className="font-mono-num text-[11.5px]" style={{ color: 'var(--text-muted)' }}>
                  {chart
                    ? `${formatE4(chart.minPrice)} – ${formatE4(chart.maxPrice)}`
                    : 'Waiting for ticks'}
                </div>
              </div>

              <svg
                viewBox="0 0 468 138"
                className={`w-full block select-none ${
                  isLiveMarketClosed ? 'h-[112px]' : 'h-[126px]'
                }`}
                role="img"
                aria-label={`Intraday LTP and VWAP chart for ${activeSymbol}`}
                onMouseLeave={() => setHoverIdx(null)}
                onPointerLeave={() => setHoverIdx(null)}
                onPointerCancel={() => setHoverIdx(null)}
                onMouseMove={(e) => {
                  if (!chart || chart.points.length === 0) return;
                  const rect = e.currentTarget.getBoundingClientRect();
                  const relX = ((e.clientX - rect.left) / Math.max(1, rect.width)) * chart.width;
                  let best = 0;
                  let bestDist = Infinity;
                  for (let i = 0; i < chart.points.length; i += 1) {
                    const d = Math.abs(chart.points[i].x - relX);
                    if (d < bestDist) {
                      bestDist = d;
                      best = i;
                    }
                  }
                  setHoverIdx(best);
                }}
              >
                {chart ? (
                  <>
                    {chart.gridLines.map((g, idx) => (
                      <g key={idx}>
                        <line
                          x1={chart.padLeft}
                          y1={g.y}
                          x2={chart.plotRight}
                          y2={g.y}
                          stroke="var(--chart-grid)"
                          strokeDasharray="3 3"
                          strokeWidth="1"
                        />
                        <text
                          x={chart.width - 4}
                          y={g.y + 3}
                          textAnchor="end"
                          fill="var(--chart-axis)"
                          fontSize="9.5"
                          fontFamily="var(--font-mono)"
                        >
                          {formatE4(g.priceE4)}
                        </text>
                      </g>
                    ))}

                    <path d={chart.ltpAreaPath} fill="var(--chart-area)" />
                    <path
                      d={chart.vwapPath}
                      fill="none"
                      stroke="var(--vwap-fg)"
                      strokeWidth="1.35"
                      strokeDasharray="4 3"
                    />
                    <path
                      d={chart.ltpPath}
                      fill="none"
                      stroke="var(--chart-line)"
                      strokeWidth="1.7"
                      strokeLinejoin="round"
                    />

                    {/* Subtle live endpoint pulse + right-axis price pill */}
                    <circle
                      cx={chart.lastPt.x}
                      cy={chart.lastPt.ltpY}
                      r="3"
                      fill="var(--chart-line)"
                      className="th-live-pulse"
                    />
                    <circle
                      cx={chart.lastPt.x}
                      cy={chart.lastPt.ltpY}
                      r="3"
                      fill="var(--chart-line)"
                      stroke="var(--chart-bg)"
                      strokeWidth="1.3"
                    />
                    <g
                      transform={`translate(${chart.plotRight + 4}, ${Math.max(
                        8,
                        Math.min(chart.bottomY - 8, chart.lastPt.ltpY),
                      )})`}
                    >
                      <rect
                        x="0"
                        y="-8"
                        width="48"
                        height="16"
                        rx="3"
                        fill="var(--chart-pill-bg)"
                      />
                      <text
                        x="24"
                        y="3.2"
                        textAnchor="middle"
                        fill="var(--chart-pill-fg)"
                        fontSize="9.5"
                        fontWeight="600"
                        fontFamily="var(--font-mono)"
                      >
                        {formatE4(chart.latestLtp)}
                      </text>
                    </g>

                    {readout?.isHovering && (
                      <g>
                        <line
                          x1={readout.point.x}
                          y1="8"
                          x2={readout.point.x}
                          y2={chart.bottomY}
                          stroke="var(--chart-crosshair)"
                          strokeDasharray="2 2"
                          strokeWidth="1"
                        />
                        <circle
                          cx={readout.point.x}
                          cy={readout.point.ltpY}
                          r="3.5"
                          fill="var(--chart-line)"
                        />
                        <circle
                          cx={readout.point.x}
                          cy={readout.point.vwapY}
                          r="3"
                          fill="var(--vwap-fg)"
                        />
                      </g>
                    )}
                  </>
                ) : (
                  <text
                    x="234"
                    y="70"
                    textAnchor="middle"
                    fill="var(--chart-axis)"
                    fontSize="11.5"
                    fontFamily="var(--font-sans)"
                  >
                    Waiting for L2 ticks…
                  </text>
                )}
              </svg>
            </div>

            {isLiveMarketClosed && activeTick ? (
              <div
                className="rounded-md px-3 py-2 text-[12px] leading-snug border flex items-start gap-2"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                  color: 'var(--text-secondary)',
                }}
                role="status"
              >
                <span className="mt-0.5 shrink-0" style={{ color: 'var(--vwap-fg)' }}>
                  <IconActivity size={15} />
                </span>
                <span>
                  NSE market closed — showing last traded price{' '}
                  <strong className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                    {formatPriceE4Inr(activeTick.last_price)}
                  </strong>
                  . Live 5-level depth streams 09:15–15:30 IST EQ · 09:15–15:45 IST NFO, or restart with{' '}
                  <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                    --demo-replay
                  </code>{' '}
                  to simulate active ticks.
                </span>
              </div>
            ) : (
              <>
                {/* Slim Spread & Bid/Ask Liquidity Imbalance Strip */}
                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between text-[12px] font-mono-num">
                    <span style={{ color: 'var(--bid-fg)' }}>
                      {depth.bidSharePct}% ({groupIndianInteger(depth.totalBidQty)})
                    </span>
                    <span style={{ color: 'var(--text-secondary)' }}>
                      Spread{' '}
                      <strong style={{ color: 'var(--text-primary)' }}>
                        {depth.spreadE4 !== null ? `₹${formatE4(depth.spreadE4)}` : '—'}
                      </strong>
                      {depth.spreadBps !== null ? ` · ${depth.spreadBps} bps` : ''}
                    </span>
                    <span style={{ color: 'var(--ask-fg)' }}>
                      ({groupIndianInteger(depth.totalAskQty)}) {depth.askSharePct}%
                    </span>
                  </div>
                  <div
                    className="h-1.5 w-full rounded-full overflow-hidden flex"
                    style={{ background: 'var(--bg-elevated)' }}
                  >
                    <div
                      style={{
                        width: `${depth.bidSharePct}%`,
                        background: 'var(--bid-fg)',
                        opacity: 0.82,
                      }}
                    />
                    <div
                      style={{
                        width: `${depth.askSharePct}%`,
                        background: 'var(--ask-fg)',
                        opacity: 0.82,
                      }}
                    />
                  </div>
                </div>

                {/* 5-Level Proportional Depth Ladder */}
                <div className="th-depth-grid">
                  <div>
                    <div className="th-depth-head">
                      <span>Qty (Ord)</span>
                      <span>Bid ₹</span>
                    </div>
                    <div className="flex flex-col gap-0.5 mt-1">
                      {depth.bidRows.map((b, i) => {
                        const pStr = formatE4(b.price);
                        return (
                          <button
                            key={`bid-${i}`}
                            type="button"
                            onClick={() => b.price > 0 && props.onPickDepthPrice(pStr)}
                            className="th-depth-row"
                            title={`Use ₹${pStr} as Limit Price`}
                          >
                            <span className="th-depth-bar-bid" style={{ width: `${b.widthPct}%` }} />
                            <span className="th-depth-cell" style={{ color: 'var(--text-secondary)' }}>
                              {groupIndianInteger(b.quantity)}{' '}
                              <span style={{ color: 'var(--text-muted)' }}>({b.orders})</span>
                            </span>
                            <span
                              className="th-depth-cell font-medium"
                              style={{ color: 'var(--bid-fg)' }}
                            >
                              {pStr}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  <div>
                    <div className="th-depth-head">
                      <span>Ask ₹</span>
                      <span>Qty (Ord)</span>
                    </div>
                    <div className="flex flex-col gap-0.5 mt-1">
                      {depth.askRows.map((a, i) => {
                        const pStr = formatE4(a.price);
                        return (
                          <button
                            key={`ask-${i}`}
                            type="button"
                            onClick={() => a.price > 0 && props.onPickDepthPrice(pStr)}
                            className="th-depth-row"
                            title={`Use ₹${pStr} as Limit Price`}
                          >
                            <span className="th-depth-bar-ask" style={{ width: `${a.widthPct}%` }} />
                            <span
                              className="th-depth-cell font-medium"
                              style={{ color: 'var(--ask-fg)' }}
                            >
                              {pStr}
                            </span>
                            <span className="th-depth-cell" style={{ color: 'var(--text-secondary)' }}>
                              {groupIndianInteger(a.quantity)}{' '}
                              <span style={{ color: 'var(--text-muted)' }}>({a.orders})</span>
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </div>
              </>
            )}

            {activeTick && (
              <div
                className="flex items-center justify-end gap-3 text-[11.5px] font-mono-num pt-0.5"
                style={{ color: 'var(--text-muted)' }}
              >
                <span>Vol {groupIndianInteger(activeTick.volume)}</span>
                <span>·</span>
                <span>OI {groupIndianInteger(activeTick.oi)}</span>
              </div>
            )}
          </div>
        </section>

        {/* COLUMN 2: Effortless Paper Order Ticket */}
        <section className="th-panel">
          <div className="th-panel-header flex-col !items-start !gap-0.5 !py-2.5">
            <h2 className="th-panel-title">Paper Order Ticket</h2>
            <span className="text-[11.5px]" style={{ color: 'var(--text-muted)' }}>
              Simulated 5-level depth + NSE fees
            </span>
          </div>

          <form className="th-panel-body justify-between" onSubmit={handleTicketSubmit}>
            <div className="flex flex-col gap-3">
              {/* Segmented Buy / Sell Toggle */}
              <div
                className="grid grid-cols-2 gap-1 p-1 rounded-md border"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                }}
              >
                <button
                  type="button"
                  aria-pressed={props.side === 'BUY'}
                  onClick={() => props.setSide('BUY')}
                  className="h-[31px] rounded-[5px] font-sans text-[12.5px] font-semibold cursor-pointer border transition-colors"
                  style={
                    props.side === 'BUY'
                      ? {
                          background: 'var(--bid-fill-strong)',
                          borderColor: 'var(--bid-border)',
                          color: 'var(--bid-fg)',
                        }
                      : {
                          background: 'transparent',
                          borderColor: 'transparent',
                          color: 'var(--text-secondary)',
                        }
                  }
                >
                  Buy
                </button>
                <button
                  type="button"
                  aria-pressed={props.side === 'SELL'}
                  onClick={() => props.setSide('SELL')}
                  className="h-[31px] rounded-[5px] font-sans text-[12.5px] font-semibold cursor-pointer border transition-colors"
                  style={
                    props.side === 'SELL'
                      ? {
                          background: 'var(--ask-fill-strong)',
                          borderColor: 'var(--ask-border)',
                          color: 'var(--ask-fg)',
                        }
                      : {
                          background: 'transparent',
                          borderColor: 'transparent',
                          color: 'var(--text-secondary)',
                        }
                  }
                >
                  Sell
                </button>
              </div>

              {/* 5-Way Order Type Pill Selector */}
              <div
                className="grid grid-cols-5 gap-1 p-1 rounded-md border"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                }}
              >
                {ORDER_TYPE_PILLS.map((ot) => {
                  const active = props.orderType === ot.id;
                  return (
                    <button
                      key={ot.id}
                      type="button"
                      title={ot.hint}
                      aria-pressed={active}
                      onClick={() => props.setOrderType(ot.id)}
                      className="h-[26px] rounded-[4px] font-sans text-[12px] cursor-pointer border"
                      style={
                        active
                          ? {
                              background: 'var(--bg-panel)',
                              borderColor: 'var(--border-hairline)',
                              color: 'var(--text-primary)',
                              fontWeight: 600,
                            }
                          : {
                              background: 'transparent',
                              borderColor: 'transparent',
                              color: 'var(--text-secondary)',
                              fontWeight: 500,
                            }
                      }
                    >
                      {ot.label}
                    </button>
                  );
                })}
              </div>

              {/* Symbol + Exchange */}
              <div className="grid grid-cols-3 gap-2.5">
                <div className="th-field col-span-2">
                  <label htmlFor="ticket-symbol" className="th-label">
                    <span>Symbol</span>
                  </label>
                  <input
                    id="ticket-symbol"
                    name="symbol"
                    value={props.symbol}
                    onChange={(e) => props.setSymbol(e.target.value.toUpperCase())}
                    placeholder="NIFTY26DECCE"
                    className="th-input font-mono-num font-medium"
                  />
                </div>
                <div className="th-field">
                  <label htmlFor="ticket-exchange" className="th-label">
                    <span>Exchange</span>
                  </label>
                  <select
                    id="ticket-exchange"
                    name="exchange"
                    value={props.exchange}
                    onChange={(e) => props.setExchange(e.target.value)}
                    className="th-select font-mono-num"
                  >
                    <option value="NFO">NFO</option>
                    <option value="NSE">NSE</option>
                    <option value="BFO">BFO</option>
                  </select>
                </div>
              </div>

              {/* Quantity + Quick Increment Chips */}
              <div className="th-field">
                <div className="th-label">
                  <label htmlFor="ticket-qty">Quantity</label>
                  <div className="inline-flex items-center gap-1">
                    {[10, 25, 50, 100].map((step) => (
                      <button
                        key={step}
                        type="button"
                        onClick={() => adjustQty(step)}
                        className="th-chip-btn font-mono-num !h-[22px] !px-1.5"
                      >
                        +{step}
                      </button>
                    ))}
                  </div>
                </div>
                <input
                  id="ticket-qty"
                  name="quantity"
                  type="number"
                  min={1}
                  step={1}
                  value={props.qty}
                  onChange={(e) => props.setQty(e.target.value)}
                  className="th-input font-mono-num"
                />
              </div>

              {/* Conditional Limit / Trigger / Trailing Inputs */}
              {conditionalFieldCount > 0 && (
                <div
                  className={`grid gap-2.5 ${
                    conditionalFieldCount > 1 ? 'grid-cols-2' : 'grid-cols-1'
                  }`}
                >
                  {showLimit && (
                    <div className="th-field">
                      <label htmlFor="ticket-limit" className="th-label">
                        <span>Limit Price (₹)</span>
                      </label>
                      <input
                        id="ticket-limit"
                        name="limit_price"
                        inputMode="decimal"
                        value={props.limitPrice}
                        onChange={(e) => props.setLimitPrice(e.target.value)}
                        placeholder={activeTick ? formatE4(activeTick.last_price) : '0.00'}
                        className="th-input font-mono-num"
                      />
                    </div>
                  )}
                  {showTrigger && (
                    <div className="th-field">
                      <label htmlFor="ticket-trigger" className="th-label">
                        <span>{showTrailing ? 'Init Trigger (opt ₹)' : 'Trigger Price (₹)'}</span>
                      </label>
                      <input
                        id="ticket-trigger"
                        name="trigger_price"
                        inputMode="decimal"
                        value={props.triggerPrice}
                        onChange={(e) => props.setTriggerPrice(e.target.value)}
                        placeholder={activeTick ? formatE4(activeTick.last_price) : '0.00'}
                        className="th-input font-mono-num"
                      />
                    </div>
                  )}
                  {showTrailing && (
                    <div className="th-field">
                      <label htmlFor="ticket-trail" className="th-label">
                        <span>Trail Offset (₹)</span>
                      </label>
                      <input
                        id="ticket-trail"
                        name="trailing_offset"
                        inputMode="decimal"
                        value={props.trailingOffset}
                        onChange={(e) => props.setTrailingOffset(e.target.value)}
                        placeholder="5.00"
                        className="th-input font-mono-num"
                      />
                    </div>
                  )}
                </div>
              )}

              {/* Thesis Note */}
              <div className="th-field">
                <label htmlFor="ticket-note" className="th-label">
                  <span>Order Note</span>
                  <span className="font-mono-num text-[11px]" style={{ color: 'var(--text-muted)' }}>
                    {props.orderNote.length}/160
                  </span>
                </label>
                <input
                  id="ticket-note"
                  name="note"
                  value={props.orderNote}
                  onChange={(e) => props.setOrderNote(e.target.value)}
                  placeholder="Optional trade thesis or setup tag…"
                  maxLength={160}
                  className="th-input"
                />
              </div>
            </div>

            {/* Inline Notional Summary + Primary CTA */}
            <div className="flex flex-col gap-2.5 pt-2">
              {props.killSwitchTripped && (
                <div
                  className="rounded-md px-3 py-2 text-[12px] flex items-center gap-2 border"
                  style={{
                    background: 'var(--warn-fill)',
                    borderColor: 'var(--warn-border)',
                    color: 'var(--warn-fg)',
                  }}
                >
                  <IconShieldAlert size={14} />
                  <span>
                    {formatKillSwitchBanner(
                      props.killSwitchReason,
                      props.killSwitchLatchedAtMs,
                      'only position-reducing orders allowed',
                    )}
                  </span>
                </div>
              )}

              <div
                className="flex items-center justify-between text-[12px] pt-2 border-t"
                style={{ borderColor: 'var(--border-hairline)' }}
              >
                <span style={{ color: 'var(--text-secondary)' }}>Est. Notional</span>
                <span
                  className="font-mono-num font-semibold"
                  style={{ color: 'var(--text-primary)' }}
                >
                  {formatInrPaise(estNotionalPaise)}
                </span>
              </div>

              <button
                type="submit"
                disabled={props.submittingOrder || parsedQty <= 0 || !props.symbol.trim()}
                className={
                  willFirewallBlock
                    ? 'th-btn w-full h-[38px] font-semibold'
                    : `th-btn w-full ${props.side === 'BUY' ? 'th-btn-buy' : 'th-btn-sell'}`
                }
                style={
                  willFirewallBlock
                    ? {
                        background: 'var(--ask-fill)',
                        borderColor: 'var(--warn-border)',
                        color: 'var(--warn-fg)',
                      }
                    : undefined
                }
                title={
                  willFirewallBlock
                    ? 'Click to send this order to RiskKernel and verify the kill-switch firewall blocks it'
                    : undefined
                }
              >
                {props.submittingOrder
                  ? 'Dispatching…'
                  : willFirewallBlock
                    ? 'Submit to Firewall (Will Block)'
                    : `Simulate ${props.side === 'BUY' ? 'Buy' : 'Sell'} · ${groupIndianInteger(parsedQty)}`}
              </button>
            </div>
          </form>
        </section>

        {/* COLUMN 3: Clean Paper Portfolio & Risk Telemetry */}
        <section className="th-panel th-desk-account">
          <div className="th-panel-header flex-col !items-start !gap-0.5 !py-2.5">
            <h2 className="th-panel-title">Paper Portfolio</h2>
            <span className="text-[11.5px]" style={{ color: 'var(--text-muted)' }}>
              Practice Sandbox · Virtual Cash (Not Your Kite Balance)
            </span>
          </div>

          <div className="th-panel-body justify-between">
            <div className="flex flex-col gap-4">
              {/* Hero Net Equity */}
              <div>
                <div
                  className="text-[12px] font-medium flex items-center justify-between"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  <span>Net Equity</span>
                  <span
                    className="font-mono-num font-medium"
                    style={{ color: totalPnlPaise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                  >
                    {formatInrPaise(totalPnlPaise, true)}
                  </span>
                </div>
                <div className="th-hero-value mt-1">
                  {formatInrPaise(paper?.equity_paise ?? 100_000_000)}
                </div>
              </div>

              {/* Unboxed Realized / Unrealized Split with Hairline Divider */}
              <div
                className="grid grid-cols-2 py-3 border-y"
                style={{ borderColor: 'var(--border-hairline)' }}
              >
                <div className="pr-3">
                  <div className="text-[12px]" style={{ color: 'var(--text-secondary)' }}>
                    Realized P&L
                  </div>
                  <div
                    className="font-mono-num text-[15px] font-semibold mt-0.5"
                    style={{
                      color:
                        (paper?.realized_pnl_paise ?? 0) >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
                    }}
                  >
                    {formatInrPaise(paper?.realized_pnl_paise ?? 0, true)}
                  </div>
                </div>
                <div
                  className="pl-3 border-l"
                  style={{ borderColor: 'var(--border-hairline)' }}
                >
                  <div className="text-[12px]" style={{ color: 'var(--text-secondary)' }}>
                    Unrealized MTM
                  </div>
                  <div
                    className="font-mono-num text-[15px] font-semibold mt-0.5"
                    style={{
                      color:
                        (paper?.unrealized_mtm_paise ?? 0) >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
                    }}
                  >
                    {formatInrPaise(paper?.unrealized_mtm_paise ?? 0, true)}
                  </div>
                </div>
              </div>

              {/* Key-Value Ledger */}
              <div className="flex flex-col gap-2 text-[12.5px]">
                <div className="flex items-center justify-between">
                  <span style={{ color: 'var(--text-secondary)' }}>Available Cash</span>
                  <span className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                    {formatInrPaise(paper?.cash_paise ?? 100_000_000)}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span style={{ color: 'var(--text-secondary)' }}>Statutory Fees</span>
                  <span className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                    {formatInrPaise(paper?.fees_paid_paise ?? 0)}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span style={{ color: 'var(--text-secondary)' }}>Open Positions</span>
                  <span className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                    {openPositions.length}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span style={{ color: 'var(--text-secondary)' }}>Orders / Fills</span>
                  <span className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                    {openOrders.length} / {recentFills.length}
                  </span>
                </div>
              </div>
            </div>

            {/* Daily Loss Cap Buffer */}
            <div
              className="pt-3 border-t flex flex-col gap-1.5"
              style={{ borderColor: 'var(--border-hairline)' }}
            >
              <div className="flex items-center justify-between text-[12px]">
                <span style={{ color: 'var(--text-secondary)' }}>Daily Loss Buffer</span>
                <span className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                  {formatInrPaise(lossUsedPaise)} / {formatInrPaise(lossCapPaise)}
                </span>
              </div>
              <div
                className="h-1.5 w-full rounded-full overflow-hidden"
                style={{ background: 'var(--bg-elevated)' }}
              >
                <div
                  style={{
                    width: `${lossUtilPct}%`,
                    height: '100%',
                    background:
                      lossUtilPct >= 80
                        ? 'var(--ask-fg)'
                        : lossUtilPct >= 45
                          ? 'var(--warn-fg)'
                          : 'var(--bid-fg)',
                  }}
                />
              </div>
            </div>
          </div>
        </section>
      </div>

      {/* UNIFIED COMPACT EXECUTION BLOTTER */}
      <section className="th-panel">
        <div className="th-panel-header">
          <div className="th-nav-tabs" role="tablist" aria-label="Execution blotter views">
            <button
              id="blotter-tab-orders"
              type="button"
              role="tab"
              aria-selected={blotterTab === 'orders'}
              aria-controls="blotter-panel-orders"
              tabIndex={blotterTab === 'orders' ? 0 : -1}
              onClick={() => setBlotterTab('orders')}
              className="th-nav-tab"
            >
              <span>Open Orders</span>
              <span className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                {openOrders.length}
              </span>
            </button>
            <button
              id="blotter-tab-positions"
              type="button"
              role="tab"
              aria-selected={blotterTab === 'positions'}
              aria-controls="blotter-panel-positions"
              tabIndex={blotterTab === 'positions' ? 0 : -1}
              onClick={() => setBlotterTab('positions')}
              className="th-nav-tab"
            >
              <span>Positions</span>
              <span className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                {openPositions.length}
              </span>
            </button>
            <button
              id="blotter-tab-fills"
              type="button"
              role="tab"
              aria-selected={blotterTab === 'fills'}
              aria-controls="blotter-panel-fills"
              tabIndex={blotterTab === 'fills' ? 0 : -1}
              onClick={() => setBlotterTab('fills')}
              className="th-nav-tab"
            >
              <span>Recent Fills</span>
              <span className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                {recentFills.length}
              </span>
            </button>
          </div>
        </div>

        {/* Tab 1: Open Orders */}
        {blotterTab === 'orders' && (
          <div
            id="blotter-panel-orders"
            role="tabpanel"
            aria-labelledby="blotter-tab-orders"
            className="th-table-wrap"
          >
            {openOrders.length === 0 ? (
              <div className="th-empty-state">
                <IconLayers size={16} />
                <div className="text-[12.5px] font-medium" style={{ color: 'var(--text-secondary)' }}>
                  No resting orders
                </div>
              </div>
            ) : (
              <table className="th-table">
                <thead>
                  <tr>
                    <th>Order ID</th>
                    <th>Symbol</th>
                    <th>Side</th>
                    <th>Type</th>
                    <th className="num">Rem / Qty</th>
                    <th className="num">Limit ₹</th>
                    <th className="num">Trigger ₹</th>
                    <th>Note</th>
                    <th className="num">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {openOrders.map((o) => {
                    const isEditing = editingId === o.order_id;
                    return (
                      <tr key={o.order_id}>
                        <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                          {o.order_id}
                        </td>
                        <td className="font-mono-num font-medium">
                          {o.symbol}{' '}
                          <span style={{ color: 'var(--text-muted)', fontWeight: 400 }}>
                            · {o.exchange}
                          </span>
                        </td>
                        <td>
                          <span
                            className={`th-badge ${o.side === 'BUY' ? 'th-badge-bid' : 'th-badge-ask'}`}
                          >
                            {o.side}
                          </span>
                        </td>
                        <td>
                          <span className="th-badge th-badge-warn">{o.order_type}</span>
                        </td>
                        <td className="num">
                          {isEditing ? (
                            <input
                              aria-label="Modify quantity"
                              value={editQty}
                              onChange={(e) => setEditQty(e.target.value)}
                              className="th-input font-mono-num !h-[24px] !w-[74px] text-right inline-block"
                            />
                          ) : (
                            `${groupIndianInteger(o.remaining_qty)} / ${groupIndianInteger(o.qty)}`
                          )}
                        </td>
                        <td className="num">
                          {isEditing ? (
                            <input
                              aria-label="Modify limit price"
                              value={editLimit}
                              onChange={(e) => setEditLimit(e.target.value)}
                              placeholder="—"
                              className="th-input font-mono-num !h-[24px] !w-[86px] text-right inline-block"
                            />
                          ) : o.limit_price_e4 !== null ? (
                            formatE4(o.limit_price_e4)
                          ) : (
                            '—'
                          )}
                        </td>
                        <td className="num">
                          {isEditing ? (
                            <input
                              aria-label="Modify trigger price"
                              value={editTrigger}
                              onChange={(e) => setEditTrigger(e.target.value)}
                              placeholder="—"
                              className="th-input font-mono-num !h-[24px] !w-[86px] text-right inline-block"
                            />
                          ) : o.trigger_price_e4 !== null ? (
                            <span>
                              {formatE4(o.trigger_price_e4)}
                              {o.trailing_offset_e4 !== null && (
                                <span style={{ color: 'var(--text-muted)' }}>
                                  {' '}
                                  (±{formatE4(o.trailing_offset_e4)})
                                </span>
                              )}
                            </span>
                          ) : (
                            '—'
                          )}
                        </td>
                        <td
                          className="max-w-[220px] truncate"
                          style={{ color: 'var(--text-secondary)' }}
                          title={o.note || undefined}
                        >
                          {o.note || '—'}
                        </td>
                        <td className="num">
                          <div className="inline-flex items-center gap-1.5 justify-end">
                            {isEditing ? (
                              <>
                                <button
                                  type="button"
                                  onClick={() => void commitModify(o.order_id)}
                                  className="th-chip-btn"
                                  style={{
                                    color: 'var(--bid-fg)',
                                    borderColor: 'var(--bid-border)',
                                  }}
                                >
                                  Save
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setEditingId(null)}
                                  className="th-chip-btn"
                                  aria-label="Cancel edit"
                                >
                                  <IconX size={12} />
                                </button>
                              </>
                            ) : (
                              <>
                                <button
                                  type="button"
                                  onClick={() => startModify(o)}
                                  className="th-chip-btn"
                                  title="Modify resting order"
                                >
                                  <IconEdit size={11} />
                                  Modify
                                </button>
                                <button
                                  type="button"
                                  onClick={() => void props.onCancelOrder(o.order_id)}
                                  className="th-chip-btn"
                                  style={{
                                    color: 'var(--ask-fg)',
                                    borderColor: 'var(--ask-border)',
                                  }}
                                >
                                  Cancel
                                </button>
                              </>
                            )}
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        )}

        {/* Tab 2: Open Positions */}
        {blotterTab === 'positions' && (
          <div
            id="blotter-panel-positions"
            role="tabpanel"
            aria-labelledby="blotter-tab-positions"
            className="th-table-wrap"
          >
            {openPositions.length === 0 ? (
              <div className="th-empty-state">
                <IconActivity size={16} />
                <div className="text-[12.5px] font-medium" style={{ color: 'var(--text-secondary)' }}>
                  Flat book — 0 open positions
                </div>
              </div>
            ) : (
              <table className="th-table">
                <thead>
                  <tr>
                    <th>Symbol</th>
                    <th>Side</th>
                    <th className="num">Net Qty</th>
                    <th className="num">Avg Entry ₹</th>
                    <th className="num">Mark LTP ₹</th>
                    <th className="num">Unrealized MTM</th>
                    <th>Entry Thesis</th>
                    <th className="num">Action</th>
                  </tr>
                </thead>
                <tbody>
                  {openPositions.map((pos) => {
                    const markE4 = markMap.get(pos.instrument_token) ?? pos.avg_entry_price_e4;
                    const mtmPaise = Math.round(
                      ((markE4 - pos.avg_entry_price_e4) * pos.qty) / 100,
                    );
                    const isLong = pos.qty > 0;
                    const sym = pos.symbol || String(pos.instrument_token);
                    return (
                      <tr key={pos.instrument_token}>
                        <td className="font-mono-num font-medium">{sym}</td>
                        <td>
                          <span className={`th-badge ${isLong ? 'th-badge-bid' : 'th-badge-ask'}`}>
                            {isLong ? 'LONG' : 'SHORT'}
                          </span>
                        </td>
                        <td className="num">{groupIndianInteger(pos.qty)}</td>
                        <td className="num">{formatE4(pos.avg_entry_price_e4)}</td>
                        <td className="num">{formatE4(markE4)}</td>
                        <td
                          className="num font-medium"
                          style={{ color: mtmPaise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                        >
                          {formatInrPaise(mtmPaise, true)}
                        </td>
                        <td
                          className="max-w-[200px] truncate text-[12px]"
                          style={{ color: 'var(--text-secondary)' }}
                          title={pos.thesis_note || undefined}
                        >
                          {pos.thesis_note || '—'}
                        </td>
                        <td className="num">
                          <button
                            type="button"
                            onClick={() =>
                              void props.onQuickFlattenPosition(
                                sym,
                                isLong ? 'SELL' : 'BUY',
                                Math.abs(pos.qty),
                              )
                            }
                            className="th-chip-btn"
                          >
                            Flatten
                          </button>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        )}

        {/* Tab 3: Recent Fills */}
        {blotterTab === 'fills' && (
          <div
            id="blotter-panel-fills"
            role="tabpanel"
            aria-labelledby="blotter-tab-fills"
            className="th-table-wrap"
          >
            {recentFills.length === 0 ? (
              <div className="th-empty-state">
                <IconShield size={16} />
                <div className="text-[12.5px] font-medium" style={{ color: 'var(--text-secondary)' }}>
                  No simulated fills yet
                </div>
              </div>
            ) : (
              <table className="th-table">
                <thead>
                  <tr>
                    <th>Client ID</th>
                    <th>Symbol</th>
                    <th>Side</th>
                    <th className="num">Qty</th>
                    <th className="num">Fill ₹</th>
                    <th className="num">Slippage ₹</th>
                    <th className="num">Brokerage</th>
                    <th className="num">STT</th>
                    <th className="num">Other Charges</th>
                    <th className="num">Total Fee</th>
                    <th>Note</th>
                  </tr>
                </thead>
                <tbody>
                  {recentFills.map((f, idx) => {
                    const otherFees =
                      f.exchange_txn_paise + f.sebi_paise + f.stamp_duty_paise + f.gst_paise;
                    return (
                      <tr key={`${f.client_order_id}-${idx}`}>
                        <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                          {f.client_order_id}
                        </td>
                        <td className="font-mono-num font-medium">{f.symbol}</td>
                        <td>
                          <span
                            className={`th-badge ${f.side === 'BUY' ? 'th-badge-bid' : 'th-badge-ask'}`}
                          >
                            {f.side}
                          </span>
                        </td>
                        <td className="num">{groupIndianInteger(f.filled_qty)}</td>
                        <td className="num">{formatE4(f.avg_fill_price_e4)}</td>
                        <td className="num" style={{ color: 'var(--text-secondary)' }}>
                          {formatE4(f.slippage_raw)}
                        </td>
                        <td className="num">{formatInrPaise(f.brokerage_paise)}</td>
                        <td className="num">{formatInrPaise(f.stt_paise)}</td>
                        <td className="num">{formatInrPaise(otherFees)}</td>
                        <td className="num font-medium">{formatInrPaise(f.fees_paise)}</td>
                        <td
                          className="max-w-[200px] truncate"
                          style={{ color: 'var(--text-secondary)' }}
                          title={f.note || undefined}
                        >
                          {f.note || '—'}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        )}
      </section>
    </div>
  );
}
