import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { HealthResponse, WorkspaceTab } from '../types';
import { groupIndianInteger } from './Formatters';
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
  onTriggerKillSwitch,
  onResetKillSwitch,
}: TopBarProps) {
  const [confirmArm, setConfirmArm] = useState(false);
  const [tripping, setTripping] = useState(false);
  const [disarming, setDisarming] = useState(false);
  const [bannerDismissed, setBannerDismissed] = useState(false);
  const [copiedCmd, setCopiedCmd] = useState(false);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const copyTimerRef = useRef<number | null>(null);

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

  const modeShort = health?.mode === 'READ_ONLY' ? 'Read-Only' : 'Paper';
  const feedLabel = isDemoReplay
    ? `Demo · ${modeShort}`
    : health?.authenticated
      ? `Live · ${modeShort}`
      : `Offline · ${modeShort}`;
  const dotClass = isDemoReplay
    ? 'th-dot-info'
    : health?.authenticated
      ? 'th-dot-live'
      : 'th-dot-warn';
  const guardModeApprove = health?.guard_mode === 'approve';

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
            <span className="th-version-tag">v0.4.0</span>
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

        {/* Right: Hairline-Divided Telemetry + Guard Mode Chip + Theme + Kill Switch */}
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
            <span
              className={
                guardModeApprove
                  ? 'th-badge th-badge-warn th-badge-mono'
                  : 'th-badge th-badge-mono'
              }
              title={
                guardModeApprove
                  ? 'Two-key human approval gate active (tapehelm mode approve)'
                  : 'Strict paper-only mode (live broker execution locked)'
              }
            >
              {guardModeApprove ? 'APPROVE GATE' : 'PAPER LOCKED'}
            </span>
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
