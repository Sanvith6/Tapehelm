import { spawn, type ChildProcess } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';

const HERE = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(HERE, '..', '..');
const EXE_EXT = process.platform === 'win32' ? '.exe' : '';

export const TAPEHELM_BIN =
  process.env.TAPEHELM_BIN || path.join(REPO_ROOT, 'target', 'release', `tapehelm${EXE_EXT}`);

export const FIXTURES = {
  zerodha: path.join(REPO_ROOT, 'tests', 'fixtures', 'sample_console_tradebook.csv'),
  dhan: path.join(REPO_ROOT, 'tests', 'fixtures', 'sample_dhan_tradebook.csv'),
  fyers: path.join(REPO_ROOT, 'tests', 'fixtures', 'sample_fyers_tradebook.csv'),
  upstox: path.join(REPO_ROOT, 'tests', 'fixtures', 'sample_upstox_tradebook.csv'),
};

export interface LiveTapehelmServer {
  child: ChildProcess;
  tmpDir: string;
  consoleFile: string;
  baseUrl: string;
  authUrl: string;
  port: number;
  token: string;
  stop: () => Promise<void>;
}

/**
 * Spawns the real compiled `tapehelm` binary with a fresh isolated temp WAL and
 * `TAPEHELM_KITE_BIN=nonexistent_kite_e2e` (offline demo replay + synthetic GEX).
 */
export async function startTapehelmServer(): Promise<LiveTapehelmServer> {
  if (!fs.existsSync(TAPEHELM_BIN)) {
    throw new Error(
      `Compiled tapehelm binary not found at ${TAPEHELM_BIN}. Run \`cargo build --release -p th-cli\` first.`,
    );
  }
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'tapehelm-pw-e2e-'));
  const walPath = path.join(tmpDir, 'e2e.wal');
  const consoleFile = path.join(tmpDir, 'console.json');

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    USERPROFILE: tmpDir,
    HOME: tmpDir,
    TAPEHELM_KITE_BIN: 'nonexistent_kite_e2e',
    TAPEHELM_CONSOLE_FILE: consoleFile,
    MOCK_KITE_CONFIRM_TRIPWIRE: '1',
  };

  const child = spawn(
    TAPEHELM_BIN,
    [
      'up',
      '--port',
      '0',
      '--demo-replay',
      '--compat',
      'openalgo-v1',
      '--csv',
      FIXTURES.zerodha,
      '--wal',
      walPath,
    ],
    {
      cwd: REPO_ROOT,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );

  let stderrBuf = '';
  child.stderr.on('data', (chunk) => {
    stderrBuf += chunk.toString('utf8');
  });

  const info = await new Promise<{ baseUrl: string; authUrl: string; port: number; token: string }>(
    (resolve, reject) => {
      const timer = setTimeout(() => {
        reject(new Error(`Timed out waiting for tapehelm console URL.\nstderr:\n${stderrBuf}`));
      }, 15_000);

      const rl = readline.createInterface({ input: child.stdout });
      rl.on('line', (line) => {
        const m = line.match(/http:\/\/127\.0\.0\.1:(\d+)\/#token=([0-9a-fA-F]+)/);
        if (m) {
          clearTimeout(timer);
          rl.close();
          const port = Number(m[1]);
          const token = m[2];
          resolve({
            baseUrl: `http://127.0.0.1:${port}`,
            authUrl: `http://127.0.0.1:${port}/#token=${token}`,
            port,
            token,
          });
        }
      });

      child.once('exit', (code, signal) => {
        clearTimeout(timer);
        rl.close();
        reject(
          new Error(
            `tapehelm exited prematurely (code=${code}, signal=${signal}).\nstderr:\n${stderrBuf}`,
          ),
        );
      });
    },
  );

  const stop = async () => {
    if (child.exitCode === null && child.signalCode === null) {
      const exited = new Promise<void>((resolve) => {
        child.once('exit', () => resolve());
      });
      child.kill('SIGTERM');
      const killer = setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill('SIGKILL');
        }
      }, 4_000);
      killer.unref();
      await exited;
      clearTimeout(killer);
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  };

  return { child, tmpDir, consoleFile, ...info, stop };
}

export interface ErrorCollector {
  assertZeroErrors: () => void;
  errors: string[];
}

/**
 * Attaches strict listeners failing on ANY uncaught pageerror, console.error,
 * CSP violation, or HTTP 5xx response.
 */
export function attachStrictErrorGuards(page: Page): ErrorCollector {
  const errors: string[] = [];

  page.on('pageerror', (err) => {
    errors.push(`[pageerror] ${err.message}`);
  });

  page.on('console', (msg) => {
    const text = msg.text();
    if (msg.type() === 'error' || /content security policy/i.test(text)) {
      errors.push(`[console.${msg.type()}] ${text}`);
    }
  });

  page.on('response', (resp) => {
    if (resp.status() >= 500) {
      errors.push(`[http ${resp.status()}] ${resp.url()}`);
    }
  });

  return {
    errors,
    assertZeroErrors: () => {
      if (errors.length > 0) {
        throw new Error(`Strict browser error guard tripped:\n${errors.join('\n')}`);
      }
    },
  };
}
