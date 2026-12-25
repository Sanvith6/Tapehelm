import { useMemo, useState } from 'react';
import type { RiskFeedResponse } from '../types';
import { formatLatencyNs, groupIndianInteger } from './Formatters';
import { IconLock, IconShield, IconShieldAlert } from './Icons';

interface RiskWorkspaceProps {
  risk: RiskFeedResponse | null;
  mode: string;
  onTriggerKillSwitch: () => Promise<void>;
}

type VerdictFilter = 'ALL' | 'ALLOWED' | 'BLOCKED';

const GUARDRAILS = [
  { label: 'Subprocess Lock', value: '--confirm BLOCKED', tone: 'bid' },
  { label: 'Sign-Flip Guard', value: 'CROSS-ZERO PROTECTED', tone: 'bid' },
  { label: 'Idempotency', value: 'CLIENT_ID DEDUP', tone: 'bid' },
  { label: 'Order Pacing', value: '≤ 9 OPS / SEC', tone: 'bid' },
  { label: 'Crash Recovery', value: 'WAL RE-LATCH', tone: 'bid' },
] as const;

export function RiskWorkspace({ risk, mode, onTriggerKillSwitch }: RiskWorkspaceProps) {
  const [filter, setFilter] = useState<VerdictFilter>('ALL');
  const [query, setQuery] = useState('');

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
      {/* Firewall Status Hero + Microsecond Latency KPI Strip */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-3">
        <div
          className="th-panel lg:col-span-5 p-3.5 flex flex-row items-center justify-between gap-3"
          style={{
            borderColor: latched ? 'var(--ask-border)' : 'var(--bid-border)',
            background: latched
              ? 'linear-gradient(180deg, rgba(239,68,68,0.09) 0%, var(--bg-panel) 100%)'
              : 'linear-gradient(180deg, rgba(16,185,129,0.07) 0%, var(--bg-panel) 100%)',
          }}
        >
          <div className="flex items-start gap-3 min-w-0">
            <div
              className="p-2 rounded shrink-0 border"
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
                className="text-[12px] font-semibold tracking-wide uppercase"
                style={{ color: latched ? 'var(--ask-fg)' : 'var(--bid-fg)' }}
              >
                {latched
                  ? 'KILL SWITCH LATCHED — FLATTEN ONLY'
                  : 'ARMED — ALL 6 DETERMINISTIC GATES ACTIVE'}
              </div>
              <div className="text-[12px] text-[#A1A1AA] mt-0.5">
                {latched
                  ? 'WAL marker KILL_SWITCH:LATCHED persisted on disk. Risk-increasing orders & sign-flips blocked.'
                  : 'Synchronous single-writer kernel guarding UI, OpenAlgo v1, and MCP order intents.'}
              </div>
            </div>
          </div>

          {!latched && (
            <button
              type="button"
              onClick={() => void onTriggerKillSwitch()}
              className="th-btn shrink-0 font-mono-num"
              style={{
                borderColor: 'var(--ask-border)',
                color: 'var(--ask-fg)',
                background: 'rgba(239,68,68,0.08)',
              }}
            >
              Latch Now
            </button>
          )}
        </div>

        <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 gap-3">
          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>p50 Eval Latency</span>
            </div>
            <div
              className={`th-kpi-value ${counts.total === 0 ? '!text-[#8E8E98]' : ''}`}
              title={counts.total > 0 ? `${risk?.p50_ns ?? 0} ns` : 'No intents evaluated yet'}
            >
              {counts.total === 0 ? '—' : formatLatencyNs(risk?.p50_ns ?? 0)}
            </div>
            <div className="th-kpi-sub">
              {counts.total === 0 ? 'No intents yet' : 'Median hot-path check'}
            </div>
          </div>

          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>p95 Eval Latency</span>
            </div>
            <div
              className={`th-kpi-value ${counts.total === 0 ? '!text-[#8E8E98]' : ''}`}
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
              <span>p99 Eval Latency</span>
            </div>
            <div
              className={`th-kpi-value ${counts.total === 0 ? '!text-[#8E8E98]' : 'text-[#38BDF8]'}`}
              title={counts.total > 0 ? `${risk?.p99_ns ?? 0} ns` : 'No intents evaluated yet'}
            >
              {counts.total === 0 ? '—' : formatLatencyNs(risk?.p99_ns ?? 0)}
            </div>
            <div className="th-kpi-sub">
              {counts.total === 0 ? 'No intents yet' : 'Tail dispatch bound'}
            </div>
          </div>

          <div className="th-kpi-card">
            <div className="th-kpi-label">
              <span>Evaluated Intents</span>
            </div>
            <div className="th-kpi-value">{groupIndianInteger(counts.total)}</div>
            <div className="th-kpi-sub font-mono-num">
              <span className="text-[#34D399]">{counts.allowed} ok</span>
              <span>·</span>
              <span className="text-[#F87171]">{counts.blocked} blk</span>
            </div>
          </div>
        </div>
      </div>

      {/* Active Deterministic Guardrails Strip */}
      <div className="th-panel px-3 py-2 flex flex-row items-center justify-between gap-2 flex-wrap">
        <span className="text-[12px] font-semibold uppercase tracking-wider text-[#A1A1AA] inline-flex items-center gap-1.5">
          <IconLock size={12} />
          Enforced Invariants
        </span>
        <div className="flex items-center gap-2 flex-wrap">
          <span className="th-badge">
            Mode: <strong className="text-[#F4F4F5]">{mode}</strong>
          </span>
          {GUARDRAILS.map((g) => (
            <span key={g.label} className="th-badge th-badge-bid">
              <span className="text-[#A1A1AA]">{g.label}:</span> {g.value}
            </span>
          ))}
        </div>
      </div>

      {/* Filterable Evaluated Order / Risk Verdict Feed */}
      <section className="th-panel">
        <div className="th-panel-header">
          <div className="flex items-center gap-3 flex-wrap">
            <h2 className="th-panel-title">
              <IconShield size={13} />
              Evaluated Order & Firewall Feed
            </h2>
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
                  className="th-nav-tab !py-0.5 !px-2.5"
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <input
            aria-label="Filter risk events by symbol, rule, or client order ID"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter symbol / rule / client ID…"
            className="th-input !h-[28px] !w-[230px] max-w-full"
          />
        </div>

        <div className="th-table-wrap">
          {filteredEvents.length === 0 ? (
            <div className="th-empty-state">
              <IconShield size={18} />
              <div className="text-[12px] text-[#A1A1AA] font-medium">
                {events.length === 0
                  ? 'No pre-trade verdicts recorded in this session'
                  : 'No risk verdicts match current filter'}
              </div>
              <div className="text-[12px] text-[#71717A]">
                Orders submitted from the L2 Ticket, OpenAlgo /api/v1, or MCP tools appear here in real time.
              </div>
            </div>
          ) : (
            <table className="th-table">
              <thead>
                <tr>
                  <th>Client Order ID</th>
                  <th>Symbol</th>
                  <th>Verdict</th>
                  <th>Triggered Rule</th>
                  <th className="num">Eval Latency</th>
                  <th>Diagnostic Reason</th>
                </tr>
              </thead>
              <tbody>
                {filteredEvents.map((ev, i) => {
                  const allowed = ev.verdict === 'ALLOWED';
                  return (
                    <tr key={`${ev.ts_ns}-${ev.client_order_id}-${i}`}>
                      <td className="font-mono-num text-[#A1A1AA]">{ev.client_order_id}</td>
                      <td className="font-mono-num font-medium">{ev.symbol}</td>
                      <td>
                        <span className={`th-badge ${allowed ? 'th-badge-bid' : 'th-badge-ask'}`}>
                          {ev.verdict}
                        </span>
                      </td>
                      <td>
                        {ev.rule ? (
                          <span className="th-badge font-mono-num !text-[#F4F4F5]">{ev.rule}</span>
                        ) : (
                          <span className="text-[#71717A] font-mono-num">PASS_ALL_6</span>
                        )}
                      </td>
                      <td className="num" title={`${ev.latency_ns} ns`}>
                        {formatLatencyNs(ev.latency_ns)}
                      </td>
                      <td className="text-[#A1A1AA]">{ev.reason ?? 'Cleared pre-trade checks'}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>
      </section>
    </div>
  );
}
