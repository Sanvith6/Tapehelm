import {
  computeAuditCurves,
  computeSparklineSeries,
  extractTokenFromHash,
  formatE4,
  formatInr,
  formatPaise,
  type SparkSample,
} from './utils/formatCore.js';

const TOKEN_KEY = 'tapehelm_session_token';

let memToken: string | null = null;

export function captureTokenFromHash(): string | null {
  const extracted = extractTokenFromHash(window.location.hash);
  if (extracted) {
    memToken = extracted;
    try {
      window.sessionStorage.setItem(TOKEN_KEY, extracted);
    } catch {
      // Ignore storage errors in restricted contexts.
    }
    window.history.replaceState(null, '', window.location.pathname + window.location.search);
    return extracted;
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

export function clearToken(): void {
  memToken = null;
  try {
    window.sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    // Ignore storage errors in restricted contexts.
  }
}

export class UnauthorizedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'UnauthorizedError';
  }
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
  if (resp.status === 401) {
    clearToken();
    throw new UnauthorizedError('401: session token expired or server restarted');
  }
  if (!resp.ok) {
    const text = await resp.text();
    throw new Error(`${resp.status}: ${text}`);
  }
  return (await resp.json()) as T;
}

export {
  computeAuditCurves,
  computeSparklineSeries,
  formatE4,
  formatInr,
  formatPaise,
  type SparkSample,
};
