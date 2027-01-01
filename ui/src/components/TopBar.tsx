import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { HealthResponse, WorkspaceTab } from '../types';
import { formatRecapTimer, getNseMarketSessionLabel, groupIndianInteger } from './Formatters';
import {
  IconActivity,
  IconAutopsy,
  IconCheck,
  IconCopy,
  IconLayers,
  IconMoon,
  IconShield,
  IconShieldAlert,
  IconSun,
  IconX,
  TapehelmMark,
} from './Icons';

export type ThemeMode = 'dark' | 'light';

interface TopBarProps {
  tab: WorkspaceTab;
  onSelectTab: (tab: WorkspaceTab) => void;
  theme: ThemeMode;
  onToggleTheme: () => void;
  health: HealthResponse | null;
  wsConnected: boolean;
  hasLiveTicks: boolean;
  demoReplay?: boolean;
  openOrdersCount: number;
  blockedRiskCount: number;
  pendingApprovalsCount?: number;
  alertsEnabled?: boolean;
  onToggleAlerts?: () => void;
  onTriggerKillSwitch: () => Promise<void>;
  onResetKillSwitch: () => Promise<void>;
}

const NAV_ITEMS: { id: WorkspaceTab; label: string; keyHint: string }[] = [
  { id: 'l2', label: 'Paper Sandbox', keyHint: '1' },
  { id: 'gex', label: 'Options GEX', keyHint: '2' },
  { id: 'risk', label: 'AI Firewall', keyHint: '3' },
  { id: 'audit', label: 'Tradebook Audit', keyHint: '4' },
];

