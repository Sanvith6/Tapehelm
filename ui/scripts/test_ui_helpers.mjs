// Zero-dependency Node.js unit tests for Tapehelm UI formatting & chart geometry core.
// Imports the exact shared `src/utils/formatCore.js` module used by the React terminal.
// Run with: node --test scripts/test_ui_helpers.mjs

import assert from 'node:assert/strict';
import test from 'node:test';
import {
  appendSparkSample,
  buildGexRegimeSummary,
  buildProofCardData,
  computeAuditChart,
  computeAuditCurves,
  computeDepthMetrics,
  computeIntradayChart,
  computeSparklineSeries,
  detectBrokerCsvLabel,
  estimateNotionalPaise,
  extractTokenFromHash,
  formatCompactInr,
  formatE4,
  formatInr,
  formatInrPaise,
  formatInrSymbol,
  formatIstTimestamp,
  formatKillSwitchBanner,
  formatLatencyNs,
  formatPaise,
  formatPriceE4Inr,
  formatRecapTimer,
  gexSignAndWidthPct,
  getNseMarketSessionLabel,
  groupIndianInteger,
  resolveChartReadout,
  syncSamplesWithTick,
} from '../src/utils/formatCore.js';

test('extractTokenFromHash parses single, multi-param, and malformed hashes safely', () => {
  assert.equal(extractTokenFromHash('#token=abc123def'), 'abc123def');
  assert.equal(extractTokenFromHash('#token=tok%2Bxyz&tab=gex'), 'tok+xyz');
  assert.equal(extractTokenFromHash('#tab=risk&token=deadbeef'), 'deadbeef');
  assert.equal(extractTokenFromHash('#token=%ZZ'), '%ZZ');
  assert.equal(extractTokenFromHash('#token='), null);
  assert.equal(extractTokenFromHash('#other=123'), null);
  assert.equal(extractTokenFromHash(''), null);
});

test('groupIndianInteger & formatInrPaise format Indian lakhs/crores deterministically', () => {
  assert.equal(groupIndianInteger(0), '0');
  assert.equal(groupIndianInteger(999), '999');
  assert.equal(groupIndianInteger(12345), '12,345');
  assert.equal(groupIndianInteger(1000000), '10,00,000');
  assert.equal(groupIndianInteger(123456789), '12,34,56,789');

  assert.equal(formatInrPaise(100_000_000), '₹10,00,000.00');
  assert.equal(formatInrPaise(849325, true), '+₹8,493.25');
  assert.equal(formatInrPaise(-12345678, true), '-₹1,23,456.78');
  assert.equal(formatInrPaise(0, true), '₹0.00');
  assert.equal(formatInrSymbol(250000, true), '+₹2,50,000');
  assert.equal(formatInrSymbol(-75000, true), '-₹75,000');
});

test('legacy formatPaise, formatE4, formatPriceE4Inr, and formatInr remain exact', () => {
  assert.equal(formatPaise(0), 'Rs 0.00');
  assert.equal(formatPaise(5), 'Rs 0.05');
  assert.equal(formatPaise(849325), 'Rs 8,493.25');
  assert.equal(formatPaise(-12345678), '-Rs 1,23,456.78');

  assert.equal(formatE4(15204500), '1520.45');
  assert.equal(formatE4(-2500500), '-250.05');
  assert.equal(formatE4(0), '0.00');
  assert.equal(formatE4(100), '0.01');
  assert.equal(formatPriceE4Inr(241507500), '₹24,150.75');

  assert.equal(formatInr(1000000), 'Rs 10,00,000');
  assert.equal(formatInr(-25000), '-Rs 25,000');
  assert.equal(formatInr(0), 'Rs 0');
});

test('formatLatencyNs scales ns, microseconds, and milliseconds cleanly', () => {
  assert.equal(formatLatencyNs(0), '0 ns');
  assert.equal(formatLatencyNs(420), '420 ns');
  assert.equal(formatLatencyNs(2900), '2.9 µs');
  assert.equal(formatLatencyNs(18600), '18.6 µs');
  assert.equal(formatLatencyNs(245000), '245 µs');
  assert.equal(formatLatencyNs(1_250_000), '1.25 ms');
});

