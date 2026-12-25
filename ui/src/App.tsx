import { useCallback, useEffect, useMemo, useState } from 'react';
import { apiFetch, captureTokenFromHash, formatE4, formatInr, formatPaise } from './api';
import type { AuditReport, GexResponse, HealthResponse, PaperResponse, RiskFeedResponse } from './types';

type Tab = 'l2' | 'gex' | 'risk' | 'audit';

export default function App() {
  const [token, setToken] = useState<string | null>(null);
  const [tab, setTab] = useState<Tab>('l2');
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [paper, setPaper] = useState<PaperResponse | null>(null);
  const [risk, setRisk] = useState<RiskFeedResponse | null>(null);
  const [gex, setGex] = useState<GexResponse | null>(null);
  const [audit, setAudit] = useState<AuditReport | null>(null);
  const [statusMsg, setStatusMsg] = useState<string>('');
  const [errorMsg, setErrorMsg] = useState<string>('');

  // Quick Paper Order form state
  const [symbol, setSymbol] = useState('NIFTY26DECCE');
  const [side, setSide] = useState<'BUY' | 'SELL'>('BUY');
  const [orderType, setOrderType] = useState<'MARKET' | 'LIMIT'>('MARKET');
  const [qty, setQty] = useState('10');
  const [limitPrice, setLimitPrice] = useState('');

  useEffect(() => {
    setToken(captureTokenFromHash());
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const [h, p, r] = await Promise.all([
        apiFetch<HealthResponse>('/api/health'),
        apiFetch<PaperResponse>('/api/paper'),
        apiFetch<RiskFeedResponse>('/api/risk/feed'),
      ]);
      setHealth(h);
      setPaper(p);
      setRisk(r);
      setErrorMsg('');
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  }, []);

  const refreshGex = useCallback(async () => {
    try {
      setGex(await apiFetch<GexResponse>('/api/gex'));
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  }, []);

  const refreshAudit = useCallback(async () => {
    try {
      setAudit(await apiFetch<AuditReport>('/api/audit'));
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  }, []);

  useEffect(() => {
    if (!token) return;
    void refreshAll();
    void refreshGex();
    void refreshAudit();

    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const ws = new WebSocket(`${proto}//${window.location.host}/ws/stream?token=${encodeURIComponent(token)}`);
    ws.onmessage = () => {
      void refreshAll();
    };
    const timer = window.setInterval(() => {
      void refreshAll();
    }, 1500);
    return () => {
      ws.close();
      window.clearInterval(timer);
    };
  }, [token, refreshAll, refreshGex, refreshAudit]);

  const submitPaperOrder = async () => {
    setStatusMsg('');
    setErrorMsg('');
    try {
      const body: Record<string, unknown> = {
        exchange: 'NFO',
        symbol: symbol.trim(),
        side,
        order_type: orderType,
        product: 'NRML',
        quantity: Number.parseInt(qty, 10) || 1,
      };
      if (orderType === 'LIMIT' && limitPrice.trim()) {
        body.limit_price = limitPrice.trim();
      }
      const res = await apiFetch<{ status: string; rule?: string; reason?: string; filled_qty?: number }>(
        '/api/paper/order',
        { method: 'POST', body: JSON.stringify(body) },
      );
      setStatusMsg(
        res.status === 'blocked'
          ? `BLOCKED [${res.rule}]: ${res.reason}`
          : `SIMULATED FILL: qty=${res.filled_qty ?? 0}`,
      );
      await refreshAll();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  };

  const triggerKillSwitch = async () => {
    try {
      await apiFetch('/api/risk/kill-switch', { method: 'POST' });
      setStatusMsg('KILL SWITCH LATCHED — risk-increasing orders blocked');
      await refreshAll();
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  };

  const uploadCsv = async (file: File) => {
    try {
      const text = await file.text();
      const rep = await apiFetch<AuditReport>('/api/audit/csv', {
        method: 'POST',
        headers: { 'Content-Type': 'text/csv' },
        body: text,
      });
      setAudit(rep);
      setStatusMsg(`Loaded CSV (${rep.round_trip_count} round-trips)`);
    } catch (e) {
      setErrorMsg(e instanceof Error ? e.message : String(e));
    }
  };

  if (!token) {
    return (
      <div className="min-h-screen bg-[#09090B] flex items-center justify-center p-6">
        <div className="bg-[#111114] border border-[#27272A] p-6 max-w-md w-full">
          <h1 className="font-mono text-lg font-semibold tracking-widest">TAPEHELM</h1>
          <p className="text-[#A1A1AA] text-sm mt-2">
            Missing session token. Open the authenticated localhost URL printed by{' '}
            <code className="text-[#FAFAFA]">tapehelm up</code>.
          </p>
        </div>
      </div>
    );
  }

  return (
    <div className="min-h-screen bg-[#09090B] text-[#FAFAFA] flex flex-col">
      {/* Top Status Bar */}
      <header className="bg-[#111114] border-b border-[#27272A] px-4 py-2.5 flex items-center justify-between gap-4">
        <div className="flex items-center gap-4">
          <span className="font-mono font-bold tracking-widest text-sm">TAPEHELM</span>
          <span
            className={`font-mono text-xs px-2 py-0.5 border ${
              health?.authenticated
                ? 'border-[#10B981] text-[#10B981]'
                : 'border-[#EF4444] text-[#EF4444]'
            }`}
          >
            {health?.authenticated ? `KITE OK (${health.user_id ?? '-'})` : 'KITE OFFLINE'}
          </span>
          <span className="font-mono text-xs px-2 py-0.5 border border-[#27272A] text-[#A1A1AA]">
            {health?.mode ?? 'PAPER_ONLY'}
          </span>
          <span className="font-mono text-xs text-[#A1A1AA] tabular-nums">
            WAL #{health?.wal_seq ?? 0}
          </span>
        </div>

        <div className="flex items-center gap-3">
          {health?.kill_switch_tripped && (
            <span className="font-mono text-xs text-[#EF4444] border border-[#EF4444] px-2 py-0.5">
              LATCHED
            </span>
          )}
          <button
            onClick={() => void triggerKillSwitch()}
            className="font-mono text-xs font-bold px-3 py-1.5 bg-[#EF4444] text-[#09090B] hover:opacity-90"
          >
            KILL SWITCH
          </button>
        </div>
      </header>

      {health?.session_nudge && (
        <div className="bg-[#111114] border-b border-[#EF4444] px-4 py-1.5 font-mono text-xs text-[#EF4444]">
          {health.session_nudge}
        </div>
      )}

      {/* Navigation Tabs */}
      <nav className="border-b border-[#27272A] px-4 flex gap-1 bg-[#09090B]">
        {(
          [
            ['l2', 'L2 Shadow Broker'],
            ['gex', 'Greeks & GEX'],
            ['risk', 'AI Risk Kernel'],
            ['audit', 'Counterfactual Autopsy'],
          ] as [Tab, string][]
        ).map(([id, label]) => (
          <button
            key={id}
            onClick={() => setTab(id)}
            className={`px-3 py-2 text-xs font-mono border-b-2 ${
              tab === id
                ? 'border-[#FAFAFA] text-[#FAFAFA]'
                : 'border-transparent text-[#A1A1AA] hover:text-[#FAFAFA]'
            }`}
          >
            {label}
          </button>
        ))}
      </nav>

      {(statusMsg || errorMsg) && (
        <div
          className={`px-4 py-1.5 font-mono text-xs border-b border-[#27272A] ${
            errorMsg ? 'text-[#EF4444]' : 'text-[#A1A1AA]'
          }`}
        >
          {errorMsg || statusMsg}
        </div>
      )}

      <main className="p-4 flex-1 max-w-[1440px] w-full mx-auto">
        {tab === 'l2' && (
          <L2View
            paper={paper}
            symbol={symbol}
            setSymbol={setSymbol}
            side={side}
            setSide={setSide}
            orderType={orderType}
            setOrderType={setOrderType}
            qty={qty}
            setQty={setQty}
            limitPrice={limitPrice}
            setLimitPrice={setLimitPrice}
            onSubmit={() => void submitPaperOrder()}
          />
        )}
        {tab === 'gex' && <GexView gex={gex} onRefresh={() => void refreshGex()} />}
        {tab === 'risk' && <RiskView risk={risk} />}
        {tab === 'audit' && <AuditView audit={audit} onUploadCsv={(f) => void uploadCsv(f)} />}
      </main>
    </div>
  );
}

function L2View(props: {
  paper: PaperResponse | null;
  symbol: string;
  setSymbol: (v: string) => void;
  side: 'BUY' | 'SELL';
  setSide: (v: 'BUY' | 'SELL') => void;
  orderType: 'MARKET' | 'LIMIT';
  setOrderType: (v: 'MARKET' | 'LIMIT') => void;
  qty: string;
  setQty: (v: string) => void;
  limitPrice: string;
  setLimitPrice: (v: string) => void;
  onSubmit: () => void;
}) {
  const { paper } = props;
  const activeTick = paper?.ticks?.[0] ?? null;

  return (
    <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
      {/* 5-Level Depth Ladder */}
      <section className="bg-[#111114] border border-[#27272A] p-4">
        <div className="flex items-center justify-between mb-3">
          <h2 className="font-mono text-xs uppercase text-[#A1A1AA]">5-Level L2 Depth</h2>
          <span className="font-mono text-xs tabular-nums">
            LTP {activeTick ? formatE4(activeTick.last_price) : '-'}
          </span>
        </div>
        <div className="grid grid-cols-2 gap-3 font-mono text-xs tabular-nums">
          <div>
            <div className="text-[#A1A1AA] border-b border-[#27272A] pb-1 mb-1 flex justify-between">
              <span>BID</span>
              <span>QTY/ORD</span>
            </div>
            {(activeTick?.bids ?? []).map((b, i) => (
              <div key={i} className="flex justify-between py-0.5">
                <span className="text-[#10B981]">{formatE4(b.price)}</span>
                <span className="text-[#A1A1AA]">
                  {b.quantity}/{b.orders}
                </span>
              </div>
            ))}
          </div>
          <div>
            <div className="text-[#A1A1AA] border-b border-[#27272A] pb-1 mb-1 flex justify-between">
              <span>ASK</span>
              <span>QTY/ORD</span>
            </div>
            {(activeTick?.asks ?? []).map((a, i) => (
              <div key={i} className="flex justify-between py-0.5">
                <span className="text-[#EF4444]">{formatE4(a.price)}</span>
                <span className="text-[#A1A1AA]">
                  {a.quantity}/{a.orders}
                </span>
              </div>
            ))}
          </div>
        </div>
      </section>

      {/* Quick Paper Order Simulator */}
      <section className="bg-[#111114] border border-[#27272A] p-4 flex flex-col gap-3">
        <h2 className="font-mono text-xs uppercase text-[#A1A1AA]">Paper Order Simulator</h2>
        <input
          value={props.symbol}
          onChange={(e) => props.setSymbol(e.target.value)}
          placeholder="Symbol"
          className="bg-[#09090B] border border-[#27272A] px-2.5 py-1.5 font-mono text-xs"
        />
        <div className="grid grid-cols-2 gap-2">
          <select
            value={props.side}
            onChange={(e) => props.setSide(e.target.value as 'BUY' | 'SELL')}
            className="bg-[#09090B] border border-[#27272A] px-2.5 py-1.5 font-mono text-xs"
          >
            <option value="BUY">BUY</option>
            <option value="SELL">SELL</option>
          </select>
          <select
            value={props.orderType}
            onChange={(e) => props.setOrderType(e.target.value as 'MARKET' | 'LIMIT')}
            className="bg-[#09090B] border border-[#27272A] px-2.5 py-1.5 font-mono text-xs"
          >
            <option value="MARKET">MARKET</option>
            <option value="LIMIT">LIMIT</option>
          </select>
        </div>
        <div className="grid grid-cols-2 gap-2">
          <input
            value={props.qty}
            onChange={(e) => props.setQty(e.target.value)}
            placeholder="Qty"
            className="bg-[#09090B] border border-[#27272A] px-2.5 py-1.5 font-mono text-xs tabular-nums"
          />
          <input
            value={props.limitPrice}
            onChange={(e) => props.setLimitPrice(e.target.value)}
            disabled={props.orderType === 'MARKET'}
            placeholder="Limit price"
            className="bg-[#09090B] border border-[#27272A] px-2.5 py-1.5 font-mono text-xs tabular-nums disabled:opacity-40"
          />
        </div>
        <button
          onClick={props.onSubmit}
          className={`font-mono text-xs font-bold py-2 ${
            props.side === 'BUY' ? 'bg-[#10B981] text-[#09090B]' : 'bg-[#EF4444] text-[#09090B]'
          }`}
        >
          SIMULATE {props.side} (DRY-RUN)
        </button>
      </section>

      {/* Account Summary */}
      <section className="bg-[#111114] border border-[#27272A] p-4 font-mono text-xs tabular-nums space-y-2">
        <h2 className="uppercase text-[#A1A1AA] mb-2">Paper Account</h2>
        <div className="flex justify-between">
          <span className="text-[#A1A1AA]">Cash</span>
          <span>{formatPaise(paper?.cash_paise ?? 0)}</span>
        </div>
        <div className="flex justify-between">
          <span className="text-[#A1A1AA]">Realized P&L</span>
          <span className={(paper?.realized_pnl_paise ?? 0) >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}>
            {formatPaise(paper?.realized_pnl_paise ?? 0)}
          </span>
        </div>
        <div className="flex justify-between">
          <span className="text-[#A1A1AA]">Unrealized MTM</span>
          <span className={(paper?.unrealized_mtm_paise ?? 0) >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}>
            {formatPaise(paper?.unrealized_mtm_paise ?? 0)}
          </span>
        </div>
        <div className="flex justify-between">
          <span className="text-[#A1A1AA]">Fees Paid</span>
          <span className="text-[#A1A1AA]">{formatPaise(paper?.fees_paid_paise ?? 0)}</span>
        </div>
        <div className="flex justify-between border-t border-[#27272A] pt-2 font-semibold">
          <span>Equity</span>
          <span>{formatPaise(paper?.equity_paise ?? 0)}</span>
        </div>
      </section>

      {/* Positions & Fills */}
      <section className="bg-[#111114] border border-[#27272A] p-4 lg:col-span-3">
        <h2 className="font-mono text-xs uppercase text-[#A1A1AA] mb-2">
          Open Positions & Recent Fills (Post-April 2026 Fee Breakdown)
        </h2>
        <div className="overflow-x-auto font-mono text-xs tabular-nums">
          <table className="w-full text-left">
            <thead className="text-[#A1A1AA] border-b border-[#27272A]">
              <tr>
                <th className="py-1 pr-3">Symbol</th>
                <th className="py-1 pr-3">Side</th>
                <th className="py-1 pr-3">Qty</th>
                <th className="py-1 pr-3">Fill</th>
                <th className="py-1 pr-3">Slippage</th>
                <th className="py-1 pr-3">Brokerage</th>
                <th className="py-1 pr-3">STT</th>
                <th className="py-1 pr-3">Txn+SEBI+Stamp+GST</th>
                <th className="py-1">Total Fee</th>
              </tr>
            </thead>
            <tbody>
              {(paper?.recent_fills ?? []).map((f) => (
                <tr key={f.client_order_id} className="border-b border-[#27272A]/60">
                  <td className="py-1 pr-3">{f.symbol}</td>
                  <td className={`py-1 pr-3 ${f.side === 'BUY' ? 'text-[#10B981]' : 'text-[#EF4444]'}`}>
                    {f.side}
                  </td>
                  <td className="py-1 pr-3">{f.filled_qty}</td>
                  <td className="py-1 pr-3">{formatE4(f.avg_fill_price_e4)}</td>
                  <td className="py-1 pr-3">{formatE4(f.slippage_raw)}</td>
                  <td className="py-1 pr-3">{formatPaise(f.brokerage_paise)}</td>
                  <td className="py-1 pr-3">{formatPaise(f.stt_paise)}</td>
                  <td className="py-1 pr-3">
                    {formatPaise(f.exchange_txn_paise + f.sebi_paise + f.stamp_duty_paise + f.gst_paise)}
                  </td>
                  <td className="py-1">{formatPaise(f.fees_paise)}</td>
                </tr>
              ))}
              {(paper?.recent_fills?.length ?? 0) === 0 && (
                <tr>
                  <td colSpan={9} className="py-2 text-[#A1A1AA]">
                    No paper fills yet.
                  </td>
                </tr>
              )}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}

function GexView({ gex, onRefresh }: { gex: GexResponse | null; onRefresh: () => void }) {
  const maxAbs = useMemo(() => {
    if (!gex?.rows?.length) return 1;
    return Math.max(1, ...gex.rows.map((r) => Math.abs(r.net_gex_inr)));
  }, [gex]);

  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 md:grid-cols-5 gap-3 font-mono text-xs tabular-nums">
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">Spot</div>
          <div className="text-base mt-1">{gex ? formatE4(gex.spot_price) : '-'}</div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">Net GEX (INR / 1%)</div>
          <div
            className={`text-base mt-1 ${(gex?.total_net_gex_inr ?? 0) >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}`}
          >
            {gex ? formatInr(gex.total_net_gex_inr) : '-'}
          </div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">Zero-Gamma Flip</div>
          <div className="text-base mt-1">
            {gex?.gamma_flip_price ? formatE4(gex.gamma_flip_price) : 'none'}
          </div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">Top Call Wall</div>
          <div className="text-base mt-1 text-[#10B981]">
            {gex?.top_call_wall ? `${formatE4(gex.top_call_wall[0])}` : '-'}
          </div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3 flex items-center justify-between">
          <div>
            <div className="text-[#A1A1AA]">Top Put Wall</div>
            <div className="text-base mt-1 text-[#EF4444]">
              {gex?.top_put_wall ? `${formatE4(gex.top_put_wall[0])}` : '-'}
            </div>
          </div>
          <button onClick={onRefresh} className="border border-[#27272A] px-2 py-1 text-xs hover:border-[#FAFAFA]">
            Refresh
          </button>
        </div>
      </div>

      {/* Inline SVG Horizontal Signed GEX Bars */}
      <section className="bg-[#111114] border border-[#27272A] p-4">
        <h2 className="font-mono text-xs uppercase text-[#A1A1AA] mb-3">Signed Dealer GEX by Strike</h2>
        <div className="space-y-1.5 font-mono text-xs tabular-nums">
          {(gex?.rows ?? []).map((r) => {
            const pct = Math.min(50, Math.round((Math.abs(r.net_gex_inr) / maxAbs) * 48));
            const pos = r.net_gex_inr >= 0;
            return (
              <div key={r.strike} className="grid grid-cols-12 items-center gap-2">
                <span className="col-span-2 text-right">{formatE4(r.strike)}</span>
                <svg className="col-span-7 h-4 w-full" viewBox="0 0 100 10" preserveAspectRatio="none">
                  <line x1="50" y1="0" x2="50" y2="10" stroke="#27272A" strokeWidth="0.6" />
                  <rect
                    x={pos ? 50 : 50 - pct}
                    y="2"
                    width={pct}
                    height="6"
                    fill={pos ? '#10B981' : '#EF4444'}
                  />
                </svg>
                <span className={`col-span-3 text-right ${pos ? 'text-[#10B981]' : 'text-[#EF4444]'}`}>
                  {formatInr(r.net_gex_inr)}
                </span>
              </div>
            );
          })}
        </div>
      </section>

      <section className="bg-[#111114] border border-[#27272A] p-4 overflow-x-auto">
        <table className="w-full text-left font-mono text-xs tabular-nums">
          <thead className="text-[#A1A1AA] border-b border-[#27272A]">
            <tr>
              <th className="py-1 pr-3">Strike</th>
              <th className="py-1 pr-3">Call OI</th>
              <th className="py-1 pr-3">Put OI</th>
              <th className="py-1 pr-3">Call IV</th>
              <th className="py-1 pr-3">Call Δ</th>
              <th className="py-1 pr-3">Gamma (e6)</th>
              <th className="py-1">Theta</th>
            </tr>
          </thead>
          <tbody>
            {(gex?.rows ?? []).map((r) => (
              <tr key={r.strike} className="border-b border-[#27272A]/60">
                <td className="py-1 pr-3">{formatE4(r.strike)}</td>
                <td className="py-1 pr-3">{r.call_oi.toLocaleString('en-IN')}</td>
                <td className="py-1 pr-3">{r.put_oi.toLocaleString('en-IN')}</td>
                <td className="py-1 pr-3">{(r.call_greeks.iv_bps / 100).toFixed(2)}%</td>
                <td className="py-1 pr-3">{(r.call_greeks.delta_e4 / 10000).toFixed(3)}</td>
                <td className="py-1 pr-3">{r.call_greeks.gamma_e6}</td>
                <td className="py-1">{(r.call_greeks.theta_e4 / 10000).toFixed(2)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    </div>
  );
}

function RiskView({ risk }: { risk: RiskFeedResponse | null }) {
  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 md:grid-cols-4 gap-3 font-mono text-xs tabular-nums">
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">Kill Switch</div>
          <div className={`text-base mt-1 ${risk?.kill_switch_tripped ? 'text-[#EF4444]' : 'text-[#10B981]'}`}>
            {risk?.kill_switch_tripped ? 'TRIPPED' : 'ARMED'}
          </div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">p50 Latency</div>
          <div className="text-base mt-1">{risk?.p50_ns ?? 0} ns</div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">p95 Latency</div>
          <div className="text-base mt-1">{risk?.p95_ns ?? 0} ns</div>
        </div>
        <div className="bg-[#111114] border border-[#27272A] p-3">
          <div className="text-[#A1A1AA]">p99 Latency</div>
          <div className="text-base mt-1">{risk?.p99_ns ?? 0} ns</div>
        </div>
      </div>

      <section className="bg-[#111114] border border-[#27272A] p-4 overflow-x-auto">
        <h2 className="font-mono text-xs uppercase text-[#A1A1AA] mb-2">Evaluated Order / Risk Feed</h2>
        <table className="w-full text-left font-mono text-xs tabular-nums">
          <thead className="text-[#A1A1AA] border-b border-[#27272A]">
            <tr>
              <th className="py-1 pr-3">Client ID</th>
              <th className="py-1 pr-3">Symbol</th>
              <th className="py-1 pr-3">Verdict</th>
              <th className="py-1 pr-3">Rule</th>
              <th className="py-1 pr-3">Latency</th>
              <th className="py-1">Reason</th>
            </tr>
          </thead>
          <tbody>
            {(risk?.events ?? []).map((ev, i) => (
              <tr key={`${ev.client_order_id}-${i}`} className="border-b border-[#27272A]/60">
                <td className="py-1 pr-3">{ev.client_order_id}</td>
                <td className="py-1 pr-3">{ev.symbol}</td>
                <td
                  className={`py-1 pr-3 font-semibold ${
                    ev.verdict === 'ALLOWED' ? 'text-[#10B981]' : 'text-[#EF4444]'
                  }`}
                >
                  {ev.verdict}
                </td>
                <td className="py-1 pr-3">{ev.rule ?? '-'}</td>
                <td className="py-1 pr-3">{ev.latency_ns} ns</td>
                <td className="py-1 text-[#A1A1AA]">{ev.reason ?? '-'}</td>
              </tr>
            ))}
            {(risk?.events?.length ?? 0) === 0 && (
              <tr>
                <td colSpan={6} className="py-2 text-[#A1A1AA]">
                  No risk verdicts recorded yet.
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </section>
    </div>
  );
}

function AuditView({ audit, onUploadCsv }: { audit: AuditReport | null; onUploadCsv: (f: File) => void }) {
  const curves = useMemo(() => {
    const rts = audit?.round_trips ?? [];
    if (rts.length === 0) return null;
    const actual: number[] = [0];
    const capped: number[] = [0];
    let a = 0;
    let c = 0;
    const dayPnl = new Map<string, number>();
    for (const rt of rts) {
      a += rt.net_pnl_paise;
      actual.push(a);
      const cur = dayPnl.get(rt.entry_date) ?? 0;
      if (cur > -300000) {
        c += rt.net_pnl_paise;
        dayPnl.set(rt.entry_date, cur + rt.net_pnl_paise);
      }
      capped.push(c);
    }
    const all = [...actual, ...capped];
    const minV = Math.min(...all);
    const maxV = Math.max(...all);
    const span = Math.max(1, maxV - minV);
    const toPts = (arr: number[]) =>
      arr
        .map((v, i) => {
          const x = (i / Math.max(1, arr.length - 1)) * 100;
          const y = 38 - ((v - minV) / span) * 34;
          return `${x.toFixed(1)},${y.toFixed(1)}`;
        })
        .join(' ');
    return { actualPts: toPts(actual), cappedPts: toPts(capped) };
  }, [audit]);

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3 bg-[#111114] border border-[#27272A] p-3">
        <div className="font-mono text-xs tabular-nums flex gap-5">
          <span>
            Net:{' '}
            <strong className={(audit?.net_pnl_paise ?? 0) >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}>
              {formatPaise(audit?.net_pnl_paise ?? 0)}
            </strong>
          </span>
          <span className="text-[#A1A1AA]">
            Fees: {formatPaise(audit?.total_fees_paise ?? 0)} ({((audit?.fee_drag_bps ?? 0) / 100).toFixed(2)}%)
          </span>
          <span className="text-[#EF4444]">
            Revenge: {audit?.revenge_trades ?? 0} (Size-ups: {audit?.size_up_trades ?? 0})
          </span>
        </div>
        <label className="font-mono text-xs border border-[#27272A] px-2.5 py-1 cursor-pointer hover:border-[#FAFAFA]">
          Upload Console CSV
          <input
            type="file"
            accept=".csv"
            className="hidden"
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) onUploadCsv(f);
            }}
          />
        </label>
      </div>

      <div className="grid grid-cols-1 md:grid-cols-3 gap-3 font-mono text-xs tabular-nums">
        {(audit?.counterfactuals ?? []).map((cf) => (
          <div key={cf.rule} className="bg-[#111114] border border-[#27272A] p-3">
            <div className="flex justify-between text-[#A1A1AA]">
              <span>{cf.rule}</span>
              <span>{cf.threshold}</span>
            </div>
            <div className="text-base mt-1">{formatPaise(cf.simulated_net_pnl_paise)}</div>
            <div className={`mt-1 ${cf.delta_paise >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}`}>
              Delta: {formatPaise(cf.delta_paise)} ({cf.kept_trades}/{cf.skipped_trades} kept/skip)
            </div>
          </div>
        ))}
      </div>

      {curves && (
        <section className="bg-[#111114] border border-[#27272A] p-4">
          <div className="flex justify-between font-mono text-xs mb-2">
            <span className="text-[#A1A1AA] uppercase">Equity Curve Comparison</span>
            <span className="flex gap-4">
              <span className="text-[#EF4444]">— Actual</span>
              <span className="text-[#10B981]">— DailyLossCap</span>
            </span>
          </div>
          <svg viewBox="0 0 100 40" className="w-full h-40">
            <polyline fill="none" stroke="#EF4444" strokeWidth="0.9" points={curves.actualPts} />
            <polyline fill="none" stroke="#10B981" strokeWidth="0.9" points={curves.cappedPts} />
          </svg>
        </section>
      )}

      <section className="bg-[#111114] border border-[#27272A] p-4 overflow-x-auto">
        <h2 className="font-mono text-xs uppercase text-[#A1A1AA] mb-2">Hourly Expectancy (IST)</h2>
        <table className="w-full text-left font-mono text-xs tabular-nums">
          <thead className="text-[#A1A1AA] border-b border-[#27272A]">
            <tr>
              <th className="py-1 pr-3">Hour</th>
              <th className="py-1 pr-3">Trades</th>
              <th className="py-1 pr-3">Net P&L</th>
              <th className="py-1">Expectancy</th>
            </tr>
          </thead>
          <tbody>
            {(audit?.hourly_buckets ?? []).map((b) => (
              <tr key={b.hour} className="border-b border-[#27272A]/60">
                <td className="py-1 pr-3">{String(b.hour).padStart(2, '0')}:00</td>
                <td className="py-1 pr-3">{b.trades}</td>
                <td className={`py-1 pr-3 ${b.net_pnl_paise >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}`}>
                  {formatPaise(b.net_pnl_paise)}
                </td>
                <td className={b.expectancy_paise >= 0 ? 'text-[#10B981]' : 'text-[#EF4444]'}>
                  {formatPaise(b.expectancy_paise)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </section>
    </div>
  );
}