export function TopBar({
  tab,
  onSelectTab,
  theme,
  onToggleTheme,
  health,
  wsConnected,
  hasLiveTicks,
  demoReplay = false,
  openOrdersCount,
  blockedRiskCount,
  pendingApprovalsCount = 0,
  alertsEnabled = false,
  onToggleAlerts,
  onTriggerKillSwitch,
  onResetKillSwitch,
}: TopBarProps) {
  const [confirmArm, setConfirmArm] = useState(false);
  const [tripping, setTripping] = useState(false);
  const [disarming, setDisarming] = useState(false);
  const [bannerDismissed, setBannerDismissed] = useState(false);
  const [copiedCmd, setCopiedCmd] = useState(false);
  const [modePopoverOpen, setModePopoverOpen] = useState(false);
  const [copiedModeCmd, setCopiedModeCmd] = useState<'approve' | 'paper' | null>(null);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const copyTimerRef = useRef<number | null>(null);
  const modeWrapRef = useRef<HTMLDivElement | null>(null);

  const killLatched = Boolean(health?.kill_switch_tripped);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    if (!confirmArm) return;
    const t = window.setTimeout(() => setConfirmArm(false), 3500);
    return () => window.clearTimeout(t);
  }, [confirmArm]);

  useEffect(() => {
    if (!modePopoverOpen) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key === 'Escape') {
        setModePopoverOpen(false);
      }
    };
    const onPointerDown = (e: MouseEvent) => {
      if (modeWrapRef.current && !modeWrapRef.current.contains(e.target as Node)) {
        setModePopoverOpen(false);
      }
    };
    window.addEventListener('keydown', onKey);
    window.addEventListener('mousedown', onPointerDown);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('mousedown', onPointerDown);
    };
  }, [modePopoverOpen]);

  const copyModeCommand = async (kind: 'approve' | 'paper', cmd: string) => {
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedModeCmd(kind);
      window.setTimeout(() => {
        setCopiedModeCmd((cur) => (cur === kind ? null : cur));
      }, 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts.
    }
  };

  const handleTabKeyDown = (idx: number, e: KeyboardEvent<HTMLButtonElement>) => {
    let nextIdx: number | null = null;
    if (e.key === 'ArrowRight') nextIdx = (idx + 1) % NAV_ITEMS.length;
    else if (e.key === 'ArrowLeft') nextIdx = (idx - 1 + NAV_ITEMS.length) % NAV_ITEMS.length;
    else if (e.key === 'Home') nextIdx = 0;
    else if (e.key === 'End') nextIdx = NAV_ITEMS.length - 1;
    if (nextIdx === null) return;
    e.preventDefault();
    onSelectTab(NAV_ITEMS[nextIdx].id);
    tabRefs.current[nextIdx]?.focus();
  };

  const handleKillClick = async () => {
    if (killLatched || tripping) return;
    if (!confirmArm) {
      setConfirmArm(true);
      return;
    }
    setTripping(true);
    try {
      await onTriggerKillSwitch();
    } finally {
      setTripping(false);
      setConfirmArm(false);
    }
  };

  const copyLoginCmd = async () => {
    try {
      await navigator.clipboard.writeText('kite auth login');
      setCopiedCmd(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedCmd(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts.
    }
  };

  const isDemoReplay = Boolean(
    demoReplay || health?.demo_replay || (!health?.authenticated && hasLiveTicks),
  );
  const showSessionBanner =
    Boolean(health?.session_nudge) && !health?.authenticated && !isDemoReplay && !bannerDismissed;

  const feedLabel = isDemoReplay
    ? 'Feed: Replay'
    : health?.authenticated
      ? getNseMarketSessionLabel(Date.now())
      : 'Feed: Offline';
  const dotClass = isDemoReplay
    ? 'th-dot-info'
    : health?.authenticated
      ? feedLabel === 'NSE Feed: Live'
        ? 'th-dot-live'
        : 'th-dot-warn'
      : 'th-dot-warn';
  const guardMode = health?.guard_mode ?? 'paper';
  const guardModeApprove = guardMode === 'approve';
  const guardModeReadOnly = guardMode === 'readonly';
  const capPaise = health?.max_order_value_paise ?? 5_000_000;
  const capInrWhole = Math.max(0, Math.round(capPaise / 100));
  const capLabel = `₹${groupIndianInteger(capInrWhole)}`;
  const ttlSecs = health?.approval_ttl_secs ?? 60;
  const recapLabel = formatRecapTimer(health?.remaining_secs ?? null);
  const shieldEnabled = Boolean(health?.shield_enabled);
  const approveCmd = 'tapehelm mode approve --max-order-value-inr 50000 --for 30m';
  const paperCmd = 'tapehelm mode paper';

  return (
    <>
      <header className="th-topbar">
        {/* Left: Brand Mark + Underline Workspace Navigation */}
        <div className="flex items-center gap-3 sm:gap-5 flex-wrap min-w-0 max-w-full">
          <div className="flex items-center gap-2 shrink-0">
            <span className="flex items-center" style={{ color: 'var(--text-primary)' }}>
              <TapehelmMark size={18} />
            </span>
            <h1
              className="m-0 font-sans text-[14px] font-semibold tracking-[-0.02em]"
              style={{ color: 'var(--text-primary)' }}
            >
              Tapehelm
            </h1>
            <span className="th-version-tag">v0.5.0</span>
          </div>

          <div className="th-top-nav" role="tablist" aria-label="Trading workspaces">
            {NAV_ITEMS.map((item, idx) => {
              const selected = tab === item.id;
              return (
                <button
                  key={item.id}
                  ref={(el) => {
                    tabRefs.current[idx] = el;
                  }}
                  id={`tab-${item.id}`}
                  type="button"
                  role="tab"
                  aria-selected={selected}
                  aria-controls={`panel-${item.id}`}
                  tabIndex={selected ? 0 : -1}
                  title={`${item.label} (Shortcut: ${item.keyHint})`}
                  onClick={() => onSelectTab(item.id)}
                  onKeyDown={(e) => handleTabKeyDown(idx, e)}
                  className="th-top-tab"
                >
                  {item.id === 'l2' && <IconLayers size={14} />}
                  {item.id === 'gex' && <IconActivity size={14} />}
                  {item.id === 'risk' && <IconShield size={14} />}
                  {item.id === 'audit' && <IconAutopsy size={14} />}
                  <span>{item.label}</span>
                  {item.id === 'l2' && openOrdersCount > 0 && (
                    <span
                      className="px-1.5 py-0 rounded-full font-mono-num text-[11px]"
                      style={{ background: 'var(--warn-fill)', color: 'var(--warn-fg)' }}
                    >
                      {openOrdersCount}
                    </span>
                  )}
                  {item.id === 'risk' && pendingApprovalsCount > 0 && (
                    <span
                      className="px-1.5 py-0 rounded-full font-mono-num text-[11px]"
                      style={{ background: 'var(--warn-fill)', color: 'var(--warn-fg)' }}
                      title={`${pendingApprovalsCount} pending live approval(s)`}
                    >
                      {pendingApprovalsCount}
                    </span>
                  )}
                  {item.id === 'risk' && blockedRiskCount > 0 && (
                    <span
                      className="px-1.5 py-0 rounded-full font-mono-num text-[11px]"
                      style={{ background: 'var(--ask-fill)', color: 'var(--ask-fg)' }}
                    >
                      {blockedRiskCount}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Right: Unambiguous Feed + Clickable Execution Mode Popover + Theme + Kill Switch */}
        <div className="flex items-center gap-2.5 shrink-0">
          <div
            className="hidden sm:flex items-center gap-2.5 text-[12px]"
            style={{ color: 'var(--text-secondary)' }}
            title={
              wsConnected
                ? 'Authenticated live stream active'
                : 'Reconnecting live stream (HTTP fallback)'
            }
          >
            <span className="inline-flex items-center gap-1.5">
              <span className={`th-dot ${dotClass}`} />
              <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                {feedLabel}
              </span>
            </span>
            <span className="th-telemetry-divider" aria-hidden="true" />
            <div ref={modeWrapRef} className="relative">
              <button
                type="button"
                data-testid="execution-mode-btn"
                aria-expanded={modePopoverOpen}
                aria-haspopup="dialog"
                onClick={() => setModePopoverOpen((open) => !open)}
                className={
                  guardModeApprove
                    ? 'th-badge th-badge-warn th-badge-mono cursor-pointer'
                    : guardModeReadOnly
                      ? 'th-badge th-badge-info th-badge-mono cursor-pointer'
                      : 'th-badge th-badge-bid th-badge-mono cursor-pointer'
                }
                title={
                  guardModeApprove
                    ? `Two-Key Human Approval active (≤ ${capLabel}) — click for details`
                    : guardModeReadOnly
                      ? 'Strict Read-Only Firewall — blocks all --confirm writes'
                      : 'Zero live orders — click to see how to enable Live Approval'
                }
              >
                {guardModeApprove
                  ? recapLabel
                    ? `LIVE · 2-KEY (${recapLabel})`
                    : `LIVE · 2-KEY APPROVAL (≤ ${capLabel})`
                  : guardModeReadOnly
                    ? 'READ-ONLY'
                    : 'PAPER ONLY'}
              </button>

              {modePopoverOpen && (
                <div
                  role="dialog"
                  aria-label="Execution Mode Details"
                  data-testid="execution-mode-popover"
                  className="absolute right-0 mt-2 w-[360px] max-w-[calc(100vw-24px)] th-panel p-3.5 flex flex-col gap-3 z-50"
                  style={{
                    borderColor: 'var(--border-strong)',
                    boxShadow: 'var(--shadow-toast)',
                  }}
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="flex flex-col gap-0.5">
                      <span
                        className="text-[11px] font-semibold uppercase tracking-[0.04em]"
                        style={{ color: 'var(--text-muted)' }}
                      >
                        Execution Mode
                      </span>
                      <span
                        className="text-[13px] font-semibold"
                        style={{ color: 'var(--text-primary)' }}
                      >
                        {guardModeApprove
                          ? recapLabel
                            ? `Live Trading — 2-Key Approval (${recapLabel} left)`
                            : 'Live Trading — Two-Key Human Approval Active'
                          : guardModeReadOnly
                            ? 'Read-Only Firewall — All Writes Blocked'
                            : 'Paper Only — Zero Live Orders'}
                      </span>
                    </div>
                    <button
                      type="button"
                      onClick={() => setModePopoverOpen(false)}
                      aria-label="Close execution mode details"
                      className="th-icon-btn !w-6 !h-6"
                    >
                      <IconX size={12} />
                    </button>
                  </div>

                  <div className="flex flex-col gap-1.5">
                    <div
                      className="grid grid-cols-3 gap-2 p-2 rounded border text-[11.5px]"
                      style={{
                        background: 'var(--bg-elevated)',
                        borderColor: 'var(--border-subtle)',
                      }}
                    >
                      <div className="flex flex-col">
                        <span style={{ color: 'var(--text-muted)' }}>Order Cap</span>
                        <span className="font-mono-num font-semibold" style={{ color: 'var(--text-primary)' }}>
                          {capLabel}
                        </span>
                      </div>
                      <div className="flex flex-col">
                        <span style={{ color: 'var(--text-muted)' }}>Approval TTL</span>
                        <span className="font-mono-num font-semibold" style={{ color: 'var(--text-primary)' }}>
                          {ttlSecs}s
                        </span>
                      </div>
                      <div className="flex flex-col">
                        <span style={{ color: 'var(--text-muted)' }}>PATH Shield</span>
                        <span className="font-mono-num font-semibold" style={{ color: 'var(--text-primary)' }}>
                          {shieldEnabled ? 'Enabled' : 'Off'}
                        </span>
                      </div>
                    </div>
                    <div className="flex items-center justify-between gap-2 text-[11px]" style={{ color: 'var(--text-muted)' }}>
                      <span>
                        {shieldEnabled
                          ? "Direct 'kite' commands are protected."
                          : "Run 'tapehelm shield on' to protect direct 'kite' commands."}
                      </span>
                      {onToggleAlerts && (
                        <button
                          type="button"
                          data-testid="alerts-toggle-popover"
                          aria-pressed={alertsEnabled}
                          onClick={onToggleAlerts}
                          className="th-chip-btn !h-[22px] !px-2 text-[10.5px] shrink-0"
                        >
                          {alertsEnabled ? 'Alerts: On' : 'Alerts: Off'}
                        </button>
                      )}
                    </div>
                  </div>

                  <div className="flex flex-col gap-1.5 text-[12px]" style={{ color: 'var(--text-secondary)' }}>
                    <div>
                      <strong style={{ color: 'var(--text-primary)' }}>Paper mode:</strong> Valid{' '}
                      <code className="font-mono-num">kite ... --confirm</code> (with shield) or{' '}
                      <code className="font-mono-num">tapehelm kite ... --confirm</code> commands simulate in the L2 paper sandbox.
                    </div>
                    <div>
                      <strong style={{ color: 'var(--text-primary)' }}>Approve mode:</strong> Valid{' '}
                      <code className="font-mono-num">kite ... --confirm</code> (with shield) or{' '}
                      <code className="font-mono-num">tapehelm kite ... --confirm</code> commands pause {ttlSecs}s for your sign-off on{' '}
                      <code className="font-mono-num">localhost:7700</code> or interactive TTY. Keep{' '}
                      <code className="font-mono-num">tapehelm up</code> open for browser approvals (or run{' '}
                      <code className="font-mono-num">tapehelm approve &lt;id&gt;</code> in a terminal).
                    </div>
                  </div>

                  <div className="flex flex-col gap-2">
                    <div className="flex flex-col gap-1">
                      <div className="flex items-center justify-between text-[11px]" style={{ color: 'var(--text-muted)' }}>
                        <span>Enable Live Approval</span>
                        <button
                          type="button"
                          onClick={() => void copyModeCommand('approve', approveCmd)}
                          className="th-chip-btn !h-[20px] !px-1.5 text-[10.5px]"
                        >
                          {copiedModeCmd === 'approve' ? <IconCheck size={11} /> : <IconCopy size={11} />}
                          {copiedModeCmd === 'approve' ? 'Copied' : 'Copy'}
                        </button>
                      </div>
                      <code className="th-approval-cmd text-[11px]">{approveCmd}</code>
                    </div>

                    <div className="flex flex-col gap-1">
                      <div className="flex items-center justify-between text-[11px]" style={{ color: 'var(--text-muted)' }}>
                        <span>Lock Back to Paper Only</span>
                        <button
                          type="button"
                          onClick={() => void copyModeCommand('paper', paperCmd)}
                          className="th-chip-btn !h-[20px] !px-1.5 text-[10.5px]"
                        >
                          {copiedModeCmd === 'paper' ? <IconCheck size={11} /> : <IconCopy size={11} />}
                          {copiedModeCmd === 'paper' ? 'Copied' : 'Copy'}
                        </button>
                      </div>
                      <code className="th-approval-cmd text-[11px]">{paperCmd}</code>
                    </div>
                  </div>

                  <p className="m-0 text-[11px] leading-snug" style={{ color: 'var(--text-muted)' }}>
                    Mode switching requires an interactive terminal so AI agents cannot enable live trading autonomously.
                  </p>
                </div>
              )}
            </div>
            <span className="th-telemetry-divider" aria-hidden="true" />
            <span
              className="font-mono-num"
              style={{ color: 'var(--text-muted)' }}
              title="Append-only crash-safe audit journal frames"
            >
              Log #{groupIndianInteger(health?.wal_seq ?? 0)}
            </span>
          </div>

          <button
            type="button"
            onClick={onToggleTheme}
            className="th-icon-btn"
            aria-label={theme === 'dark' ? 'Switch to Light Mode' : 'Switch to Dark Mode'}
            title={
              theme === 'dark'
                ? 'Switch to Light Mode (Alt+T)'
                : 'Switch to Dark Mode (Alt+T)'
            }
          >
            {theme === 'dark' ? <IconSun size={15} /> : <IconMoon size={15} />}
          </button>

          {killLatched ? (
            <div className="inline-flex items-center gap-1.5">
              <span
                className="th-badge th-badge-ask !py-1 !px-2.5"
                title="Kill switch latched in WAL. Risk-increasing orders are blocked across restarts."
              >
                <IconShieldAlert size={13} />
                Kill Switch Latched
              </span>
              {health?.mode !== 'READ_ONLY' && (
                <button
                  type="button"
                  disabled={disarming}
                  onClick={async () => {
                    setDisarming(true);
                    try {
                      await onResetKillSwitch();
                    } finally {
                      setDisarming(false);
                    }
                  }}
                  className="th-chip-btn !h-[26px] !px-2 text-[11.5px] font-medium"
                  title="Disarm kill switch in PAPER_ONLY mode (appends KILL_SWITCH:RESET_PAPER to WAL)"
                >
                  {disarming ? 'Disarming…' : 'Disarm (Paper)'}
                </button>
              )}
            </div>
          ) : (
            <div className="inline-flex items-center gap-1">
              <button
                type="button"
                onClick={() => void handleKillClick()}
                disabled={tripping}
                className="th-btn font-medium"
                style={
                  confirmArm
                    ? {
                        background: 'var(--ask-btn)',
                        borderColor: 'var(--ask-btn)',
                        color: '#ffffff',
                      }
                    : {
                        background: 'var(--ask-fill)',
                        borderColor: 'var(--ask-border)',
                        color: 'var(--ask-fg)',
                      }
                }
                title="Latch durable kill switch to block all risk-increasing orders"
              >
                <IconShieldAlert size={14} />
                {tripping ? 'Latching…' : confirmArm ? 'Confirm Latch?' : 'Kill Switch'}
              </button>
              {confirmArm && (
                <button
                  type="button"
                  onClick={() => setConfirmArm(false)}
                  aria-label="Cancel kill switch arm"
                  className="th-icon-btn"
                >
                  <IconX size={13} />
                </button>
              )}
            </div>
          )}
        </div>
      </header>

      {/* Slim Contextual Broker Session Notice (suppressed during active Demo Replay) */}
      {showSessionBanner && (
        <div
          className="px-4 py-1.5 flex items-center justify-between gap-3 flex-wrap border-b"
          style={{
            background: 'var(--ask-fill)',
            borderColor: 'var(--ask-border)',
          }}
          role="status"
        >
          <div className="flex items-center gap-2 text-[12px] min-w-0">
            <span className="th-dot th-dot-alert" />
            <span className="font-semibold" style={{ color: 'var(--ask-fg)' }}>
              Broker Session Expired:
            </span>
            <span className="truncate" style={{ color: 'var(--text-secondary)' }}>
              {health?.session_nudge}
            </span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => void copyLoginCmd()}
              className="th-chip-btn"
              title="Copy login command"
            >
              {copiedCmd ? <IconCheck size={12} /> : <IconCopy size={12} />}
              <span className="font-mono-num">{copiedCmd ? 'Copied' : 'kite auth login'}</span>
            </button>
            <button
              type="button"
              onClick={() => setBannerDismissed(true)}
              aria-label="Dismiss session notice"
              className="bg-transparent border-0 p-1 cursor-pointer"
              style={{ color: 'var(--text-secondary)' }}
            >
              <IconX size={13} />
            </button>
          </div>
        </div>
      )}
    </>
  );
}
