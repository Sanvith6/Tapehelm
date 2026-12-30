// Pure zero-DOM deterministic formatters and chart math shared by React UI and Node.js unit tests.

export function extractTokenFromHash(hash) {
  if (typeof hash !== 'string' || !hash.startsWith('#') || hash.length <= 1) {
    return null;
  }
  try {
    const params = new URLSearchParams(hash.slice(1));
    const tok = params.get('token');
    return tok && tok.length > 0 ? tok : null;
  } catch {
    return null;
  }
}

/**
 * Deterministic Indian numbering system grouper (e.g., 1000000 -> "10,00,000")
 * independent of host OS ICU locale tables.
 */
export function groupIndianInteger(nonNegativeInt) {
  const s = String(Math.trunc(Math.abs(nonNegativeInt)));
  if (s.length <= 3) return s;
  const lastThree = s.slice(-3);
  const rest = s.slice(0, -3);
  const pairs = rest.replace(/\B(?=(\d{2})+(?!\d))/g, ',');
  return `${pairs},${lastThree}`;
}

/** Legacy Rs formatter preserved for backward compatibility. */
export function formatPaise(paise) {
  const neg = paise < 0;
  const abs = Math.round(Math.abs(paise));
  const rupees = Math.floor(abs / 100);
  const rem = abs % 100;
  return `${neg ? '-' : ''}Rs ${groupIndianInteger(rupees)}.${String(rem).padStart(2, '0')}`;
}

/** Institutional ₹ currency formatter from integer paise (e.g. 100000000 -> "₹10,00,000.00"). */
export function formatInrPaise(paise, signed = false) {
  const neg = paise < 0;
  const pos = paise > 0;
  const abs = Math.round(Math.abs(paise));
  const rupees = Math.floor(abs / 100);
  const rem = abs % 100;
  const prefix = neg ? '-' : signed && pos ? '+' : '';
  return `${prefix}₹${groupIndianInteger(rupees)}.${String(rem).padStart(2, '0')}`;
}

/** Legacy Rs integer rupee formatter preserved for backward compatibility. */
export function formatInr(val) {
  const neg = val < 0;
  return `${neg ? '-' : ''}Rs ${groupIndianInteger(Math.round(Math.abs(val)))}`;
}

/** Institutional ₹ integer rupee formatter (e.g. 1250000 -> "₹12,50,000"). */
export function formatInrSymbol(val, signed = false) {
  const neg = val < 0;
  const pos = val > 0;
  const prefix = neg ? '-' : signed && pos ? '+' : '';
  return `${prefix}₹${groupIndianInteger(Math.round(Math.abs(val)))}`;
}

/**
 * Pure BigInt integer-math compact INR formatter for large rupee exposures:
 * - >= 1 Crore (1,00,00,000): "+₹19,315.8 Cr", "-₹5,423.5 Cr"
 * - >= 1 Lakh (1,00,000): "+₹42.5 L"
 * - < 1 Lakh: "+₹85,400"
 */
export function formatCompactInr(rupees, signed = false) {
  let rawInt = 0n;
  if (typeof rupees === 'bigint') {
    rawInt = rupees;
  } else if (typeof rupees === 'string' && /^-?\d+$/.test(rupees.trim())) {
    rawInt = BigInt(rupees.trim());
  } else if (Number.isFinite(rupees)) {
    rawInt = BigInt(Math.trunc(Math.round(rupees)));
  }
  const neg = rawInt < 0n;
  const pos = rawInt > 0n;
  const abs = neg ? -rawInt : rawInt;
  const prefix = neg ? '-' : signed && pos ? '+' : '';

  if (abs >= 10_000_000n) {
    const tenthsCr = (abs * 10n + 5_000_000n) / 10_000_000n;
    const wholeCr = Number(tenthsCr / 10n);
    const decCr = Number(tenthsCr % 10n);
    return `${prefix}₹${groupIndianInteger(wholeCr)}.${decCr} Cr`;
  }
  if (abs >= 100_000n) {
    const tenthsL = (abs * 10n + 50_000n) / 100_000n;
    if (tenthsL >= 1000n) {
      return `${prefix}₹1.0 Cr`;
    }
    const wholeL = Number(tenthsL / 10n);
    const decL = Number(tenthsL % 10n);
    return `${prefix}₹${groupIndianInteger(wholeL)}.${decL} L`;
  }
  return `${prefix}₹${groupIndianInteger(Number(abs))}`;
}

