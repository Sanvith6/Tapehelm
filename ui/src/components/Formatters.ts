export {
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
  type AuditChartGeometry,
  type AuditChartPoint,
  type DepthMetrics,
  type DepthScaledLevel,
  type IntradayChartGeometry,
  type IntradayPoint,
  type SparkSample,
} from '../utils/formatCore.js';

/** Formats basis points (e.g. 5450 -> "54.5%") cleanly. */
export function formatBpsPercent(bps: number, digits = 1): string {
  return `${(bps / 100).toFixed(digits)}%`;
}

/** Formats byte counts for warehouse telemetry. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}
