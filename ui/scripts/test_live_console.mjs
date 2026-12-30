// Zero-dependency live embedded console API, asset, and security header contract test.
// Spawns the compiled `tapehelm` binary (`TAPEHELM_BIN` or `target/release/tapehelm(.exe)`),
// exercises every endpoint consumed by `ui/src/App.tsx`, verifies fail-closed auth/Origin
// enforcement, and cleanly terminates the process on exit.
//
// Run with: node --test ui/scripts/test_live_console.mjs

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const EXE_EXT = process.platform === 'win32' ? '.exe' : '';
const TAPEHELM_BIN =
  process.env.TAPEHELM_BIN || path.join(REPO_ROOT, 'target', 'release', `tapehelm${EXE_EXT}`);
const MOCK_KITE_BIN =
  process.env.TAPEHELM_KITE_BIN || path.join(REPO_ROOT, 'target', 'release', `mock-kite${EXE_EXT}`);
const CSV_FIXTURE = path.join(REPO_ROOT, 'tests', 'fixtures', 'sample_console_tradebook.csv');

async function startConsoleServer() {
  assert.ok(fs.existsSync(TAPEHELM_BIN), `tapehelm binary not found: ${TAPEHELM_BIN}`);
  assert.ok(fs.existsSync(CSV_FIXTURE), `CSV fixture not found: ${CSV_FIXTURE}`);

  const env = { ...process.env, MOCK_KITE_CONFIRM_TRIPWIRE: '1' };
  if (fs.existsSync(MOCK_KITE_BIN)) {
    env.TAPEHELM_KITE_BIN = MOCK_KITE_BIN;
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'tapehelm-live-console-'));
  const walPath = path.join(tmpDir, 'console.wal');
  env.USERPROFILE = tmpDir;
  env.HOME = tmpDir;
  env.TAPEHELM_CONSOLE_FILE = path.join(tmpDir, 'console.json');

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
      CSV_FIXTURE,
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

  const urlPromise = new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(new Error(`Timed out waiting for tapehelm console URL. stderr:\n${stderrBuf}`));
    }, 15_000);

    const rl = readline.createInterface({ input: child.stdout });
    rl.on('line', (line) => {
      const m = line.match(/http:\/\/127\.0\.0\.1:(\d+)\/#token=([0-9a-fA-F]+)/);
      if (m) {
        clearTimeout(timer);
        rl.close();
        resolve({
          baseUrl: `http://127.0.0.1:${m[1]}`,
          port: Number(m[1]),
          token: m[2],
        });
      }
    });

    child.once('exit', (code, signal) => {
      clearTimeout(timer);
      rl.close();
      reject(new Error(`tapehelm exited early (code=${code}, signal=${signal}). stderr:\n${stderrBuf}`));
    });
  });

  const info = await urlPromise;
  return { child, tmpDir, ...info, getStderr: () => stderrBuf };
}

async function stopChild(child) {
  if (!child || child.exitCode !== null || child.signalCode !== null) {
    return;
  }
  const exited = new Promise((resolve) => {
    child.once('exit', resolve);
  });
  child.kill('SIGTERM');
  const timer = setTimeout(() => {
    if (child.exitCode === null && child.signalCode === null) {
      child.kill('SIGKILL');
    }
  }, 5_000);
  timer.unref();
  await exited;
  clearTimeout(timer);
}