/**
 * Generates a directionally accurate, plain-English dealer gamma regime summary across all 4
 * Spot-vs-Flip regimes from live GEX fields.
 */
export function buildGexRegimeSummary(gex) {
  if (!gex || !Array.isArray(gex.rows) || gex.rows.length === 0) {
    return null;
  }
  const netGex = gex.total_net_gex_inr ?? 0;
  const netCompact = formatCompactInr(netGex, true);
  const spotE4 = typeof gex.spot_price === 'number' ? gex.spot_price : 0;
  const flipE4 =
    typeof gex.gamma_flip_price === 'number' && gex.gamma_flip_price > 0
      ? gex.gamma_flip_price
      : null;
  const putWallE4 =
    Array.isArray(gex.top_put_wall) && typeof gex.top_put_wall[0] === 'number' && gex.top_put_wall[0] > 0
      ? gex.top_put_wall[0]
      : null;
  const callWallE4 =
    Array.isArray(gex.top_call_wall) && typeof gex.top_call_wall[0] === 'number' && gex.top_call_wall[0] > 0
      ? gex.top_call_wall[0]
      : null;
  const putWall = putWallE4 !== null ? formatInrSymbol(Math.round(putWallE4 / 10000)) : null;
  const callWall = callWallE4 !== null ? formatInrSymbol(Math.round(callWallE4 / 10000)) : null;
  const putIsSupport = putWallE4 !== null && (spotE4 <= 0 || putWallE4 <= spotE4);
  const callIsResistance = callWallE4 !== null && (spotE4 <= 0 || callWallE4 >= spotE4);
  const flip = flipE4 !== null ? formatInrSymbol(Math.round(flipE4 / 10000)) : null;

  const formatBounds = (prep) => {
    if (!putWall && !callWall) return '';
    if (putWall && callWall && putIsSupport && callIsResistance) {
      const joiner = prep === 'beyond' ? 'or' : 'and';
      return ` ${prep} ${putWall} Support ${joiner} ${callWall} Resistance`;
    }
    const parts = [];
    if (putWall) {
      parts.push(
        putIsSupport
          ? `${putWall} Support`
          : `${putWall} Overhead Put OI (above Spot)`,
      );
    }
    if (callWall) {
      parts.push(
        callIsResistance
          ? `${callWall} Resistance`
          : `${callWall} Breached Call OI (below Spot)`,
      );
    }
    return parts.length > 0 ? ` (${parts.join(' · ')})` : '';
  };

  // Case 1: Unbounded (single-signed regime, gamma_flip == null)
  if (flipE4 === null || flip === null) {
    if (netGex >= 0) {
      return `Long Gamma (${netCompact}): Single-signed positive dealer gamma — dealers hedge against price swings, favoring range-bound pinning${formatBounds('between')}.`;
    }
    return `Short Gamma (${netCompact}): Single-signed negative dealer gamma — dealers amplify directional swings${formatBounds('across')}.`;
  }

  // Case 2: Net GEX >= 0 and Spot >= Gamma Flip
  if (netGex >= 0 && spotE4 >= flipE4) {
    return `Long Gamma (${netCompact}): Spot is above ${flip} Flip — dealers hedge against moves, favoring range-bound action${formatBounds('between')}. Volatility expands if Spot breaks below ${flip}.`;
  }

  // Case 3: Net GEX >= 0 and Spot < Gamma Flip (Transitional)
  if (netGex >= 0 && spotE4 < flipE4) {
    const supPart = putWall
      ? putIsSupport
        ? ` toward ${putWall} Support`
        : ` (Top Put OI sits overhead at ${putWall} above Spot)`
      : '';
    const resPart = callWall
      ? callIsResistance
        ? ` toward ${callWall} Resistance`
        : ` (Top Call OI sits below Spot at ${callWall})`
      : '';
    return `Transitional Gamma (${netCompact} net, Spot below ${flip} Flip): Expect wider swings below Flip${supPart}; reclaiming above ${flip} enters the stabilizing Long Gamma zone${resPart}.`;
  }

  // Case 4a: Net GEX < 0 and Spot < Gamma Flip
  if (spotE4 < flipE4) {
    return `Short Gamma (${netCompact}): Spot is below ${flip} Flip — dealers amplify directional moves${formatBounds('between')}. Reclaiming above ${flip} stabilizes volatility.`;
  }

  // Case 4b: Net GEX < 0 and Spot >= Gamma Flip
  return `Short Gamma (${netCompact}): Net dealer exposure is short gamma near ${flip} Flip — watch for wider swings${formatBounds('beyond')}.`;
}

