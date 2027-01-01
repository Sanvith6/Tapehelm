import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import type { HealthResponse, PendingApprovalItem, RiskFeedResponse } from '../types';
import {
  formatIstTimestamp,
  formatKillSwitchBanner,
  formatLatencyNs,
  groupIndianInteger,
} from './Formatters';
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
  health?: HealthResponse | null;
  alertsEnabled?: boolean;
  onToggleAlerts?: () => void;
  approvals: PendingApprovalItem[];
  decidingApprovalId: string | null;
  onApprovePending: (id: string, code: string) => Promise<void>;
  onRejectPending: (id: string) => Promise<void>;
  onTriggerKillSwitch: () => Promise<void>;
  onFireTestOrder: () => Promise<void>;
}

type VerdictFilter = 'ALL' | 'ALLOWED' | 'BLOCKED' | 'AGENT';
type GuideTab = 'claude' | 'mcp' | 'proxy';

const POLICIES = [
  'Live --confirm blocked',
  'Config/Token read blocked',
  'SEBI 2026 Market/IOC Guard',
  'Cross-zero sign-flip guard',
  'Rate limit ≤ 9 ops/s',
  'WAL crash re-latch',
] as const;

const GUIDE_TABS: { id: GuideTab; label: string }[] = [
  { id: 'claude', label: 'Claude / Cursor (1-Paste)' },
  { id: 'mcp', label: 'Local MCP (Zero-OAuth)' },
  { id: 'proxy', label: 'Kite Proxy & OpenAlgo' },
];

const AGENT_SOURCES = new Set(['HOOK_GUARD', 'KITE_PROXY', 'MCP', 'OPENALGO']);

function normalizeSource(raw?: string): string {
  const s = (raw ?? 'UI').trim().toUpperCase();
  return s || 'UI';
}

function sourceBadgeMeta(raw?: string): { label: string; className: string } {
  switch (normalizeSource(raw)) {
    case 'HOOK_GUARD':
      return { label: 'HOOK', className: 'th-badge th-badge-info' };
    case 'KITE_PROXY':
      return { label: 'PROXY', className: 'th-badge th-badge-info' };
    case 'MCP':
      return { label: 'MCP', className: 'th-badge th-badge-mono' };
    case 'OPENALGO':
      return { label: 'OPENALGO', className: 'th-badge th-badge-mono' };
    default:
      return { label: 'UI', className: 'th-badge' };
  }
}

