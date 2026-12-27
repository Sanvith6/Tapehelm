import { useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import type { AuditReport } from '../types';
import {
  computeAuditChart,
  detectBrokerCsvLabel,
  formatBpsPercent,
  formatInrPaise,
  groupIndianInteger,
} from './Formatters';
import { downloadProofCardPng, renderProofCardToCanvas } from '../utils/proofCard';
import { IconAlert, IconAutopsy, IconCheck, IconUpload, IconX } from './Icons';

interface AuditWorkspaceProps {
  audit: AuditReport | null;
  uploadedBrokerHint: string | null;
  uploading: boolean;
  onUploadCsv: (file: File) => Promise<void>;
}

type DetailTab = 'rules' | 'trades';

export function AuditWorkspace({
  audit,
  uploadedBrokerHint,
  uploading,
  onUploadCsv,
}: AuditWorkspaceProps) {
  const [dragging, setDragging] = useState(false);
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [detailTab, setDetailTab] = useState<DetailTab>('rules');
  const [chartWidth, setChartWidth] = useState(1200);
  const [proofOpen, setProofOpen] = useState(false);
  const [maskRupees, setMaskRupees] = useState(false);
  const chartBoxRef = useRef<HTMLDivElement | null>(null);
  const proofCanvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const el = chartBoxRef.current;
    if (!el) return;
    const measure = () => {
      const next = Math.max(420, Math.round(el.clientWidth - 16));
      setChartWidth((cur) => (Math.abs(cur - next) >= 2 ? next : cur));
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [audit?.round_trip_count]);

  const maxDailyLossPaise = audit?.max_daily_loss_paise ?? 300_000;

  const chart = useMemo(() => {
    return computeAuditChart(audit?.round_trips ?? [], maxDailyLossPaise, chartWidth, 160);
  }, [audit, maxDailyLossPaise, chartWidth]);

  const brokerLabel = useMemo(() => {
    if (uploadedBrokerHint) return uploadedBrokerHint;
    return detectBrokerCsvLabel(audit?.broker_format ?? null, null);
  }, [audit?.broker_format, uploadedBrokerHint]);

  useEffect(() => {
    if (!proofOpen || !audit || !proofCanvasRef.current) return;
    renderProofCardToCanvas(proofCanvasRef.current, audit, brokerLabel, maskRupees);
  }, [proofOpen, audit, brokerLabel, maskRupees]);

  useEffect(() => {
    if (!proofOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        setProofOpen(false);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [proofOpen]);

  const hourlyBuckets = audit?.hourly_buckets ?? [];
  const maxAbsHourly = useMemo(() => {
    if (hourlyBuckets.length === 0) return 1;
    return Math.max(1, ...hourlyBuckets.map((b) => Math.abs(b.expectancy_paise)));
  }, [hourlyBuckets]);

  const handleDrop = (e: DragEvent<HTMLElement>) => {
    e.preventDefault();
    setDragging(false);
    const f = e.dataTransfer.files?.[0];
    if (f) {
      void onUploadCsv(f);
    }
  };

  const inspectedPt =
    chart && hoverIdx !== null && chart.points[hoverIdx] ? chart.points[hoverIdx] : null;

  const pfDisplay = audit ? (audit.profit_factor_x100 / 100).toFixed(2) : '0.00';

  return (
    <div
      id="panel-audit"
      role="tabpanel"
      aria-labelledby="tab-audit"
      className="flex flex-col gap-3 relative"
      onDragOver={(e) => {
        e.preventDefault();
        if (!dragging) setDragging(true);
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setDragging(false);
      }}
      onDrop={handleDrop}
    >
      {/* Full-View Drag Overlay */}
      {dragging && (
        <div
          className="fixed inset-0 z-40 flex items-center justify-center pointer-events-none"
          style={{ background: 'rgba(9, 9, 11, 0.55)' }}
        >
          <div
            className="th-panel px-6 py-4 flex items-center gap-3 border-2"
            style={{ borderColor: 'var(--vwap-fg)' }}
          >
            <IconUpload size={18} />
            <span className="text-[14px] font-semibold" style={{ color: 'var(--text-primary)' }}>
              Drop Tradebook CSV to analyze (Zerodha, Dhan, Fyers, Upstox)
            </span>
          </div>
        </div>
      )}

      {/* Clean Header Bar: Broker Pill + Sample/Uploaded Source Pill + Upload CSV */}
      <div className="th-panel px-4 py-2.5 flex flex-row items-center justify-between gap-3 flex-wrap">
        <div className="flex items-center gap-2.5 flex-wrap">
          <h2 className="th-panel-title">Tradebook Autopsy</h2>
          <span className="th-badge">{brokerLabel}</span>
          {uploadedBrokerHint !== null ? (
            <span className="th-badge th-badge-bid">Uploaded CSV</span>
          ) : (
            audit?.is_sample && (
              <span
                className="th-badge th-badge-info"
                title="Showing the bundled sample tradebook fixture. Upload your own Zerodha, Dhan, Fyers, or Upstox CSV on the right."
              >
                Sample Tradebook (9 Demo Trades) — Upload Your Zerodha Console CSV
              </span>
            )
          )}
          {audit && (
            <span className="text-[12px] font-mono-num" style={{ color: 'var(--text-muted)' }}>
              {groupIndianInteger(audit.total_fills)} fills ·{' '}
              {groupIndianInteger(audit.round_trip_count)} round-trips
              {audit.open_lots_remaining ? ` · ${audit.open_lots_remaining} open` : ''}
            </span>
          )}
        </div>

        <div className="flex items-center gap-2 flex-wrap">
          {audit && (
            <button
              type="button"
              onClick={() => setProofOpen(true)}
              className="th-chip-btn !h-[32px] !px-2.5 text-[12px] font-medium"
            >
              <IconAutopsy size={14} />
              <span>Export Proof Card</span>
            </button>
          )}
          <label className={`th-dropzone ${dragging ? 'is-dragging' : ''}`}>
            <IconUpload size={14} />
            <span>{uploading ? 'Analyzing…' : 'Upload CSV'}</span>
            <input
              type="file"
              accept=".csv,text/csv"
              className="sr-only"
              disabled={uploading}
              onChange={(e) => {
                const f = e.target.files?.[0];
                if (f) void onUploadCsv(f);
                e.currentTarget.value = '';
              }}
            />
          </label>
        </div>
      </div>

      {/* 4 Executive KPI Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3">
        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Net Realized P&L</span>
          </div>
          <div
            className="th-kpi-value"
            style={{
              color: (audit?.net_pnl_paise ?? 0) >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
            }}
          >
            {formatInrPaise(audit?.net_pnl_paise ?? 0, true)}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>Gross {formatInrPaise(audit?.gross_pnl_paise ?? 0, true)}</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Statutory Fees</span>
            <span className="th-badge th-badge-mono">
              {formatBpsPercent(audit?.fee_drag_bps ?? 0, 1)} |Gross|
            </span>
          </div>
          <div className="th-kpi-value">{formatInrPaise(audit?.total_fees_paise ?? 0)}</div>
          <div className="th-kpi-sub font-mono-num">
            <span>{groupIndianInteger(audit?.total_fills ?? 0)} executed fills</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Win Rate & Profit Factor</span>
          </div>
          <div className="th-kpi-value">
            {formatBpsPercent(audit?.win_rate_bps ?? 0, 1)}{' '}
            <span
              className="text-[14px] font-normal"
              style={{ color: 'var(--text-secondary)' }}
            >
              · PF {pfDisplay}
            </span>
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>{groupIndianInteger(audit?.round_trip_count ?? 0)} closed trades</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Behavioral Tilt</span>
            {(audit?.revenge_trades ?? 0) > 0 && (
              <span className="th-badge th-badge-ask">Tilt Detected</span>
            )}
          </div>
          <div className="th-kpi-value" style={{ color: 'var(--ask-fg)' }}>
            {audit?.revenge_trades ?? 0} Revenge{' '}
            <span
              className="text-[14px] font-normal"
              style={{ color: 'var(--text-secondary)' }}
            >
              ({audit?.size_up_trades ?? 0} size-ups)
            </span>
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>Max DD {formatInrPaise(audit?.max_drawdown_paise ?? 0)}</span>
          </div>
        </div>
      </div>

      {/* Edge-to-Edge Dual-Curve Counterfactual Equity Chart */}
      <section className="th-panel">
        <div className="th-panel-header !min-h-[40px] !py-2">
          <div className="flex items-center gap-3 flex-wrap">
            <h2 className="th-panel-title">Counterfactual Equity Curve</h2>
            <span className="text-[12px] inline-flex items-center gap-3 font-mono-num">
              <span className="inline-flex items-center gap-1.5" style={{ color: 'var(--ask-fg)' }}>
                <span
                  className="inline-block w-2.5 h-[2px]"
                  style={{ background: 'var(--ask-fg)' }}
                />
                Actual
              </span>
              <span className="inline-flex items-center gap-1.5" style={{ color: 'var(--bid-fg)' }}>
                <span
                  className="inline-block w-2.5 h-[2px]"
                  style={{ background: 'var(--bid-fg)' }}
                />
                DailyLossCap ({formatInrPaise(Math.abs(maxDailyLossPaise))}/day)
              </span>
            </span>
          </div>

          <div className="flex items-center gap-2 flex-wrap">
            {inspectedPt && inspectedPt.index > 0 && (
              <span className="th-badge th-badge-mono">
                #{inspectedPt.index} {inspectedPt.symbol} ·{' '}
                {formatInrPaise(inspectedPt.actualPaise, true)} vs{' '}
                {formatInrPaise(inspectedPt.cappedPaise, true)}
              </span>
            )}
            {chart && chart.savedDeltaPaise !== 0 && (
              <span
                className={`th-badge th-badge-mono ${
                  chart.savedDeltaPaise >= 0 ? 'th-badge-bid' : 'th-badge-ask'
                }`}
              >
                <IconCheck size={12} />
                {formatInrPaise(chart.savedDeltaPaise, true)} Saved
              </span>
            )}
          </div>
        </div>

        <div className="th-panel-body !py-2">
          {!chart ? (
            <div className="th-empty-state">
              <IconAutopsy size={16} />
              <div className="text-[12.5px] font-medium" style={{ color: 'var(--text-secondary)' }}>
                Drop or upload a tradebook CSV to run counterfactual forensics
              </div>
            </div>
          ) : (
            <div ref={chartBoxRef} className="th-chart-well !py-1.5 !px-2">
              <svg
                viewBox={`0 0 ${chart.width} ${chart.height}`}
                className="w-full h-[160px] block select-none"
                role="img"
                aria-label="Actual versus DailyLossCap counterfactual equity curve"
                onMouseLeave={() => setHoverIdx(null)}
                onMouseMove={(e) => {
                  const rect = e.currentTarget.getBoundingClientRect();
                  const relX = ((e.clientX - rect.left) / Math.max(1, rect.width)) * chart.width;
                  let best = 0;
                  let bestDist = Infinity;
                  for (let i = 0; i < chart.points.length; i += 1) {
                    const d = Math.abs(chart.points[i].x - relX);
                    if (d < bestDist) {
                      bestDist = d;
                      best = i;
                    }
                  }
                  setHoverIdx(best);
                }}
              >
                {chart.gridLines.map((g, idx) => (
                  <g key={idx}>
                    <line
                      x1={chart.padLeft}
                      y1={g.y}
                      x2={chart.plotRight}
                      y2={g.y}
                      stroke="var(--chart-grid)"
                      strokeDasharray="3 3"
                      strokeWidth="1"
                    />
                    <text
                      x={chart.padLeft - 6}
                      y={g.y + 3}
                      textAnchor="end"
                      fill="var(--chart-axis)"
                      fontSize="9.5"
                      fontFamily="var(--font-mono)"
                    >
                      {formatInrPaise(g.paise, true)}
                    </text>
                  </g>
                ))}

                <line
                  x1={chart.padLeft}
                  y1={chart.zeroY}
                  x2={chart.plotRight}
                  y2={chart.zeroY}
                  stroke="var(--chart-zero)"
                  strokeWidth="1"
                />

                <path d={chart.areaBetweenPath} fill="var(--chart-savings-fill)" />

                <path
                  d={chart.actualPath}
                  fill="none"
                  stroke="var(--ask-fg)"
                  strokeWidth="1.8"
                  strokeLinejoin="round"
                />

                <path
                  d={chart.cappedPath}
                  fill="none"
                  stroke="var(--bid-fg)"
                  strokeWidth="2"
                  strokeLinejoin="round"
                />

                {chart.points.map((pt) =>
                  pt.isRevenge ? (
                    <circle
                      key={`rev-${pt.index}`}
                      cx={pt.x}
                      cy={pt.actualY}
                      r={pt.isSizeUp ? 4 : 3}
                      fill="var(--chart-bg)"
                      stroke="var(--warn-fg)"
                      strokeWidth="1.7"
                    />
                  ) : null,
                )}

                {inspectedPt && (
                  <g>
                    <line
                      x1={inspectedPt.x}
                      y1={chart.padTop}
                      x2={inspectedPt.x}
                      y2={chart.bottomY}
                      stroke="var(--chart-crosshair)"
                      strokeDasharray="2 2"
                      strokeWidth="1"
                    />
                    <circle
                      cx={inspectedPt.x}
                      cy={inspectedPt.actualY}
                      r="3.5"
                      fill="var(--ask-fg)"
                    />
                    <circle
                      cx={inspectedPt.x}
                      cy={inspectedPt.cappedY}
                      r="3.5"
                      fill="var(--bid-fg)"
                    />
                  </g>
                )}

                <text
                  x={chart.padLeft}
                  y={chart.height - 4}
                  fill="var(--chart-axis)"
                  fontSize="9.5"
                  fontFamily="var(--font-mono)"
                >
                  Trade #0
                </text>
                <text
                  x={chart.plotRight}
                  y={chart.height - 4}
                  textAnchor="end"
                  fill="var(--chart-axis)"
                  fontSize="9.5"
                  fontFamily="var(--font-mono)"
                >
                  Trade #{chart.points.length - 1} (● Revenge)
                </text>
              </svg>
            </div>
          )}
        </div>
      </section>

      {/* Bottom 2-Column Analytics: Hourly IST Expectancy + Counterfactual Rules / Round-Trips */}
      <div className="grid grid-cols-1 lg:grid-cols-12 gap-3">
        <section className="th-panel lg:col-span-5">
          <div className="th-panel-header !min-h-[40px] !py-2">
            <h2 className="th-panel-title">Hourly Expectancy (IST)</h2>
          </div>
          <div className="th-table-wrap">
            {hourlyBuckets.length === 0 ? (
              <div className="th-empty-state">
                <span className="text-[12px]">No hourly buckets available</span>
              </div>
            ) : (
              <table className="th-table">
                <thead>
                  <tr>
                    <th>Hour</th>
                    <th className="num">Trades</th>
                    <th className="num">Net P&L</th>
                    <th className="num">Expectancy</th>
                    <th>Profile</th>
                  </tr>
                </thead>
                <tbody>
                  {hourlyBuckets.map((b) => {
                    const pos = b.expectancy_paise >= 0;
                    const pct = Math.min(
                      48,
                      Math.round((Math.abs(b.expectancy_paise) / maxAbsHourly) * 48),
                    );
                    return (
                      <tr key={b.hour}>
                        <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                          {String(b.hour).padStart(2, '0')}:00
                        </td>
                        <td className="num">{b.trades}</td>
                        <td
                          className="num"
                          style={{ color: b.net_pnl_paise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                        >
                          {formatInrPaise(b.net_pnl_paise, true)}
                        </td>
                        <td
                          className="num font-medium"
                          style={{ color: pos ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                        >
                          {formatInrPaise(b.expectancy_paise, true)}
                        </td>
                        <td className="w-[96px]">
                          <svg
                            viewBox="0 0 100 12"
                            className="w-[88px] h-[12px] block"
                            preserveAspectRatio="none"
                            aria-hidden="true"
                          >
                            <line
                              x1="50"
                              y1="0"
                              x2="50"
                              y2="12"
                              stroke="var(--chart-zero)"
                              strokeWidth="1"
                            />
                            {pct > 0 && (
                              <rect
                                x={pos ? 50 : 50 - pct}
                                y="2"
                                width={pct}
                                height="8"
                                rx="1.2"
                                fill={pos ? 'var(--bid-fg)' : 'var(--ask-fg)'}
                              />
                            )}
                          </svg>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>
        </section>

        <section className="th-panel lg:col-span-7">
          <div className="th-panel-header !min-h-[40px] !py-2">
            <div className="th-nav-tabs" role="tablist" aria-label="Autopsy detail tables">
              <button
                id="audit-tab-rules"
                type="button"
                role="tab"
                aria-selected={detailTab === 'rules'}
                aria-controls="audit-panel-rules"
                tabIndex={detailTab === 'rules' ? 0 : -1}
                onClick={() => setDetailTab('rules')}
                className="th-nav-tab !py-0.5 !px-2.5"
              >
                Counterfactual Rules ({audit?.counterfactuals?.length ?? 0})
              </button>
              <button
                id="audit-tab-trades"
                type="button"
                role="tab"
                aria-selected={detailTab === 'trades'}
                aria-controls="audit-panel-trades"
                tabIndex={detailTab === 'trades' ? 0 : -1}
                onClick={() => setDetailTab('trades')}
                className="th-nav-tab !py-0.5 !px-2.5"
              >
                FIFO Round-Trips ({audit?.round_trips?.length ?? 0})
              </button>
            </div>
          </div>

          {detailTab === 'rules' ? (
            <div
              id="audit-panel-rules"
              role="tabpanel"
              aria-labelledby="audit-tab-rules"
              className="th-table-wrap"
            >
              {(audit?.counterfactuals?.length ?? 0) === 0 ? (
                <div className="th-empty-state">
                  <span className="text-[12px]">No counterfactual rules evaluated yet</span>
                </div>
              ) : (
                <table className="th-table">
                  <thead>
                    <tr>
                      <th>Rule</th>
                      <th>Threshold</th>
                      <th className="num">Actual</th>
                      <th className="num">Simulated</th>
                      <th className="num">Kept / Skip</th>
                      <th className="num">Capital Delta</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(audit?.counterfactuals ?? []).map((cf) => {
                      const improved = cf.delta_paise > 0;
                      return (
                        <tr key={cf.rule}>
                          <td className="font-mono-num font-semibold">{cf.rule}</td>
                          <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                            {cf.threshold}
                          </td>
                          <td className="num" style={{ color: 'var(--text-secondary)' }}>
                            {formatInrPaise(cf.actual_net_pnl_paise, true)}
                          </td>
                          <td
                            className="num font-medium"
                            style={{
                              color:
                                cf.simulated_net_pnl_paise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
                            }}
                          >
                            {formatInrPaise(cf.simulated_net_pnl_paise, true)}
                          </td>
                          <td className="num" style={{ color: 'var(--text-secondary)' }}>
                            {cf.kept_trades} /{' '}
                            <span style={{ color: 'var(--warn-fg)' }}>{cf.skipped_trades}</span>
                          </td>
                          <td className="num">
                            <span
                              className={`th-badge th-badge-mono ${
                                improved
                                  ? 'th-badge-bid'
                                  : cf.delta_paise < 0
                                    ? 'th-badge-ask'
                                    : ''
                              }`}
                            >
                              {formatInrPaise(cf.delta_paise, true)}
                            </span>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </div>
          ) : (
            <div
              id="audit-panel-trades"
              role="tabpanel"
              aria-labelledby="audit-tab-trades"
              className="th-table-wrap max-h-[240px] overflow-y-auto"
            >
              {(audit?.round_trips?.length ?? 0) === 0 ? (
                <div className="th-empty-state">
                  <span className="text-[12px]">No closed FIFO round-trips</span>
                </div>
              ) : (
                <table className="th-table">
                  <thead>
                    <tr>
                      <th>#</th>
                      <th>Date</th>
                      <th>Symbol</th>
                      <th className="num">Qty</th>
                      <th className="num">Net P&L</th>
                      <th>Flags</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(audit?.round_trips ?? []).map((rt, idx) => (
                      <tr key={`${rt.symbol}-${rt.entry_ts_secs}-${idx}`}>
                        <td className="font-mono-num" style={{ color: 'var(--text-muted)' }}>
                          {idx + 1}
                        </td>
                        <td className="font-mono-num" style={{ color: 'var(--text-secondary)' }}>
                          {rt.entry_date}
                        </td>
                        <td className="font-mono-num font-medium">{rt.symbol}</td>
                        <td className="num">{rt.qty ? groupIndianInteger(rt.qty) : '—'}</td>
                        <td
                          className="num font-medium"
                          style={{
                            color: rt.net_pnl_paise >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)',
                          }}
                        >
                          {formatInrPaise(rt.net_pnl_paise, true)}
                        </td>
                        <td>
                          <div className="inline-flex items-center gap-1">
                            {rt.is_revenge ? (
                              <span className="th-badge th-badge-warn">
                                <IconAlert size={11} />
                                Revenge
                              </span>
                            ) : (
                              <span style={{ color: 'var(--text-muted)' }} className="text-[12px]">
                                Clean
                              </span>
                            )}
                            {rt.is_size_up && (
                              <span className="th-badge th-badge-ask">Size-Up</span>
                            )}
                          </div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          )}
        </section>
      </div>

      {/* Local 1200x630 Proof Card PNG Export Modal */}
      {proofOpen && audit && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          style={{ background: 'rgba(9, 9, 11, 0.68)' }}
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              setProofOpen(false);
            }
          }}
        >
          <div
            role="dialog"
            aria-modal="true"
            aria-labelledby="proof-card-title"
            className="th-panel w-full max-w-3xl p-4 flex flex-col gap-3 shadow-2xl"
            style={{
              background: 'var(--bg-panel)',
              borderColor: 'var(--border-strong)',
            }}
          >
            <div className="flex items-center justify-between gap-2 flex-wrap">
              <div className="flex items-center gap-2.5">
                <IconAutopsy size={16} />
                <h3
                  id="proof-card-title"
                  className="m-0 font-sans text-[15px] font-semibold"
                  style={{ color: 'var(--text-primary)' }}
                >
                  Export Autopsy Proof Card (1200×630 PNG)
                </h3>
              </div>
              <button
                type="button"
                aria-label="Close proof card exporter"
                onClick={() => setProofOpen(false)}
                className="th-icon-btn"
              >
                <IconX size={14} />
              </button>
            </div>

            <div className="rounded-md overflow-hidden border" style={{ borderColor: 'var(--border-hairline)' }}>
              <canvas
                ref={proofCanvasRef}
                aria-label="Tradebook autopsy proof card preview"
                className="w-full h-auto block"
              />
            </div>

            <div className="flex items-center justify-between gap-3 flex-wrap">
              <label
                className="inline-flex items-center gap-2 text-[12.5px] cursor-pointer select-none"
                style={{ color: 'var(--text-primary)' }}
              >
                <input
                  type="checkbox"
                  checked={maskRupees}
                  onChange={(e) => setMaskRupees(e.target.checked)}
                />
                <span>Mask ₹ (show percentages & ₹•••)</span>
              </label>

              <button
                type="button"
                onClick={() => {
                  if (proofCanvasRef.current) {
                    downloadProofCardPng(proofCanvasRef.current, 'tapehelm-autopsy-card.png');
                  }
                }}
                className="th-btn th-btn-buy !h-[34px] !px-4 text-[12.5px]"
              >
                Download PNG
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