/**
 * Pure data builder for the 1200x630 local Proof Card PNG exporter.
 * Supports privacy masking (`maskRupees`) replacing rupee amounts with percentages / `₹•••`.
 */
export function buildProofCardData(audit, brokerLabel = 'ZERODHA CONSOLE', maskRupees = false) {
  if (!audit) return null;
  const feePct = `${(Number(audit.fee_drag_bps ?? 0) / 100).toFixed(1)}% |Gross|`;
  const winPct = `${(Number(audit.win_rate_bps ?? 0) / 100).toFixed(1)}%`;
  const pf = (Number(audit.profit_factor_x100 ?? 0) / 100).toFixed(2);
  const netPaise = Number(audit.net_pnl_paise ?? 0);
  const feesPaise = Number(audit.total_fees_paise ?? 0);
  const topRule = Array.isArray(audit.counterfactuals)
    ? [...audit.counterfactuals].sort((a, b) => Number(b.delta_paise ?? 0) - Number(a.delta_paise ?? 0))[0] ?? null
    : null;

  let topRuleText = 'No rule delta available';
  if (topRule) {
    const delta = Number(topRule.delta_paise ?? 0);
    if (maskRupees) {
      const denom = Math.max(1, Math.abs(netPaise));
      const pct = Math.min(999, Math.round((Math.abs(delta) / denom) * 100));
      topRuleText = `${delta >= 0 ? '+' : '-'}${pct}% drawdown delta via ${topRule.rule}`;
    } else {
      topRuleText = `${formatInrPaise(delta, true)} Saved with ${topRule.rule}`;
    }
  }

  return {
    title: 'TAPEHELM · TRADEBOOK AUTOPSY',
    broker: brokerLabel,
    masked: Boolean(maskRupees),
    netValue: maskRupees ? '₹•••' : formatInrPaise(netPaise, true),
    netPositive: netPaise >= 0,
    feeValue: maskRupees ? feePct : `${formatInrPaise(feesPaise)} (${feePct})`,
    winRateValue: `${winPct} · PF ${pf}`,
    tiltValue: `${Number(audit.revenge_trades ?? 0)} Revenge (${Number(audit.size_up_trades ?? 0)} size-ups)`,
    topRuleText,
    footer: '100% local · Zero cloud upload · github.com/Sanvith6/Tapehelm',
    roundTrips: Number(audit.round_trip_count ?? 0),
    fills: Number(audit.total_fills ?? 0),
  };
}

/**
 * Formats an auto-recap countdown in seconds into a compact pill string (e.g. `14m`, `1h 20m`, `45s`).
 */
export function formatRecapTimer(remainingSecs) {
  if (typeof remainingSecs !== 'number' || !Number.isFinite(remainingSecs) || remainingSecs < 0) {
    return null;
  }
  const secs = Math.floor(remainingSecs);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins > 0 ? `${hrs}h ${remMins}m` : `${hrs}h`;
}

