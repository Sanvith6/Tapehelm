import { useEffect, useMemo, useState } from 'react';
import type { RiskFeedResponse } from '../types';
import { formatLatencyNs, groupIndianInteger } from './Formatters';
import {
  IconCheck,
  IconCopy,
  IconShield,
  IconShieldAlert,
  IconTerminal,
  IconX,
} from './Icons';

interface RiskWorkspaceProps {
  risk: RiskFeedResponse | null;
  mode: string;
  onTriggerKillSwitch: () => Promise<void>;
  onFireTestOrder: () => Promise<void>;
}

type VerdictFilter = 'ALL' | 'ALLOWED' | 'BLOCKED';

const POLICIES = [
  'Live --confirm blocked',
  'Cross-zero sign-flip guard',
  'Client ID deduplication',
  'Rate limit ≤ 9 ops/s',
  'WAL crash re-latch',
] as const;

export function RiskWorkspace({
  risk,
  mode,
  onTriggerKillSwitch,
  onFireTestOrder,
}: RiskWorkspaceProps) {
  const [filter, setFilter] = useState<VerdictFilter>('ALL');
  const [query, setQuery] = useState('');
  const [firingTest, setFiringTest] = useState(false);
  const [guideOpen, setGuideOpen] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    if (!guideOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setGuideOpen(false);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [guideOpen]);

  const openAlgoUrl = `${window.location.origin}/api/v1`;
  const mcpCmd = 'tapehelm mcp config';
  const pySnippet = `import requests
resp = requests.post(
    "${openAlgoUrl}/placeorder",
    json={
        "apikey": "<SESSION_TOKEN>",
        "strategy": "orb_v1",
        "symbol": "INFY",
        "exchange": "NSE",
        "action": "BUY",
        "pricetype": "MARKET",
        "product": "MIS",
        "quantity": "1",
    },
    timeout=2,
)
print(resp.json())`;

  const copySnippet = async (key: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((cur) => (cur === key ? null : cur));
      }, 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts.
    }
  };

  const events = risk?.events ?? [];
  const latched = Boolean(risk?.kill_switch_tripped);

  const counts = useMemo(() => {
    let allowed = 0;
    let blocked = 0;
    for (const ev of events) {
      if (ev.verdict === 'ALLOWED') allowed += 1;
      else blocked += 1;
    }
    return { total: events.length, allowed, blocked };
  }, [events]);

  const filteredEvents = useMemo(() => {
    const q = query.trim().toLowerCase();
    return events.filter((ev) => {
      if (filter !== 'ALL' && ev.verdict !== filter) return false;
      if (!q) return true;
      return (
        ev.symbol.toLowerCase().includes(q) ||
        ev.client_order_id.toLowerCase().includes(q) ||
        (ev.rule ?? '').toLowerCase().includes(q) ||
        (ev.reason ?? '').toLowerCase().includes(q)
      );
    });
  }, [events, filter, query]);

  return (
    <div id="panel-risk" role="tabpanel" aria-labelledby="tab-risk" className="flex flex-col gap-3">
      {/* Firewall Status Banner + Latency KPI Cards */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-3">
        <div
          className="th-panel lg:col-span-5 p-4 flex flex-row items-center justify-between gap-3"
          style={{
            borderColor: latched ? 'var(--ask-border)' : 'var(--bid-border)',
          }}
        >
          <div className="flex items-start gap-3 min-w-0">
            <div
              className="p-2 rounded-md shrink-0 border"
              style={
                latched
                  ? {
                      background: 'var(--ask-fill)',
                      borderColor: 'var(--ask-border)',
                      color: 'var(--ask-fg)',
                    }
                  : {
                      background: 'var(--bid-fill)',
                      borderColor: 'var(--bid-border)',
                      color: 'var(--bid-fg)',
                    }
              }
            >
              {latched ? <IconShieldAlert size={20} /> : <IconShield size={20} />}
            </div>
            <div className="min-w-0">
              <div
                className="text-[14px] font-semibold tracking-[-0.01em]"
                style={{ color: latched ? 'var(--ask-fg)' : 'var(--bid-fg)' }}
              >
                {latched ? 'Kill Switch Latched — Flatten Only' : 'Firewall Armed'}
              </div>
              <div className="text-[12px] mt-0.5" style={{ color: 'var(--text-secondary)' }}>
                {latched
                  ? 'Persisted to WAL across restarts. Risk-increasing orders are blocked.'
                  : 'All 6 pre-trade gates actively guarding UI, OpenAlgo, and MCP orders.'}
              </div>
            </div>
          </div>

          {!latched && (
            <button
              type="button"
              onClick={() => void onTriggerKillSwitch()}
              className="th-btn shrink-0"
              style={{
                borderColor: 'var(--ask-border)',
                color: 'var(--ask-fg)',
                background: 'var(--ask-fill)',
              }}
            >
              Latch Now
            </button>
          )}
        </div>

        <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 gap-3">
          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>p50 Latency</span>
            </div>
            <div
              className="th-kpi-value"
              style={counts.total === 0 ? { color: 'var(--text-muted)' } : undefined}
              title={counts.total > 0 ? `${risk?.p50_ns ?? 0} ns` : 'No intents evaluated yet'}
            >
              {counts.total === 0 ? '—' : formatLatencyNs(risk?.p50_ns ?? 0)}
            </div>
            <div className="th-kpi-sub">
              {counts.total === 0 ? 'No intents yet' : 'Median check'}
            </div>
          </div>

          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>p95 Latency</span>
            </div>
            <div
              className="th-kpi-value"
              style={counts.total === 0 ? { color: 'var(--text-muted)' } : undefined}
              title={counts.total > 0 ? `${risk?.p95_ns ?? 0} ns` : 'No intents evaluated yet'}
            >
              {counts.total === 0 ? '—' : formatLatencyNs(risk?.p95_ns ?? 0)}
            </div>
            <div className="th-kpi-sub">
              {counts.total === 0 ? 'No intents yet' : '95th percentile'}
            </div>
          </div>

          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>p99 Latency</span>
            </div>
            <div
              className="th-kpi-value"
              style={{ color: counts.total === 0 ? 'var(--text-muted)' : 'var(--vwap-fg)' }}
              title={counts.total > 0 ? `${risk?.p99_ns ?? 0} ns` : 'No intents evaluated yet'}
            >
              {counts.total === 0 ? '—' : formatLatencyNs(risk?.p99_ns ?? 0)}
            </div>
            <div className="th-kpi-sub">
              {counts.total === 0 ? 'No intents yet' : 'Tail bound'}
            </div>
          </div>

          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>Evaluated Intents</span>
            </div>
            <div className="th-kpi-value">{groupIndianInteger(counts.total)}</div>
            <div className="th-kpi-sub font-mono-num">
              <span style={{ color: 'var(--bid-fg)' }}>{counts.allowed} ok</span>
              <span>·</span>
              <span style={{ color: 'var(--ask-fg)' }}>{counts.blocked} blocked</span>
            </div>
          </div>
        </div>
      </div>

      {/* Quiet Single-Line Policy Bar */}
      <div className="th-policy-bar" aria-label="Active risk policies">
        <span className="font-semibold" style={{ color: 'var(--text-primary)' }}>
          {mode === 'READ_ONLY' ? 'Read-Only Mode' : 'Paper Mode'}
        </span>
        {POLICIES.map((p) => (
          <span key={p} className="inline-flex items-center gap-1.5">
            <span style={{ color: 'var(--bid-fg)' }} className="inline-flex items-center">
              <IconCheck size={12} />
            </span>
            <span>{p}</span>
          </span>
        ))}
      </div>

      {/* Filterable Evaluated Order Feed */}
      <section className="th-panel">
        <div className="th-panel-header">
          <div className="flex items-center gap-3 flex-wrap">
            <h2 className="th-panel-title">Verdict Log</h2>
            <div className="th-nav-tabs" role="group" aria-label="Filter risk verdicts">
              {(
                [
                  ['ALL', `All (${counts.total})`],
                  ['ALLOWED', `Allowed (${counts.allowed})`],
                  ['BLOCKED', `Blocked (${counts.blocked})`],
                ] as [VerdictFilter, string][]
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  aria-pressed={filter === id}
                  onClick={() => setFilter(id)}
                  className="th-nav-tab !py-1 !px-2.5"
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="flex items-center gap-2 flex-wrap max-w-full">
            {events.length > 0 && (
              <button
                type="button"
                onClick={() => setGuideOpen(true)}
                className="th-chip-btn !h-[30px] !px-2.5 text-[12px] font-medium"
              >
                <IconTerminal size={13} />
                <span>Connect Bot / MCP</span>
              </button>
            )}
            <input
              aria-label="Filter risk events by symbol, rule, or client order ID"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Filter symbol, rule, or ID…"
              className="th-input !h-[30px] !w-[220px] max-w-full"
            />
          </div>
        </div>

        <div className="th-table-wrap">
          {filteredEvents.length === 0 ? (
            <div className="th-empty-state gap-2.5 py-7">
              <IconShield size={18} />
              <div className="text-[13px] font-medium" style={{ color: 'var(--text-primary)' }}>
                {events.length === 0
                  ? 'No pre-trade verdicts recorded yet'
                  : 'No verdicts match current filter'}
              </div>
              {events.length === 0 && (
                <>
                  <div
                    className="text-[12px] max-w-md text-center leading-relaxed"
                    style={{ color: 'var(--text-secondary)' }}
                  >
                    Route orders from the L2 ticket, an OpenAlgo strategy, or an AI MCP client to
                    measure microsecond firewall checks in real time.
                  </div>
                  <div className="flex items-center justify-center gap-2 pt-1 flex-wrap">
                    <button
                      type="button"
                      disabled={firingTest}
                      onClick={async () => {
                        setFiringTest(true);
                        try {
                          await onFireTestOrder();
                        } finally {
                          setFiringTest(false);
                        }
                      }}
                      className={
                        latched
                          ? 'th-btn !h-[32px] !px-3 text-[12px] font-semibold'
                          : 'th-btn th-btn-buy !h-[32px] !px-3 text-[12px]'
                      }
                      style={
                        latched
                          ? {
                              background: 'var(--ask-fill)',
                              borderColor: 'var(--warn-border)',
                              color: 'var(--warn-fg)',
                            }
                          : undefined
                      }
                    >
                      {firingTest
                        ? 'Evaluating…'
                        : latched
                          ? 'Test Firewall Block'
                          : 'Fire Test Order'}
                    </button>
                    <button
                      type="button"
                      onClick={() => setGuideOpen(true)}
                      className="th-btn !h-[32px] !px-3 text-[12px]"
                      style={{
                        background: 'var(--bg-elevated)',
                        borderColor: 'var(--border-strong)',
                        color: 'var(--text-primary)',
                      }}
                    >
                      <IconTerminal size={13} />
                      <span>Connect Bot / MCP</span>
                    </button>
                  </div>
                </>
              )}
            </div>
          ) : (
            <table className="th-table">
              <thead>
                <tr>
                  <th>Client Order ID</th>
                  <th>Symbol</th>
                  <th>Verdict</th>
                  <th>Rule</th>
                  <th className="num">Latency</th>
                  <th>Reason</th>
                </tr>
              </thead>
              <tbody>
                {filteredEvents.map((ev, i) => {
                  const allowed = ev.verdict === 'ALLOWED';
                  return (
                    <tr key={`${ev.ts_ns}-${ev.client_order_id}-${i}`}>
                      <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                        {ev.client_order_id}
                      </td>
                      <td className="font-mono-num font-medium">{ev.symbol}</td>
                      <td>
                        <span className={`th-badge ${allowed ? 'th-badge-bid' : 'th-badge-ask'}`}>
                          {ev.verdict}
                        </span>
                      </td>
                      <td>
                        {ev.rule ? (
                          <span className="th-badge th-badge-mono">{ev.rule}</span>
                        ) : (
                          <span className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                            PASS
                          </span>
                        )}
                      </td>
                      <td className="num" title={`${ev.latency_ns} ns`}>
                        {formatLatencyNs(ev.latency_ns)}
                      </td>
                      <td style={{ color: 'var(--text-secondary)' }}>
                        {ev.reason ?? 'Cleared pre-trade checks'}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </section>

      {/* Accessible Connect Bot / MCP Modal */}
      {guideOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          style={{ background: 'rgba(9, 9, 11, 0.65)' }}
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              setGuideOpen(false);
            }
          }}
        >
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="bot-guide-title"
            className="th-panel w-full max-w-lg p-5 flex flex-col gap-3.5 shadow-2xl"
            style={{
              background: 'var(--bg-panel)',
              borderColor: 'var(--border-strong)',
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <IconTerminal size={16} />
                <h3
                  id="bot-guide-title"
                  className="m-0 font-sans text-[15px] font-semibold tracking-[-0.01em]"
                  style={{ color: 'var(--text-primary)' }}
                >
                  Connect Strategy Bot or AI MCP Agent
                </h3>
              </div>
              <button
                type="button"
                aria-label="Close bot connection guide"
                onClick={() => setGuideOpen(false)}
                className="th-icon-btn"
              >
                <IconX size={14} />
              </button>
            </div>

            <p className="m-0 text-[12.5px] leading-relaxed" style={{ color: 'var(--text-secondary)' }}>
              Every external order flows through the exact same synchronous 6-gate RiskKernel,
              5-level L2 paper matcher, and CRC32 WAL — live <code className="font-mono-num">--confirm</code>{' '}
              is physically blocked.
            </p>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between text-[12px]">
                <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                  OpenAlgo v1 Base URL (<code className="font-mono-num">--compat openalgo-v1</code>)
                </span>
                <button
                  type="button"
                  onClick={() => void copySnippet('url', openAlgoUrl)}
                  className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                >
                  {copiedKey === 'url' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                  <span>{copiedKey === 'url' ? 'Copied' : 'Copy URL'}</span>
                </button>
              </div>
              <pre
                className="m-0 p-2.5 rounded-md font-mono-num text-[12px] overflow-x-auto border"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                  color: 'var(--text-primary)',
                }}
              >
                {openAlgoUrl}
              </pre>
            </div>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between text-[12px]">
                <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                  Claude Code / Cursor / Codex Read-Only MCP Config
                </span>
                <button
                  type="button"
                  onClick={() => void copySnippet('mcp', mcpCmd)}
                  className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                >
                  {copiedKey === 'mcp' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                  <span>{copiedKey === 'mcp' ? 'Copied' : 'Copy Command'}</span>
                </button>
              </div>
              <pre
                className="m-0 p-2.5 rounded-md font-mono-num text-[12px] overflow-x-auto border"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                  color: 'var(--text-primary)',
                }}
              >
                {mcpCmd}
              </pre>
            </div>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between text-[12px]">
                <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                  Python Bot Order Test
                </span>
                <button
                  type="button"
                  onClick={() => void copySnippet('py', pySnippet)}
                  className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                >
                  {copiedKey === 'py' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                  <span>{copiedKey === 'py' ? 'Copied' : 'Copy Python'}</span>
                </button>
              </div>
              <pre
                className="m-0 p-2.5 rounded-md font-mono-num text-[11.5px] leading-snug overflow-x-auto border"
                style={{
                  background: 'var(--bg-elevated)',
                  borderColor: 'var(--border-hairline)',
                  color: 'var(--text-primary)',
                }}
              >
                {pySnippet}
              </pre>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