test('computeDepthMetrics scales proportional L2 bars, spread bps, and liquidity imbalance', () => {
  const bids = [
    { price: 2128200, quantity: 150, orders: 5 },
    { price: 2123200, quantity: 50, orders: 2 },
  ];
  const asks = [
    { price: 2133200, quantity: 200, orders: 4 },
    { price: 2138200, quantity: 0, orders: 0 },
  ];
  const m = computeDepthMetrics(bids, asks);
  assert.equal(m.maxQty, 200);
  assert.equal(m.totalBidQty, 200);
  assert.equal(m.totalAskQty, 200);
  assert.equal(m.bidSharePct, 50);
  assert.equal(m.askSharePct, 50);
  assert.equal(m.spreadE4, 5000); // ₹0.50
  assert.equal(m.spreadBps, 23.5);
  assert.equal(m.bidRows[0].widthPct, 75);
  assert.equal(m.askRows[0].widthPct, 100);
  assert.equal(m.askRows[1].widthPct, 0);
});

test('estimateNotionalPaise computes exact integer order notional', () => {
  assert.equal(estimateNotionalPaise(10, 2133200), 213320); // 10 * ₹213.32 = ₹2,133.20
  assert.equal(estimateNotionalPaise(0, 2133200), 0);
});

test('gexSignAndWidthPct classifies signed dealer GEX bars', () => {
  assert.deepEqual(gexSignAndWidthPct(500, 1000), { sign: 'positive', widthPct: 50 });
  assert.deepEqual(gexSignAndWidthPct(-1000, 1000), { sign: 'negative', widthPct: 100 });
  assert.deepEqual(gexSignAndWidthPct(0, 1000), { sign: 'neutral', widthPct: 0 });
  assert.deepEqual(gexSignAndWidthPct(500, 0), { sign: 'positive', widthPct: 0 });
});

test('computeSparklineSeries & computeIntradayChart calculate weighted VWAP and geometry', () => {
  assert.equal(computeSparklineSeries([]), null);
  assert.equal(computeIntradayChart([]), null);
  const samples = [
    { ts_ns: 1, price: 1000000, qty: 10 },
    { ts_ns: 2, price: 1200000, qty: 30 },
  ];
  const res = computeSparklineSeries(samples);
  assert.equal(res.latestVwap, 1150000);
  assert.equal(res.minPrice, 1000000);
  assert.equal(res.maxPrice, 1200000);

  const chart = computeIntradayChart(samples, 460, 134);
  assert.equal(chart.latestLtp, 1200000);
  assert.equal(chart.latestVwap, 1150000);
  assert.equal(chart.points.length, 2);
  assert.equal(chart.gridLines.length, 3);
  assert.ok(chart.ltpPath.startsWith('M '));
  assert.ok(chart.ltpAreaPath.endsWith(' Z'));
});

test('computeAuditCurves & computeAuditChart apply dynamic max_daily_loss_paise threshold', () => {
  const rts = [
    { symbol: 'NIFTY', entry_date: '2026-12-25', net_pnl_paise: -150000, is_revenge: false },
    { symbol: 'NIFTY', entry_date: '2026-12-25', net_pnl_paise: -200000, is_revenge: true },
  ];
  const tight = computeAuditCurves(rts, 100000);
  assert.deepEqual(tight.actual, [0, -150000, -350000]);
  assert.deepEqual(tight.capped, [0, -150000, -150000]);

  const fullChart = computeAuditChart(rts, 100000);
  assert.equal(fullChart.savedDeltaPaise, 200000);
  assert.equal(fullChart.points.length, 3);
  assert.equal(fullChart.points[2].isRevenge, true);
});