test('live embedded console serves assets, security headers, API contracts, and enforces risk/auth', async () => {
  const srv = await startConsoleServer();
  const authHeaders = { Authorization: `Bearer ${srv.token}` };

  try {
    // 1. HTML shell + security headers + built JS/CSS assets
    const rootResp = await fetch(`${srv.baseUrl}/`);
    assert.equal(rootResp.status, 200);
    const csp = rootResp.headers.get('content-security-policy');
    assert.ok(csp && csp.length > 0, 'missing Content-Security-Policy header');
    assert.equal(rootResp.headers.get('x-frame-options'), 'DENY');

    const html = await rootResp.text();
    const scriptMatch = html.match(/<script[^>]+src="([^"]+)"/i);
    const styleMatch = html.match(/<link[^>]+href="([^"]+\.css)"/i);
    assert.ok(scriptMatch, 'index.html missing <script src="...">');
    assert.ok(styleMatch, 'index.html missing <link rel="stylesheet" href="...css">');

    for (const assetPath of [scriptMatch[1], styleMatch[1]]) {
      const normalized = assetPath.startsWith('/') ? assetPath : `/${assetPath}`;
      const assetResp = await fetch(`${srv.baseUrl}${normalized}`);
      assert.equal(assetResp.status, 200, `asset ${normalized} failed`);
      const body = await assetResp.arrayBuffer();
      assert.ok(body.byteLength > 0, `asset ${normalized} was empty`);
    }

    // 2. GET /api/health
    const healthResp = await fetch(`${srv.baseUrl}/api/health`, { headers: authHeaders });
    assert.equal(healthResp.status, 200);
    const health = await healthResp.json();
    assert.equal(health.kite_ok, true);
    assert.equal(health.mode, 'PAPER_ONLY');
    assert.equal(typeof health.wal_seq, 'number');
    assert.equal(health.kill_switch_tripped, false);
    const initialWalSeq = health.wal_seq;

    // 2b. GET /api/kite/account (read-only demo snapshot -> 200 OK, authenticated: false)
    const acctResp = await fetch(`${srv.baseUrl}/api/kite/account`, { headers: authHeaders });
    assert.equal(acctResp.status, 200);
    const acct = await acctResp.json();
    assert.equal(acct.authenticated, false);
    assert.equal(acct.demo_replay, true);
    assert.equal(acct.available_margin_paise, 0);
    assert.ok(Array.isArray(acct.top_holdings));

    // 3. GET /api/paper (5-level depth)
    const paperResp = await fetch(`${srv.baseUrl}/api/paper`, { headers: authHeaders });
    assert.equal(paperResp.status, 200);
    const paper = await paperResp.json();
    assert.ok(Array.isArray(paper.ticks) && paper.ticks.length > 0, 'expected non-empty ticks');
    assert.equal(paper.ticks[0].bids.length, 5);
    assert.equal(paper.ticks[0].asks.length, 5);
    assert.equal(typeof paper.equity_paise, 'number');

    // 4. GET /api/gex
    const gexResp = await fetch(`${srv.baseUrl}/api/gex`, { headers: authHeaders });
    assert.equal(gexResp.status, 200);
    const gex = await gexResp.json();
    assert.equal(gex.underlying, 'NIFTY');
    assert.ok(Number.isFinite(gex.total_net_gex_inr), 'total_net_gex_inr must be finite');
    assert.ok(
      gex.gamma_flip_price === null || Number.isFinite(gex.gamma_flip_price),
      'gamma_flip_price must be null or finite',
    );
    assert.ok(Array.isArray(gex.rows) && gex.rows.length > 0, 'expected non-empty GEX rows');

    // 5. GET /api/risk/feed
    const riskResp = await fetch(`${srv.baseUrl}/api/risk/feed`, { headers: authHeaders });
    assert.equal(riskResp.status, 200);
    const risk = await riskResp.json();
    assert.equal(typeof risk.kill_switch_tripped, 'boolean');
    assert.ok(Array.isArray(risk.events), 'expected events array on /api/risk/feed');

    // 6. GET /api/audit (from --csv fixture, includes dynamic max_daily_loss_paise)
    const auditResp = await fetch(`${srv.baseUrl}/api/audit`, { headers: authHeaders });
    assert.equal(auditResp.status, 200);
    const audit = await auditResp.json();
    assert.equal(audit.round_trip_count, 9);
    assert.equal(audit.max_daily_loss_paise, 300000);
    assert.ok(Array.isArray(audit.round_trips) && audit.round_trips.length === 9);
    assert.equal(audit.revenge_trades, 2);
    assert.ok(Array.isArray(audit.counterfactuals) && audit.counterfactuals.length === 3);

    // 7. POST /api/paper/order (TRAILING_SL parks in open_orders, then cancel works)
    const orderSymbol = Object.keys(paper.symbol_tokens || {})[0] || 'NIFTY26DECCE';
    const trailResp = await fetch(`${srv.baseUrl}/api/paper/order`, {
      method: 'POST',
      headers: { ...authHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        exchange: 'NFO',
        symbol: orderSymbol,
        side: 'SELL',
        order_type: 'TRAILING_SL',
        product: 'NRML',
        quantity: 1,
        trailing_offset: '5.00',
        note: 'protect breakout',
        client_order_id: 'live-console-trail-1',
      }),
    });
    assert.equal(trailResp.status, 200);
    const trailBody = await trailResp.json();
    assert.equal(trailBody.status, 'open');
    assert.ok(trailBody.order_id, 'expected order_id on open TRAILING_SL order');

    const paperWithOpen = await (
      await fetch(`${srv.baseUrl}/api/paper`, { headers: authHeaders })
    ).json();
    assert.ok(Array.isArray(paperWithOpen.open_orders), 'expected open_orders array');
    const foundOpen = paperWithOpen.open_orders.find((o) => o.order_id === trailBody.order_id);
    assert.ok(foundOpen, 'resting TRAILING_SL order missing from /api/paper.open_orders');
    assert.equal(foundOpen.note, 'protect breakout');

    const cancelResp = await fetch(
      `${srv.baseUrl}/api/paper/order/${encodeURIComponent(trailBody.order_id)}/cancel`,
      { method: 'POST', headers: authHeaders },
    );
    assert.equal(cancelResp.status, 200);
    const cancelBody = await cancelResp.json();
    assert.equal(cancelBody.status, 'cancelled');

    const paperAfterCancel = await (
      await fetch(`${srv.baseUrl}/api/paper`, { headers: authHeaders })
    ).json();
    assert.equal(paperAfterCancel.open_orders.length, 0);

    // 8. POST /api/paper/order (MARKET) succeeds before kill switch
    const orderResp = await fetch(`${srv.baseUrl}/api/paper/order`, {
      method: 'POST',
      headers: { ...authHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        exchange: 'NFO',
        symbol: orderSymbol,
        side: 'BUY',
        order_type: 'MARKET',
        product: 'NRML',
        quantity: 1,
        note: 'entry thesis',
        client_order_id: 'live-console-test-1',
      }),
    });
    assert.equal(orderResp.status, 200);
    const orderBody = await orderResp.json();
    assert.equal(orderBody.status, 'simulated');

    const healthAfterOrder = await (
      await fetch(`${srv.baseUrl}/api/health`, { headers: authHeaders })
    ).json();
    assert.ok(healthAfterOrder.wal_seq > initialWalSeq, 'WAL seq must advance after order');

    // 9. POST /api/risk/kill-switch latches and blocks subsequent risk-increasing orders
    const ksResp = await fetch(`${srv.baseUrl}/api/risk/kill-switch`, {
      method: 'POST',
      headers: authHeaders,
    });
    assert.equal(ksResp.status, 200);
    const ksBody = await ksResp.json();
    assert.equal(ksBody.kill_switch_tripped, true);

    const blockedResp = await fetch(`${srv.baseUrl}/api/paper/order`, {
      method: 'POST',
      headers: { ...authHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({
        exchange: 'NFO',
        symbol: orderSymbol,
        side: 'BUY',
        order_type: 'MARKET',
        product: 'NRML',
        quantity: 1,
        client_order_id: 'live-console-test-2',
      }),
    });
    assert.equal(blockedResp.status, 200);
    const blockedBody = await blockedResp.json();
    assert.equal(blockedBody.status, 'blocked');
    assert.equal(blockedBody.rule, 'DAILY_LOSS_KILL_SWITCH');

    // 9. Auth and Origin enforcement
    const unauthResp = await fetch(`${srv.baseUrl}/api/health`);
    assert.equal(unauthResp.status, 401);

    const badOriginResp = await fetch(`${srv.baseUrl}/api/health`, {
      headers: { ...authHeaders, Origin: 'https://evil.test' },
    });
    assert.equal(badOriginResp.status, 403);
  } finally {
    await stopChild(srv.child);
    fs.rmSync(srv.tmpDir, { recursive: true, force: true });
  }
});