export function RiskWorkspace({
  risk,
  mode,
  health = null,
  alertsEnabled = false,
  onToggleAlerts,
  approvals,
  decidingApprovalId,
  onApprovePending,
  onRejectPending,
  onTriggerKillSwitch,
  onFireTestOrder,
}: RiskWorkspaceProps) {
  const [filter, setFilter] = useState<VerdictFilter>('ALL');
  const [query, setQuery] = useState('');
  const [firingTest, setFiringTest] = useState(false);
  const [guideOpen, setGuideOpen] = useState(false);
  const [guideTab, setGuideTab] = useState<GuideTab>('claude');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const guideTabRefs = useRef<(HTMLButtonElement | null)[]>([]);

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

  const handleGuideTabKeyDown = (idx: number, e: ReactKeyboardEvent<HTMLButtonElement>) => {
    let nextIdx: number | null = null;
    if (e.key === 'ArrowRight') nextIdx = (idx + 1) % GUIDE_TABS.length;
    else if (e.key === 'ArrowLeft') nextIdx = (idx - 1 + GUIDE_TABS.length) % GUIDE_TABS.length;
    else if (e.key === 'Home') nextIdx = 0;
    else if (e.key === 'End') nextIdx = GUIDE_TABS.length - 1;
    if (nextIdx === null) return;
    e.preventDefault();
    setGuideTab(GUIDE_TABS[nextIdx].id);
    guideTabRefs.current[nextIdx]?.focus();
  };

  const openAlgoUrl = `${window.location.origin}/api/v1`;
  const agentInstallCmd = 'tapehelm init';
  const agentPrompt = `Set up Tapehelm as my local safety firewall and L2 paper sandbox for Zerodha kite-cli:
1. Install tapehelm via install.ps1 (Windows) or install.sh (macOS/Linux).
2. Wire hooks & MCP: tapehelm init (or tapehelm agent install --client claude --dry-run).
3. Enable transparent PATH shield: tapehelm shield on
4. Self-test: tapehelm guard test (must pass 5/5 checks).`;
  const mcpJsonConfig = JSON.stringify(
    {
      mcpServers: {
        tapehelm: {
          command: 'tapehelm',
          args: ['mcp', 'serve', '--mode', 'paper-only'],
        },
      },
    },
    null,
    2,
  );
  const kiteProxyCmd =
    'tapehelm kite orders place --exchange NSE --tradingsymbol INFY --transaction-type BUY --quantity 10 --json';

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
    let agent = 0;
    for (const ev of events) {
      if (ev.verdict === 'ALLOWED') allowed += 1;
      else blocked += 1;
      if (AGENT_SOURCES.has(normalizeSource(ev.source))) agent += 1;
    }
    return { total: events.length, allowed, blocked, agent };
  }, [events]);

  const filteredEvents = useMemo(() => {
    const q = query.trim().toLowerCase();
    return events.filter((ev) => {
      const src = normalizeSource(ev.source);
      if (filter === 'AGENT' && !AGENT_SOURCES.has(src)) return false;
      if ((filter === 'ALLOWED' || filter === 'BLOCKED') && ev.verdict !== filter) return false;
      if (!q) return true;
      return (
        ev.symbol.toLowerCase().includes(q) ||
        ev.client_order_id.toLowerCase().includes(q) ||
        src.toLowerCase().includes(q) ||
        (ev.rule ?? '').toLowerCase().includes(q) ||
        (ev.reason ?? '').toLowerCase().includes(q)
      );
    });
  }, [events, filter, query]);

  const guardMode = health?.guard_mode ?? 'paper';
  const guardModeApprove = guardMode === 'approve';
  const guardModeReadOnly = guardMode === 'readonly';
  const capInrWhole = Math.max(0, Math.round((health?.max_order_value_paise ?? 5_000_000) / 100));
  const capLabel = `₹${groupIndianInteger(capInrWhole)}`;
  const ttlSecs = health?.approval_ttl_secs ?? 60;
  const pendingApprovalItems = approvals.filter((a) => a.status === 'pending');
  const historyApprovalItems = approvals.filter((a) => a.status !== 'pending');

  const formatApprovalStatus = (status: PendingApprovalItem['status']): { label: string; cls: string } => {
    switch (status) {
      case 'executed':
      case 'approved':
      case 'consumed':
        return { label: 'APPROVED & SENT', cls: 'th-badge th-badge-bid' };
      case 'rejected':
        return { label: 'REJECTED', cls: 'th-badge th-badge-ask' };
      case 'expired':
        return { label: 'EXPIRED', cls: 'th-badge th-badge-warn' };
      case 'execution_failed':
        return { label: 'EXEC FAILED', cls: 'th-badge th-badge-ask' };
      default:
        return { label: 'PENDING', cls: 'th-badge th-badge-warn' };
    }
  };

  return (
    <div id="panel-risk" role="tabpanel" aria-labelledby="tab-risk" className="flex flex-col gap-3">
      {/* Always-visible Two-Key Live Approvals Panel + Recent Approval History */}
      <div className="th-panel p-4 flex flex-col gap-3" data-testid="risk-approvals-panel">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[13px] font-semibold" style={{ color: 'var(--text-primary)' }}>
              Two-Key Live Approvals ({pendingApprovalItems.length} pending)
            </span>
            <span
              className={
                guardModeApprove
                  ? 'th-badge th-badge-warn th-badge-mono'
                  : guardModeReadOnly
                    ? 'th-badge th-badge-info th-badge-mono'
                    : 'th-badge th-badge-bid th-badge-mono'
              }
            >
              {guardModeApprove
                ? `APPROVE GATE · ≤ ${capLabel}`
                : guardModeReadOnly
                  ? 'READ-ONLY'
                  : 'PAPER ONLY'}
            </span>
          </div>
          <div className="flex items-center gap-2">
            {onToggleAlerts && (
              <button
                type="button"
                data-testid="alerts-toggle-risk"
                aria-pressed={alertsEnabled}
                onClick={onToggleAlerts}
                className="th-chip-btn !h-[24px] !px-2 text-[11px]"
                title="Toggle desktop notifications and subtle two-tone chime for new pending live approvals"
              >
                {alertsEnabled ? 'Alerts: On' : 'Alerts: Off'}
              </button>
            )}
            <span className="text-[11.5px] font-mono-num" style={{ color: 'var(--text-muted)' }}>
              Single-use SHA-256 bound · TTL {ttlSecs}s
            </span>
          </div>
        </div>

        <p className="m-0 text-[12px] leading-relaxed" style={{ color: 'var(--text-secondary)' }}>
          {guardModeApprove ? (
            <>
              Live Approval Active — valid{' '}
              <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                tapehelm kite ... --confirm
              </code>{' '}
              commands pause {ttlSecs}s for your explicit sign-off here or via{' '}
              <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                tapehelm approve
              </code>
              .
            </>
          ) : (
            <>
              Paper Only — live{' '}
              <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                --confirm
              </code>{' '}
              commands route to Paper Sandbox. Run{' '}
              <code className="font-mono-num" style={{ color: 'var(--text-primary)' }}>
                tapehelm mode approve --max-order-value-inr 50000
              </code>{' '}
              in an interactive terminal to enable human-approved live orders.
            </>
          )}
        </p>

        {pendingApprovalItems.length > 0 && (
          <div className="flex flex-col gap-2">
            {pendingApprovalItems.map((item) => {
              const busy = decidingApprovalId === item.id;
              return (
                <div
                  key={item.id}
                  className="p-2.5 rounded border flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2"
                  style={{
                    borderColor: 'var(--warn-border)',
                    borderLeft: '3px solid var(--warn-rail)',
                    background: 'var(--bg-elevated)',
                  }}
                >
                  <div className="flex flex-col gap-0.5 min-w-0">
                    <div className="flex flex-wrap items-center gap-2 text-[11px]">
                      <span className="font-mono-num font-semibold" style={{ color: 'var(--text-primary)' }}>
                        {item.id}
                      </span>
                      <span className="th-badge th-badge-mono">{item.command_family}</span>
                      <span className="th-badge th-badge-warn">PENDING</span>
                      {item.code && (
                        <span className="font-mono-num font-semibold" style={{ color: 'var(--text-primary)' }}>
                          Code: {item.code}
                        </span>
                      )}
                      <span className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                        {item.remaining_ttl_secs}s left
                      </span>
                    </div>
                    <code className="text-[11px] font-mono-num break-all" style={{ color: 'var(--text-secondary)' }}>
                      kite {item.argv.join(' ')}
                    </code>
                  </div>
                  <div className="flex items-center gap-2 shrink-0">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void onRejectPending(item.id)}
                      className="th-btn text-[11px] font-medium"
                      style={{
                        background: 'transparent',
                        borderColor: 'var(--border-strong)',
                        color: 'var(--text-primary)',
                      }}
                    >
                      Reject
                    </button>
                    <button
                      type="button"
                      disabled={busy || !item.code}
                      onClick={() => item.code && void onApprovePending(item.id, item.code)}
                      className="th-btn text-[11px] font-semibold"
                      style={{
                        background: 'var(--bid-btn)',
                        borderColor: 'var(--bid-btn)',
                        color: '#ffffff',
                      }}
                    >
                      Approve Live
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}

        <div className="th-table-wrap">
          <table className="th-table" data-testid="approval-history-table">
            <thead>
              <tr>
                <th>Approval ID</th>
                <th>Time (IST)</th>
                <th>Command</th>
                <th className="num">Notional</th>
                <th>Status</th>
                <th>Decided By</th>
              </tr>
            </thead>
            <tbody>
              {historyApprovalItems.length === 0 ? (
                <tr>
                  <td colSpan={6} className="text-center text-[12px]" style={{ color: 'var(--text-muted)' }}>
                    No recent approval decisions yet. Approved, rejected, and expired requests appear here.
                  </td>
                </tr>
              ) : (
                historyApprovalItems.slice(0, 12).map((item) => {
                  const st = formatApprovalStatus(item.status);
                  const notional =
                    item.estimated_value_paise !== null
                      ? `₹${(item.estimated_value_paise / 100).toLocaleString('en-IN', {
                          minimumFractionDigits: 2,
                          maximumFractionDigits: 2,
                        })}`
                      : '—';
                  const tsMs = item.decided_at_epoch_ms ?? item.created_at_epoch_ms;
                  return (
                    <tr key={item.id}>
                      <td className="font-mono-num font-semibold">{item.id}</td>
                      <td className="font-mono-num text-[11.5px]" style={{ color: 'var(--text-secondary)' }}>
                        {formatIstTimestamp(tsMs)}
                      </td>
                      <td className="th-cell-wrap font-mono-num text-[11.5px]" style={{ color: 'var(--text-secondary)' }}>
                        kite {item.argv.join(' ')}
                      </td>
                      <td className="num font-mono-num">{notional}</td>
                      <td>
                        <span className={st.cls}>{st.label}</span>
                      </td>
                      <td className="font-mono-num text-[11.5px]" style={{ color: 'var(--text-muted)' }}>
                        {item.decided_by ?? '—'}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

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
                  ? formatKillSwitchBanner(
                      risk?.kill_switch_reason,
                      risk?.kill_switch_latched_at_ms,
                      'Risk-increasing orders are blocked.',
                    )
                  : 'Blocking real kite --confirm orders, credential reads & SEBI algo violations.'}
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
              <span>Checked Orders</span>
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

      {/* Filterable Evaluated Order & Agent Firewall Feed */}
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
                  ['AGENT', `Agent (${counts.agent})`],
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
              placeholder="Filter symbol, source, rule…"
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
                    Route orders from the L2 ticket, an OpenAlgo strategy, Claude/Cursor hooks, or
                    the local MCP server to verify firewall checks in real time.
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
                  <th>Source</th>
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
                  const badge = sourceBadgeMeta(ev.source);
                  return (
                    <tr key={`${ev.ts_ns}-${ev.client_order_id}-${i}`}>
                      <td>
                        <span className={badge.className}>{badge.label}</span>
                      </td>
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
                      <td
                        className="th-cell-wrap whitespace-normal break-words max-w-[360px] leading-snug"
                        style={{ color: 'var(--text-secondary)' }}
                      >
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

      {/* Accessible 3-Tab Agent Firewall / MCP / Proxy Setup Modal */}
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
            className="th-panel w-full max-w-xl p-5 flex flex-col gap-3.5 shadow-2xl"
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

            <div
              className="th-nav-tabs w-full flex-wrap"
              role="tablist"
              aria-label="Setup guides"
            >
              {GUIDE_TABS.map((t, idx) => {
                const selected = guideTab === t.id;
                return (
                  <button
                    key={t.id}
                    ref={(el) => {
                      guideTabRefs.current[idx] = el;
                    }}
                    id={`guide-tab-${t.id}`}
                    type="button"
                    role="tab"
                    aria-selected={selected}
                    aria-controls={`guide-panel-${t.id}`}
                    tabIndex={selected ? 0 : -1}
                    onClick={() => setGuideTab(t.id)}
                    onKeyDown={(e) => handleGuideTabKeyDown(idx, e)}
                    className="th-nav-tab !py-1.5 !px-2.5 text-[12px]"
                  >
                    {t.label}
                  </button>
                );
              })}
            </div>

            {guideTab === 'claude' && (
              <div
                id="guide-panel-claude"
                role="tabpanel"
                aria-labelledby="guide-tab-claude"
                className="flex flex-col gap-3"
              >
                <p
                  className="m-0 text-[12.5px] leading-relaxed"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  Install the OS-level <code className="font-mono-num">PreToolUse</code> hook to
                  block direct <code className="font-mono-num">kite --confirm</code>, live orders,
                  and <code className="font-mono-num">config.json</code> reads across Claude Code
                  and Cursor.
                </p>

                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between text-[12px]">
                    <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                      1-Command Hook Installer
                    </span>
                    <button
                      type="button"
                      onClick={() => void copySnippet('install', agentInstallCmd)}
                      className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                    >
                      {copiedKey === 'install' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                      <span>{copiedKey === 'install' ? 'Copied' : 'Copy Command'}</span>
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
                    {agentInstallCmd}
                  </pre>
                </div>

                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between text-[12px]">
                    <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                      1-Paste Onboarding Prompt (<code className="font-mono-num">skills/prompt.md</code>)
                    </span>
                    <button
                      type="button"
                      onClick={() => void copySnippet('prompt', agentPrompt)}
                      className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                    >
                      {copiedKey === 'prompt' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                      <span>{copiedKey === 'prompt' ? 'Copied' : 'Copy Prompt'}</span>
                    </button>
                  </div>
                  <pre
                    className="m-0 p-2.5 rounded-md font-mono-num text-[11.5px] leading-snug whitespace-pre-wrap overflow-x-auto border"
                    style={{
                      background: 'var(--bg-elevated)',
                      borderColor: 'var(--border-hairline)',
                      color: 'var(--text-primary)',
                    }}
                  >
                    {agentPrompt}
                  </pre>
                </div>
              </div>
            )}

            {guideTab === 'mcp' && (
              <div
                id="guide-panel-mcp"
                role="tabpanel"
                aria-labelledby="guide-tab-mcp"
                className="flex flex-col gap-3"
              >
                <p
                  className="m-0 text-[12.5px] leading-relaxed"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  Zero-OAuth local stdio MCP exposing <code className="font-mono-num">get_quote</code>,{' '}
                  <code className="font-mono-num">get_gex_regime</code>,{' '}
                  <code className="font-mono-num">get_portfolio</code>,{' '}
                  <code className="font-mono-num">check_risk_status</code>,{' '}
                  <code className="font-mono-num">paper_place_order</code>, and{' '}
                  <code className="font-mono-num">audit_tradebook</code>.
                </p>

                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between text-[12px]">
                    <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                      Claude Code / Cursor JSON Config
                    </span>
                    <button
                      type="button"
                      onClick={() => void copySnippet('mcp', mcpJsonConfig)}
                      className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                    >
                      {copiedKey === 'mcp' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                      <span>{copiedKey === 'mcp' ? 'Copied' : 'Copy JSON'}</span>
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
                    {mcpJsonConfig}
                  </pre>
                </div>
              </div>
            )}

            {guideTab === 'proxy' && (
              <div
                id="guide-panel-proxy"
                role="tabpanel"
                aria-labelledby="guide-tab-proxy"
                className="flex flex-col gap-3"
              >
                <p
                  className="m-0 text-[12.5px] leading-relaxed"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  Transparent <code className="font-mono-num">kite</code> sandbox proxy forwards
                  read-only calls and intercepts all writes or{' '}
                  <code className="font-mono-num">--confirm</code> locally. OpenAlgo bots can point
                  straight at the loopback shim.
                </p>

                <div className="flex flex-col gap-1.5">
                  <div className="flex items-center justify-between text-[12px]">
                    <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                      Transparent Kite Sandbox Proxy
                    </span>
                    <button
                      type="button"
                      onClick={() => void copySnippet('proxy', kiteProxyCmd)}
                      className="th-chip-btn !h-[24px] !px-2 text-[11.5px]"
                    >
                      {copiedKey === 'proxy' ? <IconCheck size={12} /> : <IconCopy size={12} />}
                      <span>{copiedKey === 'proxy' ? 'Copied' : 'Copy Command'}</span>
                    </button>
                  </div>
                  <pre
                    className="m-0 p-2.5 rounded-md font-mono-num text-[11.5px] leading-snug whitespace-pre-wrap overflow-x-auto border"
                    style={{
                      background: 'var(--bg-elevated)',
                      borderColor: 'var(--border-hairline)',
                      color: 'var(--text-primary)',
                    }}
                  >
                    {kiteProxyCmd}
                  </pre>
                </div>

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
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