test('appendSparkSample & syncSamplesWithTick handle wrap-around resets without stale VWAP', () => {
  const s1 = appendSparkSample([], { ts_ns: 100, price: 2100000, qty: 10 });
  const s2 = appendSparkSample(s1, { ts_ns: 100, price: 2100000, qty: 10 });
  assert.equal(s2, s1, 'exact duplicate tick should preserve array reference');

  const s3 = appendSparkSample(s2, { ts_ns: 200, price: 2120000, qty: 10 });
  assert.equal(s3.length, 2);

  // Demo-replay loop wrap: timestamp drops below last.ts_ns -> series resets cleanly.
  const wrapped = appendSparkSample(s3, { ts_ns: 50, price: 1177700, qty: 10 });
  assert.equal(wrapped.length, 1);
  assert.equal(wrapped[0].price, 1177700);

  // syncSamplesWithTick ensures chart Range/VWAP/latestLtp match live tick even after wrap.
  const synced = syncSamplesWithTick(s3, { ts_ns: 50, last_price: 1177700, last_qty: 10 });
  const chart = computeIntradayChart(synced, 460, 134);
  assert.equal(chart.latestLtp, 1177700);
  assert.equal(chart.latestVwap, 1177700);
  assert.equal(chart.minPrice, 1177700);
  assert.equal(chart.maxPrice, 1177700);
  assert.equal(chart.vwapDeltaBps, 0);

  // Max sample capping keeps bounded window.
  let capped = [];
  for (let i = 1; i <= 150; i += 1) {
    capped = appendSparkSample(capped, { ts_ns: i, price: 1000000 + i * 100, qty: 5 }, 120);
  }
  assert.equal(capped.length, 120);
  assert.equal(capped[0].ts_ns, 31);
  assert.equal(capped[119].ts_ns, 150);
});

test('resolveChartReadout always falls back to latest sample when not hovering or out-of-range', () => {
  const chart = computeIntradayChart([
    { ts_ns: 1, price: 1197100, qty: 10 },
    { ts_ns: 2, price: 1500000, qty: 10 },
    { ts_ns: 3, price: 1950800, qty: 10 },
  ]);
  const idle = resolveChartReadout(chart, null);
  assert.equal(idle.isHovering, false);
  assert.equal(idle.point.price, 1950800);
  assert.equal(idle.point.vwap, chart.latestVwap);

  // Stale out-of-range hover index after wrap/reset safely snaps back to latest sample.
  const stale = resolveChartReadout(chart, 99);
  assert.equal(stale.isHovering, false);
  assert.equal(stale.point.price, 1950800);

  // Valid hover index returns that exact hovered point.
  const hovered = resolveChartReadout(chart, 0);
  assert.equal(hovered.isHovering, true);
  assert.equal(hovered.point.price, 1197100);
});

test('detectBrokerCsvLabel identifies Zerodha, Dhan, Fyers, and Upstox formats', () => {
  assert.equal(detectBrokerCsvLabel('dhan', null), 'DHAN HQ');
  assert.equal(detectBrokerCsvLabel('fyers', null), 'FYERS');
  assert.equal(detectBrokerCsvLabel('upstox', null), 'UPSTOX');
  assert.equal(
    detectBrokerCsvLabel(null, 'symbol,trade_date,exchange,trade_type,quantity,price,order_execution_time'),
    'ZERODHA CONSOLE',
  );
  assert.equal(detectBrokerCsvLabel(null, 'scrip_code,trade_num,side,qty,price'), 'UPSTOX');
});

