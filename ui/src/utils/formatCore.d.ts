export interface SparkSample {
  ts_ns: number;
  price: number;
  qty: number;
}

export interface DepthInputLevel {
  price: number;
  quantity: number;
  orders: number;
}

export interface DepthScaledLevel extends DepthInputLevel {
  widthPct: number;
}

export interface DepthMetrics {
  maxQty: number;
  totalBidQty: number;
  totalAskQty: number;
  bidSharePct: number;
  askSharePct: number;
  bestBid: number | null;
  bestAsk: number | null;
  spreadE4: number | null;
  spreadBps: number | null;
  bidRows: DepthScaledLevel[];
  askRows: DepthScaledLevel[];
}

export interface IntradayPoint {
  index: number;
  x: number;
  ltpY: number;
  vwapY: number;
  price: number;
  vwap: number;
  qty: number;
  ts_ns: number;
}

export interface IntradayChartGeometry {
  width: number;
  height: number;
  padLeft: number;
  plotRight: number;
  bottomY: number;
  minPrice: number;
  maxPrice: number;
  latestLtp: number;
  latestVwap: number;
  changeE4: number;
  changeBps: number;
  vwapDeltaBps: number;
  ltpPath: string;
  ltpAreaPath: string;
  vwapPath: string;
  gridLines: { y: number; priceE4: number }[];
  points: IntradayPoint[];
  lastPt: IntradayPoint;
}

export interface AuditRoundTripInput {
  symbol: string;
  entry_date: string;
  net_pnl_paise: number;
  is_revenge?: boolean;
  is_size_up?: boolean;
}

export interface AuditChartPoint {
  index: number;
  x: number;
  actualY: number;
  cappedY: number;
  actualPaise: number;
  cappedPaise: number;
  symbol: string;
  entryDate: string;
  tradePnlPaise: number;
  isRevenge: boolean;
  isSizeUp: boolean;
}

export interface AuditChartGeometry {
  width: number;
  height: number;
  padLeft: number;
  plotRight: number;
  padTop: number;
  bottomY: number;
  zeroY: number;
  actualPath: string;
  cappedPath: string;
  areaBetweenPath: string;
  savedDeltaPaise: number;
  gridLines: { y: number; paise: number }[];
  points: AuditChartPoint[];
}

export function extractTokenFromHash(hash: string): string | null;
export function groupIndianInteger(nonNegativeInt: number): string;
export function formatPaise(paise: number): string;
export function formatInrPaise(paise: number, signed?: boolean): string;
export function formatInr(val: number): string;
export function formatInrSymbol(val: number, signed?: boolean): string;
export function formatCompactInr(rupees: number | bigint | string, signed?: boolean): string;
export function buildGexRegimeSummary(gex: {
  spot_price?: number;
  total_net_gex_inr?: number;
  gamma_flip_price?: number | null;
  top_call_wall?: [number, number] | null;
  top_put_wall?: [number, number] | null;
  rows?: unknown[];
} | null): string | null;

export interface ProofCardData {
  title: string;
  broker: string;
  masked: boolean;
  netValue: string;
  netPositive: boolean;
  feeValue: string;
  winRateValue: string;
  tiltValue: string;
  topRuleText: string;
  footer: string;
  roundTrips: number;
  fills: number;
}

export function buildProofCardData(
  audit: {
    net_pnl_paise?: number;
    total_fees_paise?: number;
    fee_drag_bps?: number;
    win_rate_bps?: number;
    profit_factor_x100?: number;
    revenge_trades?: number;
    size_up_trades?: number;
    round_trip_count?: number;
    total_fills?: number;
    counterfactuals?: { rule: string; delta_paise: number }[];
  } | null,
  brokerLabel?: string,
  maskRupees?: boolean,
): ProofCardData | null;
export function formatE4(raw: number): string;
export function formatPriceE4Inr(raw: number, signed?: boolean): string;
export function formatLatencyNs(ns: number): string;
export function estimateNotionalPaise(qty: number, priceE4: number): number;
export function computeDepthMetrics(
  bids?: DepthInputLevel[],
  asks?: DepthInputLevel[],
): DepthMetrics;
export function gexSignAndWidthPct(
  netGexInr: number,
  maxAbsGexInr: number,
): { sign: 'positive' | 'negative' | 'neutral'; widthPct: number };
export function computeSparklineSeries(samples: SparkSample[]): {
  ltpPts: string;
  vwapPts: string;
  minPrice: number;
  maxPrice: number;
  latestVwap: number;
} | null;
export function computeIntradayChart(
  samples: SparkSample[],
  width?: number,
  height?: number,
): IntradayChartGeometry | null;
export function appendSparkSample(
  samples: SparkSample[],
  incoming: SparkSample,
  maxSamples?: number,
): SparkSample[];
export function resolveChartReadout(
  chart: IntradayChartGeometry | null,
  hoverIdx: number | null,
): { point: IntradayPoint; isHovering: boolean } | null;
export function syncSamplesWithTick(
  samples: SparkSample[],
  activeTick: { ts_ns: number; last_price: number; last_qty: number } | null | undefined,
  maxSamples?: number,
): SparkSample[];
export function computeAuditCurves(
  roundTrips: { entry_date: string; net_pnl_paise: number }[],
  maxDailyLossPaise: number,
): {
  actual: number[];
  capped: number[];
  actualPts: string;
  cappedPts: string;
} | null;
export function computeAuditChart(
  roundTrips: AuditRoundTripInput[],
  maxDailyLossPaise: number,
  width?: number,
  height?: number,
): AuditChartGeometry | null;
export function formatIstTimestamp(utcMs: number | null | undefined): string | null;
export function formatKillSwitchBanner(
  reason: string | null | undefined,
  latchedAtMs: number | null | undefined,
  suffix?: string,
): string;
export function detectBrokerCsvLabel(
  brokerFormat?: string | null,
  csvHeaderText?: string | null,
): string;

export function formatRecapTimer(remainingSecs: number | null | undefined): string | null;
export function getNseMarketSessionLabel(nowUtcMs?: number): string;
