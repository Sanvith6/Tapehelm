const TOKEN_KEY = 'tapehelm_session_token';

let memToken: string | null = null;

export function captureTokenFromHash(): string | null {
  const hash = window.location.hash;
  if (hash.startsWith('#token=')) {
    const val = decodeURIComponent(hash.slice('#token='.length).split('&')[0]);
    if (val.length > 0) {
      memToken = val;
      try {
        window.sessionStorage.setItem(TOKEN_KEY, val);
      } catch {
        // Ignore storage errors in restricted contexts.
      }
      window.history.replaceState(null, '', window.location.pathname + window.location.search);
      return val;
    }
  }
  if (memToken) return memToken;
  try {
    memToken = window.sessionStorage.getItem(TOKEN_KEY);
  } catch {
    memToken = null;
  }
  return memToken;
}

export function getToken(): string | null {
  return memToken;
}

export async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const token = getToken();
  const headers = new Headers(init?.headers);
  if (token) {
    headers.set('Authorization', `Bearer ${token}`);
  }
  if (init?.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  const resp = await fetch(path, { ...init, headers });
  if (!resp.ok) {
    const text = await resp.text();
    throw new Error(`${resp.status}: ${text}`);
  }
  return (await resp.json()) as T;
}

export function formatPaise(paise: number): string {
  const neg = paise < 0;
  const abs = Math.abs(paise);
  const rupees = Math.floor(abs / 100);
  const rem = abs % 100;
  return `${neg ? '-' : ''}Rs ${rupees.toLocaleString('en-IN')}.${String(rem).padStart(2, '0')}`;
}

export function formatE4(raw: number): string {
  const neg = raw < 0;
  const abs = Math.abs(raw);
  const whole = Math.floor(abs / 10000);
  const frac = Math.floor((abs % 10000) / 100);
  return `${neg ? '-' : ''}${whole}.${String(frac).padStart(2, '0')}`;
}

export function formatInr(val: number): string {
  const neg = val < 0;
  return `${neg ? '-' : ''}Rs ${Math.abs(val).toLocaleString('en-IN')}`;
}

export interface SparkSample {
  ts_ns: number;
  price: number;
  qty: number;
}

export function computeSparklineSeries(samples: SparkSample[]): {
  ltpPts: string;
  vwapPts: string;
  minPrice: number;
  maxPrice: number;
  latestVwap: number;
} | null {
  if (samples.length === 0) return null;
  let cumPv = 0;
  let cumQ = 0;
  const ltps: number[] = [];
  const vwaps: number[] = [];
  for (const s of samples) {
    const w = Math.max(1, s.qty);
    cumPv += s.price * w;
    cumQ += w;
    ltps.push(s.price);
    vwaps.push(Math.round(cumPv / cumQ));
  }
  const all = [...ltps, ...vwaps];
  const minPrice = Math.min(...all);
  const maxPrice = Math.max(...all);
  const span = Math.max(1, maxPrice - minPrice);
  const toPts = (arr: number[]) =>
    arr
      .map((v, i) => {
        const x = (i / Math.max(1, arr.length - 1)) * 100;
        const y = 30 - ((v - minPrice) / span) * 26;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(' ');
  return {
    ltpPts: toPts(ltps),
    vwapPts: toPts(vwaps),
    minPrice,
    maxPrice,
    latestVwap: vwaps[vwaps.length - 1],
  };
}

export function computeAuditCurves(
  roundTrips: { entry_date: string; net_pnl_paise: number }[],
  maxDailyLossPaise: number,
): { actualPts: string; cappedPts: string } | null {
  if (roundTrips.length === 0) return null;
  const cap = Math.abs(maxDailyLossPaise);
  const actual: number[] = [0];
  const capped: number[] = [0];
  let a = 0;
  let c = 0;
  const dayPnl = new Map<string, number>();
  for (const rt of roundTrips) {
    a += rt.net_pnl_paise;
    actual.push(a);
    const cur = dayPnl.get(rt.entry_date) ?? 0;
    if (cur > -cap) {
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
}
