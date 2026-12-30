import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, captureTokenFromHash, UnauthorizedError, type SparkSample } from './api';
import { AuditWorkspace } from './components/AuditWorkspace';
import { appendSparkSample, detectBrokerCsvLabel } from './components/Formatters';
import { GexWorkspace } from './components/GexWorkspace';
import { IconLock, TapehelmMark } from './components/Icons';
import { L2Workspace } from './components/L2Workspace';
import { RiskWorkspace } from './components/RiskWorkspace';
import { ToastViewport, type ToastItem, type ToastKind } from './components/Toast';
import { TopBar, type ThemeMode } from './components/TopBar';
import type {
  ApprovalsResponse,
  AuditReport,
  GexResponse,
  HealthResponse,
  KiteAccountResponse,
  PaperResponse,
  PendingApprovalItem,
  RiskFeedResponse,
  UiOrderType,
  WorkspaceTab,
} from './types';

const MAX_SPARKLINE_SAMPLES = 120;
const THEME_STORAGE_KEY = 'tapehelm-theme';
const ALERTS_STORAGE_KEY = 'tapehelm-approval-alerts';

function readInitialTheme(): ThemeMode {
  return document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
}

function readInitialAlerts(): boolean {
  try {
    return window.localStorage.getItem(ALERTS_STORAGE_KEY) === 'on';
  } catch {
    return false;
  }
}

function playApprovalChime(): void {
  try {
    const AudioCtx =
      window.AudioContext ||
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!AudioCtx) return;
    const ctx = new AudioCtx();
    const now = ctx.currentTime;
    const playTone = (freq: number, startOffset: number, dur: number) => {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = 'sine';
      osc.frequency.setValueAtTime(freq, now + startOffset);
      gain.gain.setValueAtTime(0.0001, now + startOffset);
      gain.gain.exponentialRampToValueAtTime(0.055, now + startOffset + 0.015);
      gain.gain.exponentialRampToValueAtTime(0.0001, now + startOffset + dur);
      osc.connect(gain);
      gain.connect(ctx.destination);
      osc.start(now + startOffset);
      osc.stop(now + startOffset + dur + 0.01);
    };
    playTone(880, 0, 0.11);
    playTone(1174.66, 0.11, 0.14);
    window.setTimeout(() => {
      void ctx.close().catch(() => undefined);
    }, 400);
  } catch {
    // Fail silently when AudioContext is unavailable or locked by autoplay policy.
  }
}