test('formatCompactInr and buildGexRegimeSummary cover all 4 Spot-vs-Flip regimes accurately', () => {
  assert.equal(formatCompactInr(193_157_924_900, true), '+₹19,315.8 Cr');
  assert.equal(formatCompactInr(-54_235_076_048, true), '-₹5,423.5 Cr');
  assert.equal(formatCompactInr(4_250_000, true), '+₹42.5 L');
  assert.equal(formatCompactInr(85_400, true), '+₹85,400');
  assert.equal(formatCompactInr(0, true), '₹0');

  // Case 1: gamma_flip == null (unbounded single-signed Long & Short Gamma)
  const unboundedLong = buildGexRegimeSummary({
    spot_price: 252_804_000,
    total_net_gex_inr: 120_000_000_000,
    gamma_flip_price: null,
    top_put_wall: [250_000_000, 5_000_000],
    top_call_wall: [255_000_000, 8_000_000],
    rows: [{}],
  });
  assert.match(unboundedLong, /^Long Gamma \(\+₹12,000\.0 Cr\): Single-signed positive/);
  assert.doesNotMatch(unboundedLong, /Flip/);

  const unboundedShort = buildGexRegimeSummary({
    spot_price: 252_804_000,
    total_net_gex_inr: -45_000_000_000,
    gamma_flip_price: null,
    top_put_wall: [250_000_000, 5_000_000],
    top_call_wall: [255_000_000, 8_000_000],
    rows: [{}],
  });
  assert.match(unboundedShort, /^Short Gamma \(-₹4,500\.0 Cr\): Single-signed negative/);
  assert.doesNotMatch(unboundedShort, /Flip/);

  // Case 2: net_gex >= 0 AND spot >= gamma_flip
  const longAboveFlip = buildGexRegimeSummary({
    spot_price: 254_500_000,
    total_net_gex_inr: 193_157_924_900,
    gamma_flip_price: 253_864_200,
    top_put_wall: [250_000_000, 5_000_000],
    top_call_wall: [255_000_000, 8_000_000],
    rows: [{}],
  });
  assert.match(longAboveFlip, /^Long Gamma \(\+₹19,315\.8 Cr\): Spot is above ₹25,386 Flip/);
  assert.match(longAboveFlip, /breaks below ₹25,386/);

  // Case 3: Exact live NIFTY case — net_gex > 0 AND spot (25,280.40) < flip (25,386.42)
  const transitional = buildGexRegimeSummary({
    spot_price: 252_804_000,
    total_net_gex_inr: 193_157_924_900,
    gamma_flip_price: 253_864_200,
    top_put_wall: [250_000_000, 5_000_000],
    top_call_wall: [255_000_000, 8_000_000],
    rows: [{}],
  });
  assert.match(
    transitional,
    /^Transitional Gamma \(\+₹19,315\.8 Cr net, Spot below ₹25,386 Flip\):/,
  );
  assert.match(transitional, /reclaiming above ₹25,386 enters the stabilizing Long Gamma zone/);

  // Case 4a & 4b: net_gex < 0 (spot < flip and spot >= flip)
  const shortBelowFlip = buildGexRegimeSummary({
    spot_price: 249_500_000,
    total_net_gex_inr: -54_235_076_048,
    gamma_flip_price: 251_000_000,
    top_put_wall: [248_000_000, 4_000_000],
    top_call_wall: [252_000_000, 6_000_000],
    rows: [{}],
  });
  assert.match(shortBelowFlip, /^Short Gamma \(-₹5,423\.5 Cr\): Spot is below ₹25,100 Flip/);
  assert.match(shortBelowFlip, /Reclaiming above ₹25,100 stabilizes volatility/);

  const shortAboveFlip = buildGexRegimeSummary({
    spot_price: 251_500_000,
    total_net_gex_inr: -54_235_076_048,
    gamma_flip_price: 251_000_000,
    top_put_wall: [248_000_000, 4_000_000],
    top_call_wall: [252_000_000, 6_000_000],
    rows: [{}],
  });
  assert.match(
    shortAboveFlip,
    /^Short Gamma \(-₹5,423\.5 Cr\): Net dealer exposure is short gamma near ₹25,100 Flip/,
  );
});

test('buildProofCardData formats metrics and masks rupee amounts cleanly', () => {
  const sampleAudit = {
    net_pnl_paise: -1_019_122,
    total_fees_paise: 48_122,
    fee_drag_bps: 495,
    win_rate_bps: 4444,
    profit_factor_x100: 15,
    revenge_trades: 2,
    size_up_trades: 2,
    round_trip_count: 9,
    total_fills: 18,
    counterfactuals: [
      { rule: 'DailyLossCap', delta_paise: 849_325 },
      { rule: 'NoLateEntries', delta_paise: 186_441 },
    ],
  };

  const unmasked = buildProofCardData(sampleAudit, 'ZERODHA CONSOLE', false);
  assert.equal(unmasked.netValue, '-₹10,191.22');
  assert.match(unmasked.feeValue, /₹481\.22/);
  assert.match(unmasked.topRuleText, /\+₹8,493\.25 Saved with DailyLossCap/);
  assert.equal(unmasked.footer, '100% local · Zero cloud upload · github.com/Sanvith6/Tapehelm');

  const masked = buildProofCardData(sampleAudit, 'ZERODHA CONSOLE', true);
  assert.equal(masked.netValue, '₹•••');
  assert.equal(masked.feeValue, '5.0% |Gross|');
  assert.doesNotMatch(masked.topRuleText, /8,493/);
  assert.match(masked.topRuleText, /DailyLossCap/);
});

