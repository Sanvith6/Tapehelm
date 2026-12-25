import { useEffect, useMemo, useState, type FormEvent } from 'react';
import type { OpenPaperOrder, PaperResponse, UiOrderType } from '../types';
import {
  computeDepthMetrics,
  computeIntradayChart,
  estimateNotionalPaise,
  formatE4,
  formatInrPaise,
  formatPriceE4Inr,
  groupIndianInteger,
  syncSamplesWithTick,
  type SparkSample,
} from './Formatters';
import { IconActivity, IconEdit, IconLayers, IconLock, IconShield, IconShieldAlert, IconX } from './Icons';

interface L2WorkspaceProps {
  paper: PaperResponse | null;
  priceHistory: Record<string, SparkSample[]>;
  killSwitchTripped: boolean;
  maxDailyLossPaise: number;
  mode: string;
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
}

type BlotterTab = 'orders' | 'positions' | 'fills';

const ORDER_TYPE_PILLS: { id: UiOrderType; short: string; hint: string }[] = [
  { id: 'MARKET', short: 'MKT', hint: 'Immediate L2 depth sweep' },
  { id: 'LIMIT', short: 'LMT', hint: 'Price-bounded resting limit' },
  { id: 'SL', short: 'SL', hint: 'Stop-Loss Limit (trigger + limit)' },
  { id: 'SL-M', short: 'SL-M', hint: 'Stop-Loss Market (trigger sweep)' },
  { id: 'TRAILING_SL', short: 'TRAIL', hint: 'Dynamic trailing stop offset' },
];