export default function App() {
  const [token, setToken] = useState<string | null>(() => captureTokenFromHash());
  const [theme, setTheme] = useState<ThemeMode>(readInitialTheme);
  const [alertsEnabled, setAlertsEnabled] = useState<boolean>(readInitialAlerts);
  const [tab, setTab] = useState<WorkspaceTab>('l2');
  const seenPendingIdsRef = useRef<Set<string>>(new Set());
  const [wsConnected, setWsConnected] = useState(false);

  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [kiteAccount, setKiteAccount] = useState<KiteAccountResponse | null>(null);
  const [kiteAccountLoading, setKiteAccountLoading] = useState(false);
  const [paper, setPaper] = useState<PaperResponse | null>(null);
  const [risk, setRisk] = useState<RiskFeedResponse | null>(null);
  const [approvals, setApprovals] = useState<PendingApprovalItem[]>([]);
  const [decidingApprovalId, setDecidingApprovalId] = useState<string | null>(null);
  const [gex, setGex] = useState<GexResponse | null>(null);
  const [gexUnderlying, setGexUnderlying] = useState<string>('NIFTY');
  const gexUnderlyingRef = useRef<string>('NIFTY');
  const [audit, setAudit] = useState<AuditReport | null>(null);
  const [priceHistory, setPriceHistory] = useState<Record<string, SparkSample[]>>({});

  const [gexLoading, setGexLoading] = useState(false);
  const [csvUploading, setCsvUploading] = useState(false);
  const [submittingOrder, setSubmittingOrder] = useState(false);
  const [uploadedBrokerHint, setUploadedBrokerHint] = useState<string | null>(null);

  // Selected L2 Book Instrument & Paper Order Ticket State
  const [selectedBookToken, setSelectedBookToken] = useState<number | null>(null);
  const [symbol, setSymbol] = useState('NIFTY26DECCE');
  const [exchange, setExchange] = useState('NFO');
  const ticketEditedRef = useRef(false);
  const lastSyncedBookKeyRef = useRef<string | null>(null);
  const [side, setSide] = useState<'BUY' | 'SELL'>('BUY');
  const [orderType, setOrderType] = useState<UiOrderType>('MARKET');
  const [qty, setQty] = useState('10');
  const [limitPrice, setLimitPrice] = useState('');
  const [triggerPrice, setTriggerPrice] = useState('');
  const [trailingOffset, setTrailingOffset] = useState('');
  const [orderNote, setOrderNote] = useState('');

  // Structured Toast Notifications
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const toastIdRef = useRef(1);
  const toastTimersRef = useRef<Map<number, number>>(new Map());
  const refreshInFlightRef = useRef(false);
  const refreshQueuedRef = useRef(false);
  const requestSeqRef = useRef(0);
  const appliedSeqRef = useRef(0);
  const wsLiveRef = useRef(false);

  const toggleTheme = useCallback(() => {
    setTheme((prev) => {
      const next: ThemeMode = prev === 'dark' ? 'light' : 'dark';
      document.documentElement.dataset.theme = next;
      try {
        window.localStorage.setItem(THEME_STORAGE_KEY, next);
      } catch {
        // Ignore storage errors in restricted contexts.
      }
      return next;
    });
  }, []);

  const toggleAlerts = useCallback(() => {
    setAlertsEnabled((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(ALERTS_STORAGE_KEY, next ? 'on' : 'off');
      } catch {
        // Ignore storage errors in restricted contexts.
      }
      if (
        next &&
        typeof window !== 'undefined' &&
        'Notification' in window &&
        Notification.permission === 'default'
      ) {
        void Notification.requestPermission().catch(() => undefined);
      }
      return next;
    });
  }, []);

  // Global Keyboard Shortcuts: 1/2/3/4 switch tabs; Alt+T toggles Dark/Light theme.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase() === 't') {
        e.preventDefault();
        toggleTheme();
        return;
      }
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      const target = e.target as HTMLElement | null;
      if (
        target &&
        (target.tagName === 'INPUT' ||
          target.tagName === 'TEXTAREA' ||
          target.tagName === 'SELECT' ||
          target.isContentEditable)
      ) {
        return;
      }
      if (e.key === '1') setTab('l2');
      else if (e.key === '2') setTab('gex');
      else if (e.key === '3') setTab('risk');
      else if (e.key === '4') setTab('audit');
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [toggleTheme]);

  const dismissToast = useCallback((id: number) => {
    const t = toastTimersRef.current.get(id);
    if (t !== undefined) {
      window.clearTimeout(t);
      toastTimersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const pushToast = useCallback((kind: ToastKind, title: string, detail?: string) => {
    const id = toastIdRef.current;
    toastIdRef.current += 1;
    setToasts((prev) => [...prev.slice(-3), { id, kind, title, detail }]);
    const timer = window.setTimeout(() => {
      toastTimersRef.current.delete(id);
      setToasts((prev) => prev.filter((item) => item.id !== id));
    }, 4500);
    toastTimersRef.current.set(id, timer);
  }, []);

  useEffect(() => {
    const timers = toastTimersRef.current;
    return () => {
      for (const t of timers.values()) {
        window.clearTimeout(t);
      }
      timers.clear();
    };
  }, []);

  // Update browser tab title dynamically whenever live approvals are pending,
  // and fire opt-in OS Notification + subtle two-tone chime for newly arrived pending IDs.
  useEffect(() => {
    const pendingList = approvals.filter((item) => item.status === 'pending');
    document.title =
      pendingList.length > 0
        ? `(${pendingList.length}) Approve Live Order — Tapehelm`
        : 'Tapehelm — AI Firewall & L2 Paper Sandbox';

    const newlyArrived = pendingList.filter((item) => !seenPendingIdsRef.current.has(item.id));
    for (const item of pendingList) {
      seenPendingIdsRef.current.add(item.id);
    }
    if (alertsEnabled && newlyArrived.length > 0) {
      playApprovalChime();
      if (
        typeof window !== 'undefined' &&
        'Notification' in window &&
        Notification.permission === 'granted'
      ) {
        for (const item of newlyArrived) {
          const estInr =
            item.estimated_value_paise !== null
              ? ` · ₹${(item.estimated_value_paise / 100).toLocaleString('en-IN', {
                  minimumFractionDigits: 2,
                  maximumFractionDigits: 2,
                })}`
              : '';
          try {
            const n = new Notification(`Approve Live Order (${item.id})`, {
              body: `kite ${item.argv.join(' ')}${estInr}`,
              tag: item.id,
            });
            n.onclick = () => {
              window.focus();
              n.close();
            };
          } catch {
            // Ignore Notification constructor errors in headless/sandboxed contexts.
          }
        }
      }
    }
  }, [approvals, alertsEnabled]);

  const refreshCore = useCallback(async () => {
    if (refreshInFlightRef.current) {
      refreshQueuedRef.current = true;
      return;
    }
    refreshInFlightRef.current = true;
    const reqSeq = requestSeqRef.current + 1;
    requestSeqRef.current = reqSeq;
    try {
      const [h, p, r, a] = await Promise.all([
        apiFetch<HealthResponse>('/api/health'),
        apiFetch<PaperResponse>('/api/paper'),
        apiFetch<RiskFeedResponse>('/api/risk/feed'),
        apiFetch<ApprovalsResponse>('/api/approvals').catch(
          (): ApprovalsResponse => ({ approvals: [] }),
        ),
      ]);
      if (reqSeq < appliedSeqRef.current) {
        return;
      }
      appliedSeqRef.current = reqSeq;
      setHealth(h);
      setPaper(p);
      setRisk(r);
      setApprovals(a.approvals ?? []);
      setPriceHistory((prev) => {
        const next: Record<string, SparkSample[]> = { ...prev };
        let changed = false;
        for (const t of p.ticks || []) {
          const tokKey = String(t.instrument_token);
          const current = next[tokKey] ?? [];
          const updated = appendSparkSample(
            current,
            { ts_ns: t.ts_ns, price: t.last_price, qty: Math.max(1, t.last_qty) },
            MAX_SPARKLINE_SAMPLES,
          );
          if (updated !== current) {
            next[tokKey] = updated;
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    } catch (e) {
      if (e instanceof UnauthorizedError) {
        setToken(null);
      }
      throw e;
    } finally {
      refreshInFlightRef.current = false;
      if (refreshQueuedRef.current) {
        refreshQueuedRef.current = false;
        void refreshCore().catch(() => undefined);
      }
    }
  }, []);

  const refreshGex = useCallback(async (overrideUnderlying?: string) => {
    const target = (overrideUnderlying ?? gexUnderlyingRef.current ?? 'NIFTY').trim().toUpperCase();
    gexUnderlyingRef.current = target;
    setGexUnderlying(target);
    setGexLoading(true);
    try {
      setGex(
        await apiFetch<GexResponse>(`/api/gex?underlying=${encodeURIComponent(target)}`),
      );
    } catch {
      // Offline non-demo Kite CLI may return 502; preserve existing state quietly.
    } finally {
      setGexLoading(false);
    }
  }, []);

  const refreshKiteAccount = useCallback(async (forceRefresh = false) => {
    setKiteAccountLoading(true);
    try {
      const qs = forceRefresh ? '?refresh=1' : '';
      setKiteAccount(await apiFetch<KiteAccountResponse>(`/api/kite/account${qs}`));
    } catch {
      // Keep existing snapshot quietly if transient refresh fails.
    } finally {
      setKiteAccountLoading(false);
    }
  }, []);

  const refreshAudit = useCallback(async () => {
    try {
      setAudit(await apiFetch<AuditReport>('/api/audit'));
    } catch {
      // Offline Kite CLI without --csv may return 502 on initial load; user can drop a CSV.
    }
  }, []);

  useEffect(() => {
    if (!token) return;
    void refreshCore().catch((e) => {
      pushToast('error', 'Telemetry sync error', e instanceof Error ? e.message : String(e));
    });
    void refreshGex();
    void refreshAudit();
    void refreshKiteAccount(false);

    let unmounted = false;
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;

    const connectWs = () => {
      if (unmounted) return;
      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      ws = new WebSocket(
        `${proto}//${window.location.host}/ws/stream?token=${encodeURIComponent(token)}`,
      );
      ws.onopen = () => {
        wsLiveRef.current = true;
        if (!unmounted) setWsConnected(true);
      };
      ws.onmessage = () => {
        if (!unmounted) void refreshCore().catch(() => undefined);
      };
      ws.onclose = () => {
        wsLiveRef.current = false;
        if (unmounted) return;
        setWsConnected(false);
        reconnectTimer = window.setTimeout(connectWs, 2000);
      };
      ws.onerror = () => {
        ws?.close();
      };
    };

    connectWs();
    const pollTimer = window.setInterval(() => {
      if (!wsLiveRef.current) {
        void refreshCore().catch(() => undefined);
      }
    }, 1500);

    return () => {
      unmounted = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      ws?.close();
      window.clearInterval(pollTimer);
    };
  }, [token, refreshCore, refreshGex, refreshAudit, refreshKiteAccount, pushToast]);

  // Resolve active L2 book instrument and auto-sync Order Ticket Symbol + Exchange
  // whenever the active book loads or switches (unless user manually edited the ticket).
  useEffect(() => {
    const ticks = paper?.ticks ?? [];
    if (ticks.length === 0) return;

    const activeTok =
      selectedBookToken !== null && ticks.some((t) => t.instrument_token === selectedBookToken)
        ? selectedBookToken
        : ticks[0].instrument_token;
    if (selectedBookToken !== activeTok) {
      setSelectedBookToken(activeTok);
    }

    const meta = paper?.token_to_symbol?.[String(activeTok)];
    let resolvedSym = meta?.symbol ?? '';
    let resolvedExch = meta?.exchange ?? '';

    if (!resolvedSym) {
      for (const [sym, tok] of Object.entries(paper?.symbol_tokens ?? {})) {
        if (tok === activeTok) {
          resolvedSym = sym;
          break;
        }
      }
    }
    if (!resolvedSym) {
      resolvedSym = String(activeTok);
    }
    if (!resolvedExch) {
      resolvedExch =
        resolvedSym.endsWith('CE') || resolvedSym.endsWith('PE') || resolvedSym.endsWith('FUT')
          ? 'NFO'
          : 'NSE';
    }

    const syncKey = `${activeTok}:${resolvedExch}:${resolvedSym}`;
    if (!ticketEditedRef.current && lastSyncedBookKeyRef.current !== syncKey) {
      lastSyncedBookKeyRef.current = syncKey;
      setSymbol(resolvedSym);
      setExchange(resolvedExch);
    }
  }, [paper, selectedBookToken]);

  const handleSelectBookToken = useCallback(
    (tok: number) => {
      ticketEditedRef.current = false;
      lastSyncedBookKeyRef.current = null;
      setSelectedBookToken(tok);
    },
    [],
  );

  const handleUserEditSymbol = useCallback((val: string) => {
    ticketEditedRef.current = true;
    setSymbol(val);
  }, []);

  const handleUserEditExchange = useCallback((val: string) => {
    ticketEditedRef.current = true;
    setExchange(val);
  }, []);

  const submitPaperOrder = async () => {
    setSubmittingOrder(true);
    try {
      const body: Record<string, unknown> = {
        exchange,
        symbol: symbol.trim(),
        side,
        order_type: orderType,
        product: 'NRML',
        quantity: Math.max(1, Number.parseInt(qty, 10) || 1),
      };
      if ((orderType === 'LIMIT' || orderType === 'SL') && limitPrice.trim()) {
        body.limit_price = limitPrice.trim();
      }
      if (
        (orderType === 'SL' || orderType === 'SL-M' || orderType === 'TRAILING_SL') &&
        triggerPrice.trim()
      ) {
        body.trigger_price = triggerPrice.trim();
      }
      if (orderType === 'TRAILING_SL' && trailingOffset.trim()) {
        body.trailing_offset = trailingOffset.trim();
      }
      if (orderNote.trim()) {
        body.note = orderNote.trim();
      }

      const res = await apiFetch<{
        status: string;
        order_id?: string;
        rule?: string;
        reason?: string;
        filled_qty?: number;
        remaining_qty?: number;
      }>('/api/paper/order', { method: 'POST', body: JSON.stringify(body) });

      if (res.status === 'blocked') {
        pushToast('error', `Blocked [${res.rule ?? 'RISK'}]`, res.reason ?? undefined);
      } else if (res.status === 'open') {
        pushToast(
          'warn',
          `Resting Order Placed (${res.order_id ?? orderType})`,
          `${side} ${res.remaining_qty ?? qty} ${symbol.trim()}`,
        );
      } else if (res.status === 'partial') {
        pushToast(
          'info',
          `Partial L2 Fill (${res.order_id ?? ''})`,
          `Filled ${res.filled_qty ?? 0}, resting ${res.remaining_qty ?? 0}`,
        );
      } else {
        pushToast(
          'success',
          'Paper Fill Executed',
          `${side} ${res.filled_qty ?? qty} ${symbol.trim()} (${orderType})`,
        );
      }
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Order rejected', e instanceof Error ? e.message : String(e));
    } finally {
      setSubmittingOrder(false);
    }
  };

  const quickFlattenPosition = async (
    posSym: string,
    closeSide: 'BUY' | 'SELL',
    absQty: number,
  ) => {
    try {
      const res = await apiFetch<{
        status: string;
        rule?: string;
        reason?: string;
        filled_qty?: number;
      }>('/api/paper/order', {
        method: 'POST',
        body: JSON.stringify({
          exchange,
          symbol: posSym,
          side: closeSide,
          order_type: 'MARKET',
          product: 'NRML',
          quantity: absQty,
          note: 'flatten position',
        }),
      });
      if (res.status === 'blocked') {
        pushToast('error', `Flatten Blocked [${res.rule ?? 'RISK'}]`, res.reason);
      } else {
        pushToast('success', 'Position Flattened', `${closeSide} ${res.filled_qty ?? absQty} ${posSym}`);
      }
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Flatten failed', e instanceof Error ? e.message : String(e));
    }
  };

  const cancelOpenOrder = async (orderId: string) => {
    try {
      await apiFetch(`/api/paper/order/${encodeURIComponent(orderId)}/cancel`, { method: 'POST' });
      pushToast('info', 'Order Cancelled', orderId);
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Cancel failed', e instanceof Error ? e.message : String(e));
    }
  };

  const modifyOpenOrder = async (
    orderId: string,
    patch: { quantity?: number; limit_price?: string; trigger_price?: string },
  ) => {
    try {
      const res = await apiFetch<{ status: string; rule?: string; reason?: string }>(
        `/api/paper/order/${encodeURIComponent(orderId)}/modify`,
        { method: 'POST', body: JSON.stringify(patch) },
      );
      if (res.status === 'blocked') {
        pushToast('error', `Modify Blocked [${res.rule ?? 'RISK'}]`, res.reason);
      } else {
        pushToast('success', 'Order Modified', `${orderId} (${res.status})`);
      }
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Modify failed', e instanceof Error ? e.message : String(e));
    }
  };

  const triggerKillSwitch = async () => {
    try {
      await apiFetch('/api/risk/kill-switch', {
        method: 'POST',
        body: JSON.stringify({ reason: 'Manual panic button' }),
      });
      pushToast(
        'error',
        'Kill Switch Latched',
        'Manual panic button — persisted to WAL across restarts.',
      );
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Kill switch failed', e instanceof Error ? e.message : String(e));
    }
  };

  const resetKillSwitch = async () => {
    try {
      await apiFetch('/api/risk/kill-switch/reset', { method: 'POST' });
      pushToast(
        'success',
        'Kill Switch Disarmed (Paper)',
        'Appended KILL_SWITCH:RESET_PAPER to WAL.',
      );
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Disarm rejected', e instanceof Error ? e.message : String(e));
    }
  };

  const fireTestOrder = async () => {
    try {
      const testSym = symbol.trim() || 'NIFTY26DECCE';
      const res = await apiFetch<{
        status: string;
        order_id?: string;
        rule?: string;
        reason?: string;
        filled_qty?: number;
      }>('/api/paper/order', {
        method: 'POST',
        body: JSON.stringify({
          exchange,
          symbol: testSym,
          side: 'BUY',
          order_type: 'MARKET',
          product: 'NRML',
          quantity: 1,
          note: 'firewall self-test',
        }),
      });
      if (res.status === 'blocked') {
        pushToast('error', `Test Order Blocked [${res.rule ?? 'RISK'}]`, res.reason);
      } else {
        pushToast(
          'success',
          'Test Order Evaluated (ALLOWED)',
          `BUY 1 ${testSym} cleared all 6 pre-trade risk gates.`,
        );
      }
      await refreshCore();
    } catch (e) {
      pushToast('error', 'Test order failed', e instanceof Error ? e.message : String(e));
    }
  };

  const uploadCsv = async (file: File) => {
    setCsvUploading(true);
    try {
      const text = await file.text();
      const detected = detectBrokerCsvLabel(null, text);
      const rep = await apiFetch<AuditReport>('/api/audit/csv', {
        method: 'POST',
        headers: { 'Content-Type': 'text/csv' },
        body: text,
      });
      setUploadedBrokerHint(detectBrokerCsvLabel(rep.broker_format ?? null, text) || detected);
      setAudit(rep);
      pushToast(
        'success',
        `Imported ${detected} CSV`,
        `${rep.round_trip_count} round-trips analyzed from ${file.name}`,
      );
    } catch (e) {
      pushToast('error', 'CSV parse error', e instanceof Error ? e.message : String(e));
    } finally {
      setCsvUploading(false);
    }
  };

  const handlePickDepthPrice = (priceStr: string) => {
    setLimitPrice(priceStr);
    if (orderType === 'MARKET' || orderType === 'SL-M' || orderType === 'TRAILING_SL') {
      setOrderType('LIMIT');
    }
    pushToast('info', 'Limit Price Loaded', `₹${priceStr}`);
  };

  const subscribeSymbol = async (display: string) => {
    try {
      const res = await apiFetch<{
        instrument_token: number;
        exchange: string;
        symbol: string;
        display: string;
        is_synthetic: boolean;
      }>('/api/market/subscribe', {
        method: 'POST',
        body: JSON.stringify({ symbol: display }),
      });
      const freshPaper = await apiFetch<PaperResponse>('/api/paper');
      ticketEditedRef.current = false;
      lastSyncedBookKeyRef.current = `${res.instrument_token}:${res.exchange}:${res.symbol}`;
      setPaper(freshPaper);
      setSelectedBookToken(res.instrument_token);
      setSymbol(res.symbol);
      setExchange(res.exchange);
      pushToast(
        'info',
        res.is_synthetic ? 'Subscribed (Synthetic)' : 'Subscribed Live',
        res.display,
      );
      void refreshCore().catch(() => undefined);
    } catch (e) {
      pushToast('error', 'Subscribe failed', e instanceof Error ? e.message : String(e));
    }
  };

  if (!token) {
    return (
      <div
        className="min-h-screen flex items-center justify-center p-6"
        style={{ background: 'var(--bg-canvas)' }}
      >
        <div className="th-panel max-w-md w-full p-6 gap-3">
          <div className="flex items-center gap-2.5">
            <TapehelmMark size={22} />
            <h1
              className="m-0 font-sans text-[16px] font-semibold tracking-[-0.02em]"
              style={{ color: 'var(--text-primary)' }}
            >
              Tapehelm
            </h1>
          </div>
          <p className="text-[13px] leading-relaxed m-0" style={{ color: 'var(--text-secondary)' }}>
            Session bearer token missing. Open the authenticated localhost URL printed by{' '}
            <code
              className="font-mono-num px-1.5 py-0.5 rounded"
              style={{ background: 'var(--bg-elevated)', color: 'var(--text-primary)' }}
            >
              tapehelm up
            </code>
            .
          </p>
          <div className="flex items-center gap-1.5 text-[12px] pt-1" style={{ color: 'var(--text-muted)' }}>
            <IconLock size={12} />
            <span>256-bit per-launch loopback authentication required</span>
          </div>
        </div>
      </div>
    );
  }

  const approvePending = useCallback(
    async (id: string, code: string) => {
      setDecidingApprovalId(id);
      try {
        await apiFetch(`/api/approvals/${encodeURIComponent(id)}/approve`, {
          method: 'POST',
          body: JSON.stringify({ code, decided_by: 'console_ui' }),
        });
        pushToast('success', 'Live command approved', `${id} signed off via browser console.`);
        await refreshCore();
      } catch (e) {
        pushToast('error', 'Approval failed', e instanceof Error ? e.message : String(e));
      } finally {
        setDecidingApprovalId(null);
      }
    },
    [pushToast, refreshCore],
  );

  const rejectPending = useCallback(
    async (id: string, reason = 'Rejected from browser console') => {
      setDecidingApprovalId(id);
      try {
        await apiFetch(`/api/approvals/${encodeURIComponent(id)}/reject`, {
          method: 'POST',
          body: JSON.stringify({ reason, decided_by: 'console_ui' }),
        });
        pushToast('info', 'Live command rejected', `${id} rejected and logged to WAL.`);
        await refreshCore();
      } catch (e) {
        pushToast('error', 'Reject failed', e instanceof Error ? e.message : String(e));
      } finally {
        setDecidingApprovalId(null);
      }
    },
    [pushToast, refreshCore],
  );

  const hasLiveTicks = (paper?.ticks?.length ?? 0) > 0;
  const demoReplay = Boolean(health?.demo_replay ?? paper?.demo_replay);
  const openOrdersCount = paper?.open_orders?.length ?? 0;
  const blockedRiskCount = (risk?.events ?? []).filter((e) => e.verdict === 'BLOCKED').length;
  const killTripped = Boolean(health?.kill_switch_tripped || risk?.kill_switch_tripped);
  const killSwitchReason = risk?.kill_switch_reason ?? paper?.kill_switch_reason ?? null;
  const killSwitchLatchedAtMs =
    risk?.kill_switch_latched_at_ms ?? paper?.kill_switch_latched_at_ms ?? null;
  const modeLabel = health?.mode ?? 'PAPER_ONLY';
  const pendingApprovals = approvals.filter((item) => item.status === 'pending');

  return (
    <div className="th-app-shell">
      <TopBar
        tab={tab}
        onSelectTab={setTab}
        theme={theme}
        onToggleTheme={toggleTheme}
        health={health}
        wsConnected={wsConnected}
        hasLiveTicks={hasLiveTicks}
        demoReplay={demoReplay}
        openOrdersCount={openOrdersCount}
        blockedRiskCount={blockedRiskCount}
        pendingApprovalsCount={pendingApprovals.length}
        alertsEnabled={alertsEnabled}
        onToggleAlerts={toggleAlerts}
        onTriggerKillSwitch={triggerKillSwitch}
        onResetKillSwitch={resetKillSwitch}
      />

      {pendingApprovals.length > 0 && (
        <section
          aria-label="Pending Live Approvals"
          data-testid="pending-approvals-banner"
          className="px-4 pt-3 max-w-[1640px] w-full mx-auto"
        >
          <div className="flex flex-col gap-2">
            {pendingApprovals.map((item) => {
              const busy = decidingApprovalId === item.id;
              const estInr =
                item.estimated_value_paise !== null
                  ? `₹${(item.estimated_value_paise / 100).toLocaleString('en-IN', {
                      minimumFractionDigits: 2,
                      maximumFractionDigits: 2,
                    })}`
                  : null;
              const totalTtlSecs = Math.max(
                1,
                Math.round((item.expires_at_epoch_ms - item.created_at_epoch_ms) / 1000) || 60,
              );
              const ttlPct = Math.max(
                0,
                Math.min(100, Math.round((item.remaining_ttl_secs / totalTtlSecs) * 100)),
              );
              return (
                <div key={item.id} className="th-approval-card">
                  <div className="p-3.5 flex flex-col md:flex-row md:items-center md:justify-between gap-3">
                    <div className="flex flex-col gap-2 min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2 text-[12px]">
                        <span className="th-badge th-badge-warn">PENDING LIVE APPROVAL</span>
                        <span
                          className="font-mono-num font-semibold"
                          style={{ color: 'var(--text-primary)' }}
                        >
                          {item.id}
                        </span>
                        <span className="th-badge th-badge-mono">{item.command_family}</span>
                        {item.code && (
                          <span
                            className="font-mono-num text-[12px] font-semibold px-2 py-0.5 rounded border"
                            style={{
                              borderColor: 'var(--warn-border)',
                              color: 'var(--text-primary)',
                              background: 'var(--bg-elevated)',
                            }}
                          >
                            Code: {item.code}
                          </span>
                        )}
                        <span
                          className="font-mono-num text-[12px]"
                          style={{ color: 'var(--text-muted)' }}
                        >
                          Expires in {item.remaining_ttl_secs}s
                        </span>
                      </div>
                      <code className="th-approval-cmd">kite {item.argv.join(' ')}</code>
                    </div>

                    <div className="flex items-center gap-3 shrink-0 md:pl-3 md:border-l" style={{ borderColor: 'var(--border-hairline)' }}>
                      {estInr && (
                        <div className="flex flex-col items-end pr-1">
                          <span
                            className="text-[11px] font-medium"
                            style={{ color: 'var(--text-muted)' }}
                          >
                            Est. Notional
                          </span>
                          <span
                            className="font-mono-num text-[18px] font-semibold tracking-[-0.02em]"
                            style={{ color: 'var(--text-primary)' }}
                          >
                            {estInr}
                          </span>
                        </div>
                      )}
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => void rejectPending(item.id)}
                          className="th-btn font-medium"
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
                          onClick={() => item.code && void approvePending(item.id, item.code)}
                          className="th-btn font-semibold"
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
                  </div>
                  <div className="th-approval-ttl-track" aria-hidden="true">
                    <div className="th-approval-ttl-bar" style={{ width: `${ttlPct}%` }} />
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}

      <main className="th-workspace">
        {tab === 'l2' && (
          <L2Workspace
            paper={paper}
            kiteAccount={kiteAccount}
            kiteSessionStatus={health?.kite_session_status}
            kiteAccountLoading={kiteAccountLoading}
            onRefreshKiteAccount={() => refreshKiteAccount(true)}
            selectedBookToken={selectedBookToken}
            onSelectBookToken={handleSelectBookToken}
            priceHistory={priceHistory}
            killSwitchTripped={killTripped}
            killSwitchReason={killSwitchReason}
            killSwitchLatchedAtMs={killSwitchLatchedAtMs}
            maxDailyLossPaise={audit?.max_daily_loss_paise ?? 300_000}
            symbol={symbol}
            setSymbol={handleUserEditSymbol}
            exchange={exchange}
            setExchange={handleUserEditExchange}
            side={side}
            setSide={setSide}
            orderType={orderType}
            setOrderType={setOrderType}
            qty={qty}
            setQty={setQty}
            limitPrice={limitPrice}
            setLimitPrice={setLimitPrice}
            triggerPrice={triggerPrice}
            setTriggerPrice={setTriggerPrice}
            trailingOffset={trailingOffset}
            setTrailingOffset={setTrailingOffset}
            orderNote={orderNote}
            setOrderNote={setOrderNote}
            submittingOrder={submittingOrder}
            onSubmitOrder={submitPaperOrder}
            onCancelOrder={cancelOpenOrder}
            onModifyOrder={modifyOpenOrder}
            onQuickFlattenPosition={quickFlattenPosition}
            onPickDepthPrice={handlePickDepthPrice}
            onSubscribeSymbol={subscribeSymbol}
          />
        )}

        {tab === 'gex' && (
          <GexWorkspace
            gex={gex}
            selectedUnderlying={gexUnderlying}
            onSelectUnderlying={refreshGex}
            loading={gexLoading}
            onRefresh={() => refreshGex()}
          />
        )}

        {tab === 'risk' && (
          <RiskWorkspace
            risk={risk}
            mode={modeLabel}
            health={health}
            alertsEnabled={alertsEnabled}
            onToggleAlerts={toggleAlerts}
            approvals={approvals}
            decidingApprovalId={decidingApprovalId}
            onApprovePending={approvePending}
            onRejectPending={rejectPending}
            onTriggerKillSwitch={triggerKillSwitch}
            onFireTestOrder={fireTestOrder}
          />
        )}

        {tab === 'audit' && (
          <AuditWorkspace
            audit={audit}
            uploadedBrokerHint={uploadedBrokerHint}
            uploading={csvUploading}
            onUploadCsv={uploadCsv}
          />
        )}
      </main>

      <ToastViewport toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
