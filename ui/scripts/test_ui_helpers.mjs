// Zero-dependency Node.js unit tests for Tapehelm UI helper logic.
// Run with: node --test scripts/test_ui_helpers.mjs

import assert from 'node:assert/strict';
import test from 'node:test';

// Mirrors ui/src/api.ts helper implementations (zero floating-point scaling drift).
function extractTokenFromHash(hash) {
  if (!hash.startsWith('#token=')) {
    return null;
  }
  const val = decodeURIComponent(hash.slice('#token='.length).split('&')[0]);
  return val.length > 0 ? val : null;
}

function formatPaise(paise) {
  const neg = paise < 0;
  const abs = Math.abs(paise);
  const rupees = Math.floor(abs / 100);
  const rem = abs % 100;
  return `${neg ? '-' : ''}Rs ${rupees.toLocaleString('en-IN')}.${String(rem).padStart(2, '0')}`;
}

function formatE4(raw) {
  const neg = raw < 0;
  const abs = Math.abs(raw);
  const whole = Math.floor(abs / 10000);
  const frac = Math.floor((abs % 10000) / 100);
  return `${neg ? '-' : ''}${whole}.${String(frac).padStart(2, '0')}`;
}

function formatInr(val) {
  const neg = val < 0;
  return `${neg ? '-' : ''}Rs ${Math.abs(val).toLocaleString('en-IN')}`;
}

function gexSignAndWidthPct(netGexInr, maxAbsGexInr) {
  const sign = netGexInr > 0 ? 'positive' : netGexInr < 0 ? 'negative' : 'neutral';
  if (maxAbsGexInr <= 0) {
    return { sign, widthPct: 0 };
  }
  const widthPct = Math.min(100, Math.round((Math.abs(netGexInr) / maxAbsGexInr) * 100));
  return { sign, widthPct };
}

test('extractTokenFromHash parses single and multi-param hashes', () => {
  assert.equal(extractTokenFromHash('#token=abc123def'), 'abc123def');
  assert.equal(extractTokenFromHash('#token=tok%2Bxyz&tab=gex'), 'tok+xyz');
  assert.equal(extractTokenFromHash('#token='), null);
  assert.equal(extractTokenFromHash('#other=123'), null);
  assert.equal(extractTokenFromHash(''), null);
});

test('formatPaise formats positive, negative, zero, and Indian grouping', () => {
  assert.equal(formatPaise(0), 'Rs 0.00');
  assert.equal(formatPaise(5), 'Rs 0.05');
  assert.equal(formatPaise(849325), 'Rs 8,493.25');
  assert.equal(formatPaise(-12345678), '-Rs 1,23,456.78');
});

test('formatE4 converts fixed-point e4 prices cleanly', () => {
  assert.equal(formatE4(15204500), '1520.45');
  assert.equal(formatE4(-2500500), '-250.05');
  assert.equal(formatE4(0), '0.00');
  assert.equal(formatE4(100), '0.01');
});

test('formatInr formats signed Indian rupee integers', () => {
  assert.equal(formatInr(1000000), 'Rs 10,00,000');
  assert.equal(formatInr(-25000), '-Rs 25,000');
  assert.equal(formatInr(0), 'Rs 0');
});

function computeSparklineSeries(samples) {
  if (samples.length === 0) return null;
  let cumPv = 0;
  let cumQ = 0;
  const ltps = [];
  const vwaps = [];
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
  const toPts = (arr) =>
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

function computeAuditCurves(roundTrips, maxDailyLossPaise) {
  if (roundTrips.length === 0) return null;
  const cap = Math.abs(maxDailyLossPaise);
  const actual = [0];
  const capped = [0];
  let a = 0;
  let c = 0;
  const dayPnl = new Map();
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
  return { actual, capped };
}

test('gexSignAndWidthPct classifies signed dealer GEX bars', () => {
  assert.deepEqual(gexSignAndWidthPct(500, 1000), { sign: 'positive', widthPct: 50 });
  assert.deepEqual(gexSignAndWidthPct(-1000, 1000), { sign: 'negative', widthPct: 100 });
  assert.deepEqual(gexSignAndWidthPct(0, 1000), { sign: 'neutral', widthPct: 0 });
  assert.deepEqual(gexSignAndWidthPct(500, 0), { sign: 'positive', widthPct: 0 });
});

test('computeSparklineSeries calculates running weighted VWAP and SVG polylines', () => {
  assert.equal(computeSparklineSeries([]), null);
  const res = computeSparklineSeries([
    { ts_ns: 1, price: 1000000, qty: 10 },
    { ts_ns: 2, price: 1200000, qty: 30 },
  ]);
  assert.equal(res.latestVwap, 1150000);
  assert.equal(res.minPrice, 1000000);
  assert.equal(res.maxPrice, 1200000);
  assert.ok(res.ltpPts.includes('100.0,'));
  assert.ok(res.vwapPts.includes('100.0,'));
});

test('computeAuditCurves applies dynamic max_daily_loss_paise threshold', () => {
  const rts = [
    { entry_date: '2026-12-25', net_pnl_paise: -150000 },
    { entry_date: '2026-12-25', net_pnl_paise: -200000 },
  ];
  const tight = computeAuditCurves(rts, 100000);
  assert.deepEqual(tight.actual, [0, -150000, -350000]);
  assert.deepEqual(tight.capped, [0, -150000, -150000]);

  const wide = computeAuditCurves(rts, 300000);
  assert.deepEqual(wide.actual, [0, -150000, -350000]);
  assert.deepEqual(wide.capped, [0, -150000, -350000]);
});