export function L2Workspace(props: L2WorkspaceProps) {
  const { paper } = props;
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [blotterTab, setBlotterTab] = useState<BlotterTab>('orders');
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editQty, setEditQty] = useState('');
  const [editLimit, setEditLimit] = useState('');
  const [editTrigger, setEditTrigger] = useState('');

  const availableSymbols = useMemo(() => {
    const out: string[] = [];
    const tickTokens = new Set<number>((paper?.ticks ?? []).map((t) => t.instrument_token));
    const seen = new Set<number>();
    for (const [sym, tok] of Object.entries(paper?.symbol_tokens ?? {})) {
      if (tickTokens.has(tok)) {
        out.push(sym);
        seen.add(tok);
      }
    }
    for (const tok of tickTokens) {
      if (!seen.has(tok)) {
        out.push(String(tok));
      }
    }
    return out;
  }, [paper]);

  const activeSymbol = availableSymbols.includes(props.symbol)
    ? props.symbol
    : availableSymbols[0] ?? props.symbol;

  const activeTick = useMemo(() => {
    const ticks = paper?.ticks ?? [];
    if (ticks.length === 0) return null;
    const mappedTok = paper?.symbol_tokens?.[activeSymbol];
    if (mappedTok !== undefined) {
      return ticks.find((t) => t.instrument_token === mappedTok) ?? ticks[0];
    }
    return ticks.find((t) => String(t.instrument_token) === activeSymbol) ?? ticks[0];
  }, [paper, activeSymbol]);

  const activeSamples = props.priceHistory[activeSymbol];
  const syncedSamples = useMemo(() => {
    return syncSamplesWithTick(activeSamples ?? [], activeTick, 120);
  }, [activeSamples, activeTick]);
  const chart = useMemo(() => {
    return computeIntradayChart(syncedSamples, 460, 134);
  }, [syncedSamples]);

  useEffect(() => {
    setHoverIdx(null);
  }, [activeSymbol]);

  const depth = useMemo(() => {
    return computeDepthMetrics(activeTick?.bids ?? [], activeTick?.asks ?? []);
  }, [activeTick]);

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

  const inspectedPt =
    chart && hoverIdx !== null && chart.points[hoverIdx] ? chart.points[hoverIdx] : null;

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

  return (
    <div id="panel-l2" role="tabpanel" aria-labelledby="tab-l2" className="flex flex-col gap-3">
      {/* Asymmetric 3-Column Execution Desk */}
      <div className="th-desk-grid">
        {/* COLUMN 1: Market Microstructure (Symbol, Intraday LTP/VWAP Chart, Imbalance, 5-Level L2) */}
        <section className="th-panel">
          <div className="th-panel-header">
            <div className="flex items-center gap-2 min-w-0">
              <span className="th-panel-title">
                <IconLayers size={13} />
                L2 Book
              </span>
              {availableSymbols.length > 0 ? (
                <select
                  aria-label="Active symbol"
                  value={activeSymbol}
                  onChange={(e) => props.setSymbol(e.target.value)}
                  className="th-select font-mono-num font-semibold !h-[26px] !py-0 !w-auto max-w-[175px]"
                >
                  {availableSymbols.map((s) => (
                    <option key={s} value={s}>
                      {s}
                    </option>
                  ))}
                </select>
              ) : (
                <span className="th-badge">{props.symbol}</span>
              )}
            </div>

            <div className="flex items-center gap-2 shrink-0">
              {chart && (
                <span
                  className={`th-badge ${chart.vwapDeltaBps >= 0 ? 'th-badge-bid' : 'th-badge-ask'}`}
                  title="LTP deviation vs running session VWAP"
                >
                  VWAP {chart.vwapDeltaBps >= 0 ? '+' : ''}
                  {chart.vwapDeltaBps} bps
                </span>
              )}
              <div className="text-right">
                <span className="text-[12px] text-[#71717A] mr-1.5">LTP</span>
                <span className="font-mono-num text-[16px] font-semibold text-[#F4F4F5]">
                  {activeTick ? formatPriceE4Inr(activeTick.last_price) : '—'}
                </span>
              </div>
            </div>
          </div>

          <div className="th-panel-body">
            {/* Intraday LTP + Running VWAP Vector Chart */}
            <div className="rounded bg-[#09090B] border border-[rgba(255,255,255,0.07)] p-2">
              <div className="flex items-center justify-between gap-2 text-[12px] mb-1 flex-wrap">
                <div className="flex items-center gap-3 font-mono-num">
                  <span className="text-[#F4F4F5] inline-flex items-center gap-1.5">
                    <span className="inline-block w-2.5 h-[2px] bg-[#F4F4F5]" />
                    LTP{' '}
                    {inspectedPt
                      ? formatE4(inspectedPt.price)
                      : activeTick
                        ? formatE4(activeTick.last_price)
                        : '—'}
                  </span>
                  <span className="text-[#38BDF8] inline-flex items-center gap-1.5">
                    <span className="inline-block w-2.5 h-0 border-t-2 border-dashed border-[#38BDF8]" />
                    VWAP{' '}
                    {inspectedPt
                      ? formatE4(inspectedPt.vwap)
                      : chart
                        ? formatE4(chart.latestVwap)
                        : '—'}
                  </span>
                </div>
                <div className="font-mono-num text-[12px] text-[#71717A]">
                  {chart
                    ? `Range ${formatE4(chart.minPrice)} – ${formatE4(chart.maxPrice)}`
                    : 'Awaiting tick stream'}
                </div>
              </div>

              <svg
                viewBox="0 0 460 134"
                className="w-full h-[118px] block select-none"
                role="img"
                aria-label={`Intraday LTP and VWAP chart for ${activeSymbol}`}
                onMouseLeave={() => setHoverIdx(null)}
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
                          stroke="rgba(255,255,255,0.06)"
                          strokeDasharray="3 3"
                          strokeWidth="1"
                        />
                        <text
                          x={chart.width - 4}
                          y={g.y + 3}
                          textAnchor="end"
                          fill="#71717A"
                          fontSize="9.5"
                          fontFamily="var(--font-mono)"
                        >
                          {formatE4(g.priceE4)}
                        </text>
                      </g>
                    ))}

                    <path d={chart.ltpAreaPath} fill="rgba(244, 244, 245, 0.045)" />
                    <path
                      d={chart.vwapPath}
                      fill="none"
                      stroke="#38BDF8"
                      strokeWidth="1.35"
                      strokeDasharray="4 3"
                    />
                    <path
                      d={chart.ltpPath}
                      fill="none"
                      stroke="#F4F4F5"
                      strokeWidth="1.6"
                      strokeLinejoin="round"
                    />

                    {/* Endpoint beacon + right price pill */}
                    <circle
                      cx={chart.lastPt.x}
                      cy={chart.lastPt.ltpY}
                      r="3"
                      fill="#F4F4F5"
                      stroke="#09090B"
                      strokeWidth="1.2"
                    />

                    {inspectedPt && (
                      <g>
                        <line
                          x1={inspectedPt.x}
                          y1="8"
                          x2={inspectedPt.x}
                          y2={chart.bottomY}
                          stroke="rgba(255,255,255,0.28)"
                          strokeDasharray="2 2"
                          strokeWidth="1"
                        />
                        <circle cx={inspectedPt.x} cy={inspectedPt.ltpY} r="3.5" fill="#F4F4F5" />
                        <circle cx={inspectedPt.x} cy={inspectedPt.vwapY} r="3" fill="#38BDF8" />
                      </g>
                    )}
                  </>
                ) : (
                  <text
                    x="230"
                    y="70"
                    textAnchor="middle"
                    fill="#71717A"
                    fontSize="11"
                    fontFamily="var(--font-sans)"
                  >
                    Waiting for L2 tick samples…
                  </text>
                )}
              </svg>
            </div>

            {/* Spread & 5-Level Order Book Imbalance Strip */}
            <div className="flex flex-col gap-1.5 px-0.5">
              <div className="flex items-center justify-between text-[12px] font-mono-num">
                <span className="text-[#34D399]">
                  BID {depth.bidSharePct}% ({groupIndianInteger(depth.totalBidQty)})
                </span>
                <span className="text-[#A1A1AA]">
                  Spread{' '}
                  <strong className="text-[#F4F4F5]">
                    {depth.spreadE4 !== null ? `₹${formatE4(depth.spreadE4)}` : '—'}
                  </strong>
                  {depth.spreadBps !== null ? ` · ${depth.spreadBps} bps` : ''}
                </span>
                <span className="text-[#F87171]">
                  ({groupIndianInteger(depth.totalAskQty)}) {depth.askSharePct}% ASK
                </span>
              </div>
              <div className="h-1.5 w-full rounded-sm overflow-hidden flex bg-[#18181B]">
                <div
                  style={{
                    width: `${depth.bidSharePct}%`,
                    background: 'var(--bid-fg)',
                    opacity: 0.78,
                  }}
                />
                <div
                  style={{
                    width: `${depth.askSharePct}%`,
                    background: 'var(--ask-fg)',
                    opacity: 0.78,
                  }}
                />
              </div>
            </div>

            {/* 5-Level Proportional Depth Ladder (Click any price row to populate Limit Price) */}
            <div className="th-depth-grid">
              <div>
                <div className="th-depth-head">
                  <span>QTY (ORD)</span>
                  <span>BID ₹</span>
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
                        title={`Click to set Limit Price to ₹${pStr}`}
                      >
                        <span className="th-depth-bar-bid" style={{ width: `${b.widthPct}%` }} />
                        <span className="th-depth-cell text-[#A1A1AA]">
                          {groupIndianInteger(b.quantity)}{' '}
                          <span className="text-[#71717A]">({b.orders})</span>
                        </span>
                        <span className="th-depth-cell text-[#34D399] font-medium">{pStr}</span>
                      </button>
                    );
                  })}
                </div>
              </div>

              <div>
                <div className="th-depth-head">
                  <span>ASK ₹</span>
                  <span>QTY (ORD)</span>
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
                        title={`Click to set Limit Price to ₹${pStr}`}
                      >
                        <span className="th-depth-bar-ask" style={{ width: `${a.widthPct}%` }} />
                        <span className="th-depth-cell text-[#F87171] font-medium">{pStr}</span>
                        <span className="th-depth-cell text-[#A1A1AA]">
                          {groupIndianInteger(a.quantity)}{' '}
                          <span className="text-[#71717A]">({a.orders})</span>
                        </span>
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
            <div className="text-[12px] text-[#71717A] flex items-center justify-between pt-0.5">
              <span>Tip: Click any Bid/Ask level to load Limit Price</span>
              {activeTick && (
                <span className="font-mono-num">
                  Vol {groupIndianInteger(activeTick.volume)} · OI {groupIndianInteger(activeTick.oi)}
                </span>
              )}
            </div>
          </div>
        </section>

        {/* COLUMN 2: Precision Paper Order Ticket */}
        <section className="th-panel">
          <div className="th-panel-header">
            <h2 className="th-panel-title">
              <IconActivity size={13} />
              Paper Execution Ticket
            </h2>
            <span className="th-badge">
              <IconLock size={11} />
              {props.mode}
            </span>
          </div>

          <form className="th-panel-body justify-between" onSubmit={handleTicketSubmit}>
            <div className="flex flex-col gap-2.5">
              {/* Segmented BUY / SELL Toggle */}
              <div className="grid grid-cols-2 gap-1.5 p-1 rounded bg-[#09090B] border border-[rgba(255,255,255,0.08)]">
                <button
                  type="button"
                  aria-pressed={props.side === 'BUY'}
                  onClick={() => props.setSide('BUY')}
                  className="h-[30px] rounded-[4px] font-sans text-[12px] font-semibold cursor-pointer border transition-colors"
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
                  BUY / LONG
                </button>
                <button
                  type="button"
                  aria-pressed={props.side === 'SELL'}
                  onClick={() => props.setSide('SELL')}
                  className="h-[30px] rounded-[4px] font-sans text-[12px] font-semibold cursor-pointer border transition-colors"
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
                  SELL / SHORT
                </button>
              </div>

              {/* 5-Way Order Type Pill Tabs */}
              <div className="grid grid-cols-5 gap-1 bg-[#09090B] p-1 rounded border border-[rgba(255,255,255,0.08)]">
                {ORDER_TYPE_PILLS.map((ot) => {
                  const active = props.orderType === ot.id;
                  return (
                    <button
                      key={ot.id}
                      type="button"
                      title={ot.hint}
                      aria-pressed={active}
                      onClick={() => props.setOrderType(ot.id)}
                      className="h-[26px] rounded-[3px] font-mono-num text-[12px] font-medium cursor-pointer border"
                      style={
                        active
                          ? {
                              background: 'var(--bg-elevated)',
                              borderColor: 'var(--border-strong)',
                              color: 'var(--text-primary)',
                            }
                          : {
                              background: 'transparent',
                              borderColor: 'transparent',
                              color: 'var(--text-secondary)',
                            }
                      }
                    >
                      {ot.short}
                    </button>
                  );
                })}
              </div>

              {/* Instrument + Exchange Row */}
              <div className="grid grid-cols-3 gap-2">
                <div className="th-field col-span-2">
                  <label htmlFor="ticket-symbol" className="th-label">
                    <span>Instrument Symbol</span>
                  </label>
                  <input
                    id="ticket-symbol"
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
                        className="th-chip-btn !h-[21px] !px-1.5"
                      >
                        +{step}
                      </button>
                    ))}
                  </div>
                </div>
                <input
                  id="ticket-qty"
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
                  className={`grid gap-2 ${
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

              {/* Operator Thesis Note */}
              <div className="th-field">
                <label htmlFor="ticket-note" className="th-label">
                  <span>Order Thesis Note</span>
                  <span className="font-mono-num text-[#71717A]">{props.orderNote.length}/160</span>
                </label>
                <input
                  id="ticket-note"
                  value={props.orderNote}
                  onChange={(e) => props.setOrderNote(e.target.value)}
                  placeholder="Optional trade thesis or setup tag…"
                  maxLength={160}
                  className="th-input"
                />
              </div>
            </div>

            {/* Pre-Trade Ticket Summary + Submit CTA */}
            <div className="flex flex-col gap-2.5 pt-1">
              {props.killSwitchTripped && (
                <div
                  className="rounded px-2.5 py-1.5 text-[12px] flex items-center gap-2 border"
                  style={{
                    background: 'var(--warn-fill)',
                    borderColor: 'var(--warn-border)',
                    color: 'var(--warn-fg)',
                  }}
                >
                  <IconShieldAlert size={14} />
                  <span>Kill switch latched — only position-reducing orders allowed</span>
                </div>
              )}

              <div className="rounded bg-[#09090B] border border-[rgba(255,255,255,0.07)] px-2.5 py-2 text-[12px] flex flex-col gap-1">
                <div className="flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Est. Order Notional</span>
                  <span className="font-mono-num font-medium text-[#F4F4F5]">
                    {formatInrPaise(estNotionalPaise)}
                  </span>
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Pre-Trade Firewall</span>
                  <span
                    className={`font-mono-num inline-flex items-center gap-1 ${
                      props.killSwitchTripped ? 'text-[#FBBF24]' : 'text-[#34D399]'
                    }`}
                  >
                    <IconShield size={12} />
                    {props.killSwitchTripped ? 'FLATTEN-ONLY' : '6/6 GATES ARMED'}
                  </span>
                </div>
              </div>

              <button
                type="submit"
                disabled={props.submittingOrder || parsedQty <= 0 || !props.symbol.trim()}
                className={
                  willFirewallBlock
                    ? 'th-btn w-full h-[36px] font-mono-num font-semibold tracking-wide'
                    : `th-btn w-full ${props.side === 'BUY' ? 'th-btn-buy' : 'th-btn-sell'}`
                }
                style={
                  willFirewallBlock
                    ? {
                        background: 'rgba(239, 68, 68, 0.08)',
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
                  ? 'DISPATCHING…'
                  : willFirewallBlock
                    ? 'SUBMIT TO FIREWALL (WILL BLOCK)'
                    : `SIMULATE ${props.side} · ${props.orderType} (${groupIndianInteger(parsedQty)})`}
              </button>
            </div>
          </form>
        </section>

        {/* COLUMN 3: Paper Account & Risk Utilization Telemetry */}
        <section className="th-panel th-desk-account">
          <div className="th-panel-header">
            <h2 className="th-panel-title">
              <IconShield size={13} />
              Paper Portfolio & Risk
            </h2>
            <span className="th-badge">0-Paisa Exact</span>
          </div>

          <div className="th-panel-body justify-between">
            <div className="flex flex-col gap-3">
              {/* Hero Net Equity */}
              <div className="rounded bg-[#09090B] border border-[rgba(255,255,255,0.08)] p-3">
                <div className="text-[12px] text-[#A1A1AA] flex items-center justify-between">
                  <span>Net Portfolio Equity</span>
                  <span
                    className={`font-mono-num text-[12px] ${
                      totalPnlPaise >= 0 ? 'text-[#34D399]' : 'text-[#F87171]'
                    }`}
                  >
                    {formatInrPaise(totalPnlPaise, true)} net
                  </span>
                </div>
                <div className="font-mono-num text-[22px] font-semibold text-[#F4F4F5] mt-1">
                  {formatInrPaise(paper?.equity_paise ?? 100_000_000)}
                </div>
              </div>

              {/* Realized vs Unrealized MTM Split */}
              <div className="grid grid-cols-2 gap-2">
                <div className="rounded bg-[#18181B] border border-[rgba(255,255,255,0.07)] p-2.5">
                  <div className="text-[12px] text-[#A1A1AA]">Realized P&L</div>
                  <div
                    className={`font-mono-num text-[14px] font-semibold mt-0.5 ${
                      (paper?.realized_pnl_paise ?? 0) >= 0 ? 'text-[#34D399]' : 'text-[#F87171]'
                    }`}
                  >
                    {formatInrPaise(paper?.realized_pnl_paise ?? 0, true)}
                  </div>
                </div>
                <div className="rounded bg-[#18181B] border border-[rgba(255,255,255,0.07)] p-2.5">
                  <div className="text-[12px] text-[#A1A1AA]">Unrealized MTM</div>
                  <div
                    className={`font-mono-num text-[14px] font-semibold mt-0.5 ${
                      (paper?.unrealized_mtm_paise ?? 0) >= 0 ? 'text-[#34D399]' : 'text-[#F87171]'
                    }`}
                  >
                    {formatInrPaise(paper?.unrealized_mtm_paise ?? 0, true)}
                  </div>
                </div>
              </div>

              {/* Structured Key-Value Ledger */}
              <div className="flex flex-col divide-y divide-[rgba(255,255,255,0.06)] text-[12px]">
                <div className="py-1.5 flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Available Cash</span>
                  <span className="font-mono-num text-[#F4F4F5]">
                    {formatInrPaise(paper?.cash_paise ?? 100_000_000)}
                  </span>
                </div>
                <div className="py-1.5 flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Statutory Fees Paid</span>
                  <span className="font-mono-num text-[#A1A1AA]">
                    {formatInrPaise(paper?.fees_paid_paise ?? 0)}
                  </span>
                </div>
                <div className="py-1.5 flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Open Positions</span>
                  <span className="font-mono-num text-[#F4F4F5]">{openPositions.length}</span>
                </div>
                <div className="py-1.5 flex items-center justify-between">
                  <span className="text-[#A1A1AA]">Resting Orders / Fills</span>
                  <span className="font-mono-num text-[#F4F4F5]">
                    {openOrders.length} / {recentFills.length}
                  </span>
                </div>
              </div>
            </div>

            {/* Daily Loss Cap Utilization Meter */}
            <div className="rounded bg-[#09090B] border border-[rgba(255,255,255,0.07)] p-2.5 flex flex-col gap-1.5">
              <div className="flex items-center justify-between text-[12px]">
                <span className="text-[#A1A1AA]">Daily Loss Cap Buffer</span>
                <span className="font-mono-num text-[#F4F4F5]">
                  {formatInrPaise(lossUsedPaise)} / {formatInrPaise(lossCapPaise)} ({lossUtilPct}%)
                </span>
              </div>
              <div className="h-1.5 w-full rounded bg-[#18181B] overflow-hidden">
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

      {/* UNIFIED BOTTOM EXECUTION BLOTTER (Eliminates Stacked Empty Wireframe Tables) */}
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
              <span>Open / Pending Orders</span>
              <span className="font-mono-num text-[12px] text-[#A1A1AA]">({openOrders.length})</span>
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
              <span>Open Positions</span>
              <span className="font-mono-num text-[12px] text-[#A1A1AA]">({openPositions.length})</span>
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
              <span>Recent Fills & Statutory Fees</span>
              <span className="font-mono-num text-[12px] text-[#A1A1AA]">({recentFills.length})</span>
            </button>
          </div>

          <span className="text-[12px] text-[#71717A] hidden sm:inline">
            Post-April 2026 NSE/NFO STT & Statutory Fee Schedule
          </span>
        </div>

        {/* Blotter Tab 1: Open / Pending Resting Orders */}
        {blotterTab === 'orders' && (
          <div
            id="blotter-panel-orders"
            role="tabpanel"
            aria-labelledby="blotter-tab-orders"
            className="th-table-wrap"
          >
            {openOrders.length === 0 ? (
              <div className="th-empty-state">
                <IconLayers size={18} />
                <div className="text-[12px] text-[#A1A1AA] font-medium">No active resting orders</div>
                <div className="text-[12px] text-[#71717A]">
                  Submit a LIMIT, SL, SL-M, or TRAIL order to park resting liquidity in the L2 book.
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
                    <th className="num">Trigger / Trail ₹</th>
                    <th>Thesis Note</th>
                    <th className="num">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {openOrders.map((o) => {
                    const isEditing = editingId === o.order_id;
                    return (
                      <tr key={o.order_id}>
                        <td className="font-mono-num text-[#A1A1AA]">{o.order_id}</td>
                        <td className="font-mono-num font-medium">
                          {o.symbol}{' '}
                          <span className="text-[#71717A] font-normal">· {o.exchange}</span>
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
                                <span className="text-[#71717A]">
                                  {' '}
                                  (±{formatE4(o.trailing_offset_e4)})
                                </span>
                              )}
                            </span>
                          ) : (
                            '—'
                          )}
                        </td>
                        <td className="text-[#A1A1AA] max-w-[220px] truncate">{o.note || '—'}</td>
                        <td className="num">
                          <div className="inline-flex items-center gap-1.5 justify-end">
                            {isEditing ? (
                              <>
                                <button
                                  type="button"
                                  onClick={() => void commitModify(o.order_id)}
                                  className="th-chip-btn !text-[#34D399] !border-[rgba(52,211,153,0.35)]"
                                >
                                  Save
                                </button>
                                <button
                                  type="button"
                                  onClick={() => setEditingId(null)}
                                  className="th-chip-btn"
                                >
                                  <IconX size={12} />
                                </button>
                              </>
                            ) : (
                              <>
                                <button
                                  type="button"
                                  onClick={() => startModify(o)}
                                  className="th-chip-btn inline-flex items-center gap-1"
                                  title="Modify resting order"
                                >
                                  <IconEdit size={11} />
                                  Modify
                                </button>
                                <button
                                  type="button"
                                  onClick={() => void props.onCancelOrder(o.order_id)}
                                  className="th-chip-btn !text-[#F87171] !border-[rgba(248,113,113,0.3)]"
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

        {/* Blotter Tab 2: Open Positions */}
        {blotterTab === 'positions' && (
          <div
            id="blotter-panel-positions"
            role="tabpanel"
            aria-labelledby="blotter-tab-positions"
            className="th-table-wrap"
          >
            {openPositions.length === 0 ? (
              <div className="th-empty-state">
                <IconActivity size={18} />
                <div className="text-[12px] text-[#A1A1AA] font-medium">Flat book — 0 open positions</div>
                <div className="text-[12px] text-[#71717A]">
                  Executed paper fills accumulate FIFO cost basis here with live L2 mark-to-market.
                </div>
              </div>
            ) : (
              <table className="th-table">
                <thead>
                  <tr>
                    <th>Symbol</th>
                    <th>Direction</th>
                    <th className="num">Net Qty</th>
                    <th className="num">Avg Entry ₹</th>
                    <th className="num">Mark LTP ₹</th>
                    <th className="num">Unrealized MTM</th>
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
                          className={`num font-medium ${
                            mtmPaise >= 0 ? '!text-[#34D399]' : '!text-[#F87171]'
                          }`}
                        >
                          {formatInrPaise(mtmPaise, true)}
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
                            title="Submit offsetting MARKET order to flatten position"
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

        {/* Blotter Tab 3: Recent Fills & Post-April 2026 Statutory Fee Breakdown */}
        {blotterTab === 'fills' && (
          <div
            id="blotter-panel-fills"
            role="tabpanel"
            aria-labelledby="blotter-tab-fills"
            className="th-table-wrap"
          >
            {recentFills.length === 0 ? (
              <div className="th-empty-state">
                <IconShield size={18} />
                <div className="text-[12px] text-[#A1A1AA] font-medium">No paper fills recorded</div>
                <div className="text-[12px] text-[#71717A]">
                  Every simulated fill itemizes L2 depth slippage, brokerage, STT, exchange txn, SEBI, stamp & 18% GST.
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
                    <th className="num">Avg Fill ₹</th>
                    <th className="num">Slippage ₹</th>
                    <th className="num">Brokerage</th>
                    <th className="num">STT</th>
                    <th className="num">Txn+SEBI+Stamp+GST</th>
                    <th className="num">Total Fee</th>
                    <th>Thesis Note</th>
                  </tr>
                </thead>
                <tbody>
                  {recentFills.map((f, idx) => {
                    const otherFees =
                      f.exchange_txn_paise + f.sebi_paise + f.stamp_duty_paise + f.gst_paise;
                    return (
                      <tr key={`${f.client_order_id}-${idx}`}>
                        <td className="font-mono-num text-[#A1A1AA]">{f.client_order_id}</td>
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
                        <td className="num text-[#A1A1AA]">{formatE4(f.slippage_raw)}</td>
                        <td className="num">{formatInrPaise(f.brokerage_paise)}</td>
                        <td className="num">{formatInrPaise(f.stt_paise)}</td>
                        <td className="num">{formatInrPaise(otherFees)}</td>
                        <td className="num font-medium">{formatInrPaise(f.fees_paise)}</td>
                        <td className="text-[#A1A1AA] max-w-[200px] truncate">{f.note || '—'}</td>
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
