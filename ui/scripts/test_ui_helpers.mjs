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

test('gexSignAndWidthPct classifies signed dealer GEX bars', () => {
  assert.deepEqual(gexSignAndWidthPct(500, 1000), { sign: 'positive', widthPct: 50 });
  assert.deepEqual(gexSignAndWidthPct(-1000, 1000), { sign: 'negative', widthPct: 100 });
  assert.deepEqual(gexSignAndWidthPct(0, 1000), { sign: 'neutral', widthPct: 0 });
  assert.deepEqual(gexSignAndWidthPct(500, 0), { sign: 'positive', widthPct: 0 });
});
