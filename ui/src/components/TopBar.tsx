import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import type { HealthResponse, WorkspaceTab } from '../types';
import { groupIndianInteger } from './Formatters';
import {
  IconActivity,
  IconAutopsy,
  IconCheck,
  IconCopy,
  IconDatabase,
  IconLayers,
  IconLock,
  IconShield,
  IconShieldAlert,
  IconX,
  TapehelmMark,
} from './Icons';

interface TopBarProps {
  tab: WorkspaceTab;
  onSelectTab: (tab: WorkspaceTab) => void;
  health: HealthResponse | null;
  wsConnected: boolean;
  hasLiveTicks: boolean;
  openOrdersCount: number;
  blockedRiskCount: number;
  onTriggerKillSwitch: () => Promise<void>;
}

const NAV_ITEMS: { id: WorkspaceTab; label: string }[] = [
  { id: 'l2', label: 'L2 Shadow' },
  { id: 'gex', label: 'Greeks & GEX' },
  { id: 'risk', label: 'Risk Kernel' },
  { id: 'audit', label: 'Autopsy' },
];

export function TopBar({
  tab,
  onSelectTab,
  health,
  wsConnected,
  hasLiveTicks,
  openOrdersCount,
  blockedRiskCount,
  onTriggerKillSwitch,
}: TopBarProps) {
  const [confirmArm, setConfirmArm] = useState(false);
  const [tripping, setTripping] = useState(false);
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
    if (e.key === 'ArrowRight') {
      nextIdx = (idx + 1) % NAV_ITEMS.length;
    } else if (e.key === 'ArrowLeft') {
      nextIdx = (idx - 1 + NAV_ITEMS.length) % NAV_ITEMS.length;
    } else if (e.key === 'Home') {
      nextIdx = 0;
    } else if (e.key === 'End') {
      nextIdx = NAV_ITEMS.length - 1;
    }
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
      // Clipboard API unavailable in non-secure contexts; ignore safely.
    }
  };

  const isDemoReplay = !health?.authenticated && hasLiveTicks;
  const showSessionBanner =
    Boolean(health?.session_nudge) && !health?.authenticated && !isDemoReplay && !bannerDismissed;

  return (
    <>
      <header className="th-topbar">
        {/* Left: Brand + WS Telemetry + Integrated Segmented Navigation */}
        <div className="flex items-center gap-3 flex-wrap min-w-0">
          <div className="flex items-center gap-2 shrink-0 pr-1">
            <span className="text-[#F4F4F5] flex items-center">
              <TapehelmMark size={19} />
            </span>
            <h1 className="m-0 font-mono-num text-[13px] font-bold tracking-[0.14em] text-[#F4F4F5]">
              TAPEHELM
            </h1>
            <span
              className="inline-flex items-center gap-1.5 text-[12px] text-[#A1A1AA] pl-1"
              aria-label={wsConnected ? 'Live WebSocket stream active' : 'Syncing via HTTP polling'}
              title={
                wsConnected
                  ? 'Authenticated WebSocket stream active'
                  : 'Polling fallback active (reconnecting WS)'
              }
            >
              <span className={`th-dot ${wsConnected ? 'th-dot-live' : 'th-dot-warn'}`} />
              <span className="sr-only sm:not-sr-only sm:inline font-mono-num text-[12px] text-[#8E8E98]">
                {wsConnected ? 'LIVE' : 'SYNC'}
              </span>
            </span>
          </div>

          <div className="th-nav-tabs" role="tablist" aria-label="Trading workspaces">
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
                  onClick={() => onSelectTab(item.id)}
                  onKeyDown={(e) => handleTabKeyDown(idx, e)}
                  className="th-nav-tab"
                >
                  {item.id === 'l2' && <IconLayers size={13} />}
                  {item.id === 'gex' && <IconActivity size={13} />}
                  {item.id === 'risk' && <IconShield size={13} />}
                  {item.id === 'audit' && <IconAutopsy size={13} />}
                  <span>{item.label}</span>
                  {item.id === 'l2' && openOrdersCount > 0 && (
                    <span className="px-1.5 py-0 rounded bg-[#27272A] text-[#FBBF24] font-mono-num text-[12px]">
                      {openOrdersCount}
                    </span>
                  )}
                  {item.id === 'risk' && blockedRiskCount > 0 && (
                    <span className="px-1.5 py-0 rounded bg-[rgba(239,68,68,0.18)] text-[#F87171] font-mono-num text-[12px]">
                      {blockedRiskCount}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>

        {/* Right: Feed Status + Mode + WAL Seq + Protected Kill Switch */}
        <div className="flex items-center gap-2 shrink-0 flex-wrap justify-end">
          {health?.authenticated ? (
            <span className="th-badge th-badge-bid" title={`kite-cli ${health.kite_version}`}>
              <span className="th-dot th-dot-live" />
              KITE LIVE{health.user_id ? ` · ${health.user_id}` : ''}
            </span>
          ) : isDemoReplay ? (
            <span
              className="th-badge th-badge-info"
              title="Simulated L2 replay feed active (kite-cli offline; live broker untouched)"
            >
              <span className="th-dot" style={{ background: 'var(--vwap-fg)' }} />
              DEMO REPLAY
            </span>
          ) : (
            <span className="th-badge th-badge-warn" title="Run `kite auth login` for live market quotes">
              <span className="th-dot th-dot-warn" />
              KITE OFFLINE
            </span>
          )}

          <span
            className="th-badge hidden md:inline-flex"
            title="Fail-closed execution lock: live `--confirm` mutations physically blocked"
          >
            <IconLock size={12} />
            {health?.mode ?? 'PAPER_ONLY'}
          </span>

          <span
            className="th-badge hidden sm:inline-flex"
            title="Append-only CRC32 Write-Ahead Log frame sequence"
          >
            <IconDatabase size={12} />
            WAL #{groupIndianInteger(health?.wal_seq ?? 0)}
          </span>

          {killLatched ? (
            <span
              className="th-badge th-badge-ask font-semibold"
              title="Durable WAL marker KILL_SWITCH:LATCHED active across restarts. Only position-reducing orders allowed."
            >
              <IconShieldAlert size={13} />
              KILL SWITCH LATCHED
            </span>
          ) : (
            <div className="inline-flex items-center gap-1">
              <button
                type="button"
                onClick={() => void handleKillClick()}
                disabled={tripping}
                className="th-btn font-mono-num font-semibold"
                style={
                  confirmArm
                    ? {
                        background: 'var(--ask-btn)',
                        borderColor: 'var(--ask-fg)',
                        color: '#ffffff',
                      }
                    : {
                        background: 'rgba(239, 68, 68, 0.10)',
                        borderColor: 'var(--ask-border)',
                        color: 'var(--ask-fg)',
                      }
                }
                title="Latch durable WAL kill switch (blocks all risk-increasing orders)"
              >
                <IconShieldAlert size={13} />
                {tripping ? 'LATCHING…' : confirmArm ? 'CONFIRM LATCH?' : 'KILL SWITCH'}
              </button>
              {confirmArm && (
                <button
                  type="button"
                  onClick={() => setConfirmArm(false)}
                  aria-label="Cancel kill switch arm"
                  className="th-btn px-2 text-[#A1A1AA]"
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
          className="px-3.5 py-1.5 flex items-center justify-between gap-3 flex-wrap border-b"
          style={{
            background: 'rgba(239, 68, 68, 0.075)',
            borderColor: 'rgba(248, 113, 113, 0.22)',
          }}
          role="status"
        >
          <div className="flex items-center gap-2.5 text-[12px] text-[#E4E4E7] min-w-0">
            <span className="th-dot th-dot-alert" />
            <span className="text-[#F87171] font-medium">Broker Session Expired:</span>
            <span className="text-[#A1A1AA] truncate">{health?.session_nudge}</span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              onClick={() => void copyLoginCmd()}
              className="th-chip-btn inline-flex items-center gap-1.5"
              title="Copy login command"
            >
              {copiedCmd ? <IconCheck size={12} /> : <IconCopy size={12} />}
              <span>{copiedCmd ? 'Copied' : 'kite auth login'}</span>
            </button>
            <button
              type="button"
              onClick={() => setBannerDismissed(true)}
              aria-label="Dismiss session notice"
              className="text-[#A1A1AA] hover:text-[#F4F4F5] bg-transparent border-0 p-1 cursor-pointer"
            >
              <IconX size={13} />
            </button>
          </div>
        </div>
      )}
    </>
  );
}