/**
 * Classifies the live NSE regular market session strictly from UTC epoch ms in IST (+05:30).
 * - Mon–Fri 09:00..09:15 IST -> `NSE: Pre-Open`
 * - Mon–Fri 09:15..15:30 IST -> `NSE Feed: Live`
 * - Otherwise (after 15:30 IST, before 09:00 IST, Sat/Sun) -> `NSE: Closed (Last Tick)`
 */
export function getNseMarketSessionLabel(nowUtcMs) {
  const safeMs = typeof nowUtcMs === 'number' && Number.isFinite(nowUtcMs) ? nowUtcMs : Date.now();
  const ist = new Date(safeMs + 330 * 60_000);
  const day = ist.getUTCDay(); // 0 = Sun, 6 = Sat
  if (day === 0 || day === 6) {
    return 'NSE: Closed (Last Tick)';
  }
  const mins = ist.getUTCHours() * 60 + ist.getUTCMinutes();
  if (mins >= 9 * 60 && mins < 9 * 60 + 15) {
    return 'NSE: Pre-Open';
  }
  if (mins >= 9 * 60 + 15 && mins < 15 * 60 + 30) {
    return 'NSE Feed: Live';
  }
  return 'NSE: Closed (Last Tick)';
}

/** Fixed-point e4 price formatter (15204500 -> "1520.45"). */
export function formatE4(raw) {
  const neg = raw < 0;
  const abs = Math.round(Math.abs(raw));
  const whole = Math.floor(abs / 10000);
  const frac = Math.floor((abs % 10000) / 100);
  return `${neg ? '-' : ''}${whole}.${String(frac).padStart(2, '0')}`;
}

/** Fixed-point e4 price formatter with Indian grouping and ₹ prefix. */
export function formatPriceE4Inr(raw, signed = false) {
  const neg = raw < 0;
  const pos = raw > 0;
  const abs = Math.round(Math.abs(raw));
  const whole = Math.floor(abs / 10000);
  const frac = Math.floor((abs % 10000) / 100);
  const prefix = neg ? '-' : signed && pos ? '+' : '';
  return `${prefix}₹${groupIndianInteger(whole)}.${String(frac).padStart(2, '0')}`;
}

/**
 * Formats raw nanosecond latency into clean institutional units:
 * - < 1,000 ns -> "450 ns"
 * - 1,000..999,999 ns -> "18.6 µs"
 * - >= 1,000,000 ns -> "1.25 ms"
 */
export function formatLatencyNs(ns) {
  const safe = Number.isFinite(ns) && ns > 0 ? ns : 0;
  if (safe < 1000) {
    return `${Math.round(safe)} ns`;
  }
  if (safe < 1_000_000) {
    const us = safe / 1000;
    return `${us >= 100 ? us.toFixed(0) : us.toFixed(1)} µs`;
  }
  return `${(safe / 1_000_000).toFixed(2)} ms`;
}

/** Computes exact integer notional in paise from quantity and e4 price (1 INR = 100 paise = 10,000 e4). */
export function estimateNotionalPaise(qty, priceE4) {
  if (!Number.isFinite(qty) || !Number.isFinite(priceE4) || qty <= 0 || priceE4 <= 0) {
    return 0;
  }
  return Math.round((Math.trunc(qty) * Math.trunc(priceE4)) / 100);
}

/**
 * Computes proportional depth bar percentages (0..100), spread (e4 & bps),
 * and bid/ask liquidity imbalance across the 5-level L2 book.
 */