test('formatIstTimestamp and formatKillSwitchBanner convert UTC ms to IST deterministically', () => {
  // 2026-12-27T08:50:00Z == 27 Dec 14:20 IST
  const utcMs1 = Date.UTC(2026, 11, 27, 8, 50, 0);
  assert.equal(formatIstTimestamp(utcMs1), '27 Dec 14:20 IST');

  // Midnight rollover: 2026-12-26T20:15:00Z == 27 Dec 01:45 IST
  const utcMs2 = Date.UTC(2026, 11, 26, 20, 15, 0);
  assert.equal(formatIstTimestamp(utcMs2), '27 Dec 01:45 IST');

  assert.equal(formatIstTimestamp(null), null);
  assert.equal(formatIstTimestamp(0), null);
  assert.equal(formatIstTimestamp(Number.NaN), null);

  assert.equal(
    formatKillSwitchBanner('Manual panic button', utcMs1, 'Risk-increasing orders are blocked.'),
    'Latched 27 Dec 14:20 IST · Manual panic button — Risk-increasing orders are blocked.',
  );
  assert.equal(
    formatKillSwitchBanner('Persisted WAL latch', null, 'Risk-increasing orders are blocked.'),
    'Persisted WAL latch — Risk-increasing orders are blocked across restarts.',
  );
  assert.equal(
    formatKillSwitchBanner(null, null, 'Persisted to WAL across restarts.'),
    'Persisted WAL latch — Risk-increasing orders are blocked across restarts.',
  );
  assert.equal(
    formatKillSwitchBanner(null, null, 'only position-reducing orders allowed'),
    'Latched · Persisted WAL latch — only position-reducing orders allowed',
  );
});

test('buildGexRegimeSummary handles inverted overhead Put OI wall above Spot and Flip honestly', () => {
  // Exact 30 Dec 2026 14:53 IST NIFTY state:
  // Spot = 25090.00, Flip = 25129.79, Top Put OI Wall = 25200.00 (above Spot & Flip), Top Call OI Wall = 25300.00
  const transitional = buildGexRegimeSummary({
    spot_price: 250_900_000,
    gamma_flip_price: 251_297_900,
    total_net_gex_inr: 120_000_000,
    top_put_wall: [252_000_000, 5_000_000],
    top_call_wall: [253_000_000, 8_000_000],
    rows: [{ strike: 252_000_000 }],
  });
  assert.ok(transitional);
  assert.doesNotMatch(transitional, /below Flip toward/);
  assert.doesNotMatch(transitional, /25,200 Support/);
  assert.match(transitional, /Top Put OI sits overhead at ₹25,200 above Spot/);
  assert.match(transitional, /toward ₹25,300 Resistance/);

  const shortGammaInverted = buildGexRegimeSummary({
    spot_price: 250_900_000,
    gamma_flip_price: 251_297_900,
    total_net_gex_inr: -120_000_000,
    top_put_wall: [252_000_000, 5_000_000],
    top_call_wall: [253_000_000, 8_000_000],
    rows: [{ strike: 252_000_000 }],
  });
  assert.ok(shortGammaInverted);
  assert.doesNotMatch(shortGammaInverted, /25,200 Support/);
  assert.match(shortGammaInverted, /₹25,200 Overhead Put OI \(above Spot\)/);
});

test('formatRecapTimer and getNseMarketSessionLabel format timers and IST market hours accurately', () => {
  assert.equal(formatRecapTimer(45), '45s');
  assert.equal(formatRecapTimer(840), '14m');
  assert.equal(formatRecapTimer(5400), '1h 30m');
  assert.equal(formatRecapTimer(3600), '1h');
  assert.equal(formatRecapTimer(null), null);

  // Wednesday 2026-12-30:
  // 09:05 IST == 03:35 UTC -> Pre-Open
  assert.equal(getNseMarketSessionLabel(Date.UTC(2026, 11, 30, 3, 35, 0)), 'NSE: Pre-Open');
  // 11:00 IST == 05:30 UTC -> Live
  assert.equal(getNseMarketSessionLabel(Date.UTC(2026, 11, 30, 5, 30, 0)), 'NSE Feed: Live');
  // 16:00 IST == 10:30 UTC -> Closed
  assert.equal(getNseMarketSessionLabel(Date.UTC(2026, 11, 30, 10, 30, 0)), 'NSE: Closed (Last Tick)');
  // Sunday 2026-12-27 11:00 IST -> Closed
  assert.equal(getNseMarketSessionLabel(Date.UTC(2026, 11, 27, 5, 30, 0)), 'NSE: Closed (Last Tick)');
});