export function computeDepthMetrics(bids = [], asks = []) {
  const validBids = bids.filter((b) => b && b.price > 0 && b.quantity > 0);
  const validAsks = asks.filter((a) => a && a.price > 0 && a.quantity > 0);
  const allQtys = [...validBids.map((b) => b.quantity), ...validAsks.map((a) => a.quantity)];
  const maxQty = allQtys.length > 0 ? Math.max(1, ...allQtys) : 1;

  const totalBidQty = validBids.reduce((acc, b) => acc + b.quantity, 0);
  const totalAskQty = validAsks.reduce((acc, a) => acc + a.quantity, 0);
  const totalDepth = totalBidQty + totalAskQty;
  const bidSharePct = totalDepth > 0 ? Math.round((totalBidQty / totalDepth) * 100) : 50;

  const bestBid = validBids.length > 0 ? validBids[0].price : null;
  const bestAsk = validAsks.length > 0 ? validAsks[0].price : null;
  const spreadE4 = bestBid !== null && bestAsk !== null && bestAsk >= bestBid ? bestAsk - bestBid : null;
  const midE4 = bestBid !== null && bestAsk !== null ? (bestBid + bestAsk) / 2 : null;
  const spreadBps =
    spreadE4 !== null && midE4 !== null && midE4 > 0
      ? Number(((spreadE4 / midE4) * 10000).toFixed(1))
      : null;

  const bidRows = bids.map((b) => ({
    ...b,
    widthPct: b.quantity > 0 ? Math.min(100, Math.max(3, Math.round((b.quantity / maxQty) * 100))) : 0,
  }));
  const askRows = asks.map((a) => ({
    ...a,
    widthPct: a.quantity > 0 ? Math.min(100, Math.max(3, Math.round((a.quantity / maxQty) * 100))) : 0,
  }));

  return {
    maxQty,
    totalBidQty,
    totalAskQty,
    bidSharePct,
    askSharePct: 100 - bidSharePct,
    bestBid,
    bestAsk,
    spreadE4,
    spreadBps,
    bidRows,
    askRows,
  };
}

export function gexSignAndWidthPct(netGexInr, maxAbsGexInr) {
  const sign = netGexInr > 0 ? 'positive' : netGexInr < 0 ? 'negative' : 'neutral';
  if (maxAbsGexInr <= 0) {
    return { sign, widthPct: 0 };
  }
  const widthPct = Math.min(100, Math.round((Math.abs(netGexInr) / maxAbsGexInr) * 100));
  return { sign, widthPct };
}

/** Legacy 100x32 sparkline helper preserved for compatibility. */
export function computeSparklineSeries(samples) {
  if (!Array.isArray(samples) || samples.length === 0) return null;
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

/**
 * High-resolution intraday LTP + running VWAP geometry generator for L2Workspace SVG chart.
 */
export function computeIntradayChart(samples, width = 460, height = 132) {
  if (!Array.isArray(samples) || samples.length === 0) return null;
  const padLeft = 8;
  const padRight = 56;
  const padTop = 10;
  const padBottom = 14;
  const plotW = Math.max(40, width - padLeft - padRight);
  const plotH = Math.max(30, height - padTop - padBottom);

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
  const rawSpan = maxPrice - minPrice;
  const padSpan = rawSpan === 0 ? Math.max(100, Math.round(maxPrice * 0.002)) : Math.round(rawSpan * 0.08);
  const lo = minPrice - padSpan;
  const hi = maxPrice + padSpan;
  const span = Math.max(1, hi - lo);

  const toX = (i) =>
    samples.length === 1 ? padLeft + plotW : padLeft + (i / (samples.length - 1)) * plotW;
  const toY = (val) => padTop + (1 - (val - lo) / span) * plotH;

  const points = samples.map((s, i) => ({
    index: i,
    x: Number(toX(i).toFixed(1)),
    ltpY: Number(toY(ltps[i]).toFixed(1)),
    vwapY: Number(toY(vwaps[i]).toFixed(1)),
    price: ltps[i],
    vwap: vwaps[i],
    qty: s.qty,
    ts_ns: s.ts_ns,
  }));

  const ltpPath =
    points.length === 1
      ? `M ${padLeft} ${points[0].ltpY} L ${points[0].x} ${points[0].ltpY}`
      : points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x} ${p.ltpY}`).join(' ');
  const vwapPath =
    points.length === 1
      ? `M ${padLeft} ${points[0].vwapY} L ${points[0].x} ${points[0].vwapY}`
      : points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x} ${p.vwapY}`).join(' ');

  const bottomY = Number((padTop + plotH).toFixed(1));
  const firstX = points.length === 1 ? padLeft : points[0].x;
  const lastPt = points[points.length - 1];
  const ltpAreaPath = `${ltpPath} L ${lastPt.x} ${bottomY} L ${firstX} ${bottomY} Z`;

  const gridLines = [0, 0.5, 1].map((frac) => {
    const priceE4 = Math.round(hi - frac * span);
    return {
      y: Number((padTop + frac * plotH).toFixed(1)),
      priceE4,
    };
  });

  const firstPrice = ltps[0];
  const latestLtp = ltps[ltps.length - 1];
  const latestVwap = vwaps[vwaps.length - 1];
  const changeE4 = latestLtp - firstPrice;
  const changeBps = firstPrice > 0 ? Number(((changeE4 / firstPrice) * 10000).toFixed(1)) : 0;
  const vwapDeltaBps =
    latestVwap > 0 ? Number((((latestLtp - latestVwap) / latestVwap) * 10000).toFixed(1)) : 0;

  return {
    width,
    height,
    padLeft,
    plotRight: padLeft + plotW,
    bottomY,
    minPrice,
    maxPrice,
    latestLtp,
    latestVwap,
    changeE4,
    changeBps,
    vwapDeltaBps,
    ltpPath,
    ltpAreaPath,
    vwapPath,
    gridLines,
    points,
    lastPt,
  };
}

/** Legacy audit curves helper preserved for compatibility. */
export function computeAuditCurves(roundTrips, maxDailyLossPaise) {
  if (!Array.isArray(roundTrips) || roundTrips.length === 0) return null;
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
  const all = [...actual, ...capped];
  const minV = Math.min(...all);
  const maxV = Math.max(...all);
  const span = Math.max(1, maxV - minV);
  const toPts = (arr) =>
    arr
      .map((v, i) => {
        const x = (i / Math.max(1, arr.length - 1)) * 100;
        const y = 38 - ((v - minV) / span) * 34;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(' ');
  return {
    actual,
    capped,
    actualPts: toPts(actual),
    cappedPts: toPts(capped),
  };
}

/**
 * Appends a live tick sample to the symbol's intraday sparkline series.
 * Resets cleanly to `[incoming]` when `incoming.ts_ns < last.ts_ns` (demo-replay loop wrap)
 * so Range, VWAP, and VWAP bps never freeze on stale timestamps or draw sawtooth cliffs.
 */
export function appendSparkSample(samples, incoming, maxSamples = 120) {
  if (!incoming || !Number.isFinite(incoming.price) || incoming.price <= 0) {
    return Array.isArray(samples) ? samples : [];
  }
  const normalized = {
    ts_ns: Number(incoming.ts_ns) || 0,
    price: incoming.price,
    qty: Math.max(1, incoming.qty || 1),
  };
  if (!Array.isArray(samples) || samples.length === 0) {
    return [normalized];
  }
  const last = samples[samples.length - 1];
  if (normalized.ts_ns < last.ts_ns) {
    return [normalized];
  }
  if (normalized.ts_ns === last.ts_ns && normalized.price === last.price) {
    return samples;
  }
  const next = [...samples, normalized];
  if (next.length > maxSamples) {
    return next.slice(next.length - maxSamples);
  }
  return next;
}

/**
 * Resolves the active L2 chart legend readout:
 * - When `hoverIdx` is null or out of range, ALWAYS returns the latest sample
 *   so the top-left legend matches live LTP and VWAP bps with zero stale desync.
 * - When hovering a valid sample index, returns that hovered sample.
 */
export function resolveChartReadout(chart, hoverIdx) {
  if (!chart || !Array.isArray(chart.points) || chart.points.length === 0) {
    return null;
  }
  if (
    typeof hoverIdx === 'number' &&
    Number.isInteger(hoverIdx) &&
    hoverIdx >= 0 &&
    hoverIdx < chart.points.length
  ) {
    return { point: chart.points[hoverIdx], isHovering: true };
  }
  return { point: chart.points[chart.points.length - 1], isHovering: false };
}

/**
 * Guarantees the chart series ends at the current live `activeTick`, resetting on wrap so
 * Range, VWAP, and VWAP bps always derive from the exact synchronized series ending at LTP.
 */
export function syncSamplesWithTick(samples, activeTick, maxSamples = 120) {
  if (!activeTick || !Number.isFinite(activeTick.last_price) || activeTick.last_price <= 0) {
    return Array.isArray(samples) ? samples : [];
  }
  return appendSparkSample(
    samples,
    {
      ts_ns: activeTick.ts_ns,
      price: activeTick.last_price,
      qty: Math.max(1, activeTick.last_qty || 1),
    },
    maxSamples,
  );
}

/**
 * High-resolution dual-curve counterfactual equity geometry for AuditWorkspace.
 */
export function computeAuditChart(roundTrips, maxDailyLossPaise, width = 1200, height = 168) {
  if (!Array.isArray(roundTrips) || roundTrips.length === 0) return null;
  const padLeft = 72;
  const padRight = 16;
  const padTop = 12;
  const padBottom = 20;
  const plotW = Math.max(80, width - padLeft - padRight);
  const plotH = Math.max(50, height - padTop - padBottom);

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

  const all = [...actual, ...capped, 0];
  const minV = Math.min(...all);
  const maxV = Math.max(...all);
  const rawSpan = maxV - minV;
  const pad = rawSpan === 0 ? 10000 : Math.round(rawSpan * 0.08);
  const lo = minV - pad;
  const hi = maxV + pad;
  const span = Math.max(1, hi - lo);

  const toX = (i) => padLeft + (i / Math.max(1, actual.length - 1)) * plotW;
  const toY = (v) => padTop + (1 - (v - lo) / span) * plotH;

  const points = actual.map((actVal, i) => {
    const rt = i > 0 ? roundTrips[i - 1] : null;
    return {
      index: i,
      x: Number(toX(i).toFixed(1)),
      actualY: Number(toY(actVal).toFixed(1)),
      cappedY: Number(toY(capped[i]).toFixed(1)),
      actualPaise: actVal,
      cappedPaise: capped[i],
      symbol: rt ? rt.symbol : 'START',
      entryDate: rt ? rt.entry_date : '',
      tradePnlPaise: rt ? rt.net_pnl_paise : 0,
      isRevenge: Boolean(rt && rt.is_revenge),
      isSizeUp: Boolean(rt && rt.is_size_up),
    };
  });

  const actualPath = points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x} ${p.actualY}`).join(' ');
  const cappedPath = points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x} ${p.cappedY}`).join(' ');
  const areaBetweenPath = [
    ...points.map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x} ${p.cappedY}`),
    ...[...points].reverse().map((p) => `L ${p.x} ${p.actualY}`),
    'Z',
  ].join(' ');

  const gridLines = [0, 0.33, 0.66, 1].map((frac) => ({
    y: Number((padTop + frac * plotH).toFixed(1)),
    paise: Math.round(hi - frac * span),
  }));

  return {
    width,
    height,
    padLeft,
    plotRight: padLeft + plotW,
    padTop,
    bottomY: padTop + plotH,
    zeroY: Number(toY(0).toFixed(1)),
    actualPath,
    cappedPath,
    areaBetweenPath,
    savedDeltaPaise: capped[capped.length - 1] - actual[actual.length - 1],
    gridLines,
    points,
  };
}

const IST_MONTH_NAMES = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/**
 * Pure integer UTC epoch-milliseconds -> IST display formatter (e.g., "27 Dec 14:20 IST").
 * Uses Howard Hinnant's exact Gregorian calendar algorithm so output never varies by host locale.
 */
export function formatIstTimestamp(utcMs) {
  if (typeof utcMs !== 'number' || !Number.isFinite(utcMs) || utcMs <= 0) {
    return null;
  }
  const totalSecs = Math.floor(utcMs / 1000) + 19_800; // UTC+05:30
  const days = Math.floor(totalSecs / 86_400);
  const secsOfDay = ((totalSecs % 86_400) + 86_400) % 86_400;

  // Exact civil_from_days (integer arithmetic only)
  const z = days + 719_468;
  const era = Math.floor(z / 146_097);
  const doe = z - era * 146_097;
  const yoe = Math.floor(
    (doe - Math.floor(doe / 1_460) + Math.floor(doe / 36_524) - Math.floor(doe / 146_096)) / 365,
  );
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const day = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const month = mp < 10 ? mp + 3 : mp - 9;

  const hh = String(Math.floor(secsOfDay / 3_600)).padStart(2, '0');
  const mm = String(Math.floor((secsOfDay % 3_600) / 60)).padStart(2, '0');
  const monLabel = IST_MONTH_NAMES[month - 1] ?? 'Jan';
  return `${day} ${monLabel} ${hh}:${mm} IST`;
}

/**
 * Formats a compact kill-switch latch description combining IST time and WAL-persisted cause.
 */
export function formatKillSwitchBanner(reason, latchedAtMs, suffix) {
  const ist = formatIstTimestamp(latchedAtMs);
  const cleanReason =
    typeof reason === 'string' && reason.trim().length > 0 ? reason.trim() : 'Persisted WAL latch';
  if (!ist && cleanReason === 'Persisted WAL latch') {
    if (!suffix || /risk-increasing orders are blocked|persisted/i.test(suffix)) {
      return 'Persisted WAL latch — Risk-increasing orders are blocked across restarts.';
    }
    return `Latched · ${cleanReason} — ${suffix}`;
  }
  const head = ist ? `Latched ${ist} · ${cleanReason}` : `Latched · ${cleanReason}`;
  return suffix ? `${head} — ${suffix}` : head;
}

/**
 * Auto-detects Indian broker CSV source label from backend enum or CSV header text.
 */
export function detectBrokerCsvLabel(brokerFormat, csvHeaderText) {
  if (typeof brokerFormat === 'string' && brokerFormat.length > 0) {
    const norm = brokerFormat.toLowerCase();
    if (norm.includes('dhan')) return 'DHAN HQ';
    if (norm.includes('fyers')) return 'FYERS';
    if (norm.includes('upstox')) return 'UPSTOX';
    if (norm.includes('zerodha')) return 'ZERODHA CONSOLE';
  }
  if (typeof csvHeaderText === 'string' && csvHeaderText.trim().length > 0) {
    const firstLine = csvHeaderText.replace(/^\uFEFF/, '').split(/\r?\n/)[0].toLowerCase();
    if (firstLine.includes('fyers') || firstLine.includes('fytoken') || firstLine.includes('traded qty')) {
      return 'FYERS';
    }
    if (
      firstLine.includes('scrip code') ||
      firstLine.includes('scrip_code') ||
      firstLine.includes('company name') ||
      firstLine.includes('upstox') ||
      firstLine.includes('trade_num')
    ) {
      return 'UPSTOX';
    }
    if (
      firstLine.includes('buy/sell') ||
      firstLine.includes('quantity/lot') ||
      firstLine.includes('traded_price') ||
      firstLine.includes('dhan') ||
      firstLine.includes('custom_symbol')
    ) {
      return 'DHAN HQ';
    }
    if (firstLine.includes('order_execution_time') || firstLine.includes('trade_type') || firstLine.includes('trade_id')) {
      return 'ZERODHA CONSOLE';
    }
  }
  return 'ZERODHA CONSOLE';
}
