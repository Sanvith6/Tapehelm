import { useMemo, useState } from 'react';
import type { GexResponse } from '../types';
import {
  buildGexRegimeSummary,
  formatCompactInr,
  formatE4,
  formatInrSymbol,
  formatPriceE4Inr,
  gexSignAndWidthPct,
  groupIndianInteger,
} from './Formatters';
import { IconActivity, IconHelpCircle, IconRefresh } from './Icons';

function InfoHint({ term, description }: { term: string; description: string }) {
  const [open, setOpen] = useState(false);
  return (
    <span className="relative inline-flex items-center">
      <button
        type="button"
        aria-label={`Explain ${term}`}
        aria-expanded={open}
        title={description}
        onClick={() => setOpen((v) => !v)}
        onBlur={() => setOpen(false)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            setOpen(false);
          }
        }}
        className="inline-flex items-center justify-center rounded-full p-0.5 bg-transparent border-0 cursor-pointer"
        style={{ color: 'var(--text-muted)' }}
      >
        <IconHelpCircle size={13} />
      </button>
      {open && (
        <span
          role="tooltip"
          className="absolute left-0 top-5 z-30 w-[220px] rounded-md p-2 text-[11.5px] font-normal leading-snug shadow-lg border"
          style={{
            background: 'var(--bg-elevated)',
            borderColor: 'var(--border-strong)',
            color: 'var(--text-primary)',
          }}
        >
          {description}
        </span>
      )}
    </span>
  );
}

const GEX_UNDERLYINGS = ['NIFTY', 'BANKNIFTY', 'FINNIFTY', 'SENSEX'] as const;

interface GexWorkspaceProps {
  gex: GexResponse | null;
  selectedUnderlying: string;
  onSelectUnderlying: (underlying: string) => Promise<void>;
  loading: boolean;
  onRefresh: () => Promise<void>;
}

export function GexWorkspace({
  gex,
  selectedUnderlying,
  onSelectUnderlying,
  loading,
  onRefresh,
}: GexWorkspaceProps) {
  const [hoveredStrike, setHoveredStrike] = useState<number | null>(null);

  const rows = gex?.rows ?? [];

  const maxAbsGex = useMemo(() => {
    if (rows.length === 0) return 1;
    return Math.max(1, ...rows.map((r) => Math.abs(r.net_gex_inr)));
  }, [rows]);

  const maxOi = useMemo(() => {
    if (rows.length === 0) return 1;
    return Math.max(1, ...rows.flatMap((r) => [r.call_oi, r.put_oi]));
  }, [rows]);

  const atmStrike = useMemo(() => {
    if (!gex || rows.length === 0) return null;
    let best = rows[0].strike;
    let bestDiff = Math.abs(rows[0].strike - gex.spot_price);
    for (const r of rows) {
      const d = Math.abs(r.strike - gex.spot_price);
      if (d < bestDiff) {
        bestDiff = d;
        best = r.strike;
      }
    }
    return best;
  }, [gex, rows]);

  const inspectedRow = useMemo(() => {
    if (rows.length === 0) return null;
    if (hoveredStrike !== null) {
      const found = rows.find((r) => r.strike === hoveredStrike);
      if (found) return found;
    }
    if (atmStrike !== null) {
      return rows.find((r) => r.strike === atmStrike) ?? rows[0];
    }
    return rows[0];
  }, [rows, hoveredStrike, atmStrike]);

  const flipDistancePct = useMemo(() => {
    if (!gex?.gamma_flip_price || !gex.spot_price) return null;
    const pct = ((gex.gamma_flip_price - gex.spot_price) / gex.spot_price) * 100;
    return `${pct >= 0 ? '+' : ''}${pct.toFixed(2)}% vs Spot`;
  }, [gex]);

  const isPositiveRegime = (gex?.total_net_gex_inr ?? 0) >= 0;
  const isTransitionalRegime =
    isPositiveRegime &&
    gex?.gamma_flip_price !== null &&
    gex?.gamma_flip_price !== undefined &&
    gex.spot_price < gex.gamma_flip_price;
  const regimeSummary = useMemo(() => buildGexRegimeSummary(gex), [gex]);
  const activeSelectValue = GEX_UNDERLYINGS.includes(
    selectedUnderlying as (typeof GEX_UNDERLYINGS)[number],
  )
    ? selectedUnderlying
    : gex?.underlying &&
        GEX_UNDERLYINGS.includes(gex.underlying as (typeof GEX_UNDERLYINGS)[number])
      ? gex.underlying
      : 'NIFTY';

  return (
    <div id="panel-gex" role="tabpanel" aria-labelledby="tab-gex" className="flex flex-col gap-3">
      {/* 5 Balanced Dealer Gamma KPI Cards */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3">
        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Underlying Spot</span>
            <select
              aria-label="Select GEX underlying"
              value={activeSelectValue}
              disabled={loading}
              onChange={(e) => void onSelectUnderlying(e.target.value)}
              className="th-select font-mono-num font-semibold !h-[24px] !py-0 !px-2 !text-[11.5px] !w-auto"
            >
              {GEX_UNDERLYINGS.map((ul) => (
                <option key={ul} value={ul}>
                  {ul}
                </option>
              ))}
            </select>
          </div>
          <div className="th-kpi-value">{gex ? formatPriceE4Inr(gex.spot_price) : '—'}</div>
          <div className="th-kpi-sub font-mono-num">
            <span>Exp {gex?.expiry ?? '—'}</span>
            <span>· Lot {gex ? groupIndianInteger(gex.lot_size) : '—'}</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span className="inline-flex items-center gap-1">
              <span>Net Dealer GEX</span>
              <InfoHint
                term="Net Dealer GEX"
                description="Estimated rupee delta hedging flow dealers must trade per 1% underlying spot move."
              />
            </span>
          </div>
          <div
            className="th-kpi-value"
            style={{ color: isPositiveRegime ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
            title={gex ? formatInrSymbol(gex.total_net_gex_inr, true) : undefined}
          >
            {gex ? formatCompactInr(gex.total_net_gex_inr, true) : '—'}
          </div>
          <div className="th-kpi-sub">
            <span className={`th-badge ${isPositiveRegime ? 'th-badge-bid' : 'th-badge-ask'}`}>
              {isPositiveRegime ? 'Long Gamma' : 'Short Gamma'}
            </span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span className="inline-flex items-center gap-1">
              <span>Zero-Gamma Flip</span>
              <InfoHint
                term="Zero-Gamma Flip"
                description="Spot level where aggregate dealer gamma crosses zero, shifting hedging from mean-reverting to momentum-amplifying."
              />
            </span>
          </div>
          <div className="th-kpi-value" style={{ color: 'var(--vwap-fg)' }}>
            {gex?.gamma_flip_price ? formatPriceE4Inr(gex.gamma_flip_price) : 'Beyond Range'}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>
              {flipDistancePct ??
                (isPositiveRegime
                  ? 'Net GEX stays positive across strike grid'
                  : 'Net GEX stays negative across strike grid')}
            </span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span className="inline-flex items-center gap-1">
              <span>Top Call OI Wall</span>
              <InfoHint
                term="Top Call OI Wall"
                description="Strike with the largest open call positioning, acting as overhead dealer hedging resistance when at or above Spot."
              />
            </span>
            {gex?.top_call_wall && gex.spot_price > 0 && gex.top_call_wall[0] < gex.spot_price ? (
              <span className="th-badge th-badge-warn">BELOW SPOT CALL OI</span>
            ) : (
              <span className="th-badge th-badge-bid">RESISTANCE</span>
            )}
          </div>
          <div className="th-kpi-value" style={{ color: 'var(--bid-fg)' }}>
            {gex?.top_call_wall ? formatPriceE4Inr(gex.top_call_wall[0]) : '—'}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>
              OI {gex?.top_call_wall ? groupIndianInteger(gex.top_call_wall[1]) : '—'}
            </span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span className="inline-flex items-center gap-1">
              <span>Top Put OI Wall</span>
              <InfoHint
                term="Top Put OI Wall"
                description="Strike with the largest open put positioning, acting as downside dealer hedging support when at or below Spot."
              />
            </span>
            {gex?.top_put_wall && gex.spot_price > 0 && gex.top_put_wall[0] > gex.spot_price ? (
              <span className="th-badge th-badge-warn">OVERHEAD PUT OI</span>
            ) : (
              <span className="th-badge th-badge-ask">SUPPORT</span>
            )}
          </div>
          <div className="th-kpi-value" style={{ color: 'var(--ask-fg)' }}>
            {gex?.top_put_wall ? formatPriceE4Inr(gex.top_put_wall[0]) : '—'}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>
              OI {gex?.top_put_wall ? groupIndianInteger(gex.top_put_wall[1]) : '—'}
            </span>
          </div>
        </div>
      </div>

      {/* Compact Plain-English GEX Glossary */}
      <div
        className="px-3 py-1.5 rounded-md border flex items-center gap-x-4 gap-y-1 flex-wrap text-[12px]"
        style={{
          background: 'var(--bg-elevated)',
          borderColor: 'var(--border-hairline)',
          color: 'var(--text-secondary)',
        }}
      >
        <span>
          <strong style={{ color: 'var(--bid-fg)' }}>Call Wall</strong> (resistance ceiling)
        </span>
        <span>
          <strong style={{ color: 'var(--ask-fg)' }}>Put Wall</strong> (support floor)
        </span>
        <span>
          <strong style={{ color: 'var(--vwap-fg)' }}>Zero-Gamma Flip</strong> (calm vs. choppy boundary)
        </span>
      </div>

      {/* Plain-English Market Regime Takeaway Bar */}
      {regimeSummary && (
        <div
          className="th-panel px-4 py-2.5 flex items-center gap-2.5 text-[12.5px] leading-snug"
          style={{
            borderColor: isTransitionalRegime
              ? 'var(--warn-border)'
              : isPositiveRegime
                ? 'var(--bid-border)'
                : 'var(--ask-border)',
          }}
          role="region"
          aria-label="Market regime takeaway"
        >
          <span
            className="shrink-0"
            style={{
              color: isTransitionalRegime
                ? 'var(--warn-fg)'
                : isPositiveRegime
                  ? 'var(--bid-fg)'
                  : 'var(--ask-fg)',
            }}
          >
            <IconActivity size={15} />
          </span>
          <span style={{ color: 'var(--text-primary)' }}>{regimeSummary}</span>
        </div>
      )}

      {/* Diverging Dealer Gamma Profile */}
      <section className="th-panel">
        <div className="th-panel-header">
          <div className="flex items-center gap-2.5 flex-wrap">
            <h2 className="th-panel-title">Dealer GEX Profile</h2>
            {gex?.is_synthetic && <span className="th-badge">Synthetic Chain</span>}
          </div>

          <div className="flex items-center gap-3 flex-wrap">
            {inspectedRow && (
              <div className="flex items-center gap-2.5 font-mono-num text-[12px] flex-wrap">
                <span className="th-badge th-badge-mono">
                  {formatE4(inspectedRow.strike)}
                </span>
                <span
                  style={{ color: 'var(--bid-fg)' }}
                  title={formatInrSymbol(inspectedRow.call_gex_inr, true)}
                >
                  Call {formatCompactInr(inspectedRow.call_gex_inr, true)}
                </span>
                <span
                  style={{ color: 'var(--ask-fg)' }}
                  title={formatInrSymbol(inspectedRow.put_gex_inr, true)}
                >
                  Put {formatCompactInr(inspectedRow.put_gex_inr, true)}
                </span>
                <span
                  className="font-semibold"
                  style={{ color: 'var(--text-primary)' }}
                  title={formatInrSymbol(inspectedRow.net_gex_inr, true)}
                >
                  Net {formatCompactInr(inspectedRow.net_gex_inr, true)}
                </span>
              </div>
            )}

            <button
              type="button"
              onClick={() => void onRefresh()}
              disabled={loading}
              aria-busy={loading}
              className="th-icon-btn !w-[28px] !h-[28px]"
              aria-label="Refresh option chain"
              title={loading ? 'Refreshing option chain…' : 'Refresh option chain'}
            >
              <span className={loading ? 'inline-flex animate-spin' : 'inline-flex'}>
                <IconRefresh size={14} />
              </span>
            </button>
          </div>
        </div>

        <div className="th-panel-body gap-1.5">
          {rows.length === 0 ? (
            <div className="th-empty-state">
              <IconActivity size={16} />
              <div className="text-[12.5px]" style={{ color: 'var(--text-secondary)' }}>
                No option-chain strikes loaded
              </div>
            </div>
          ) : (
            <div className="flex flex-col gap-1">
              <div
                className="grid grid-cols-12 items-center gap-2 px-2 pb-1.5 text-[11.5px] font-medium border-b"
                style={{
                  color: 'var(--text-muted)',
                  borderColor: 'var(--border-hairline)',
                }}
              >
                <span className="col-span-2">Strike</span>
                <div className="col-span-7 flex justify-between font-mono-num">
                  <span style={{ color: 'var(--ask-fg)' }}>Short Gamma</span>
                  <span>0</span>
                  <span style={{ color: 'var(--bid-fg)' }}>Long Gamma</span>
                </div>
                <span className="col-span-3 text-right">Net GEX (₹)</span>
              </div>

              {rows.map((r) => {
                const { sign, widthPct } = gexSignAndWidthPct(r.net_gex_inr, maxAbsGex);
                const halfBar = Math.round((widthPct / 100) * 48);
                const isAtm = atmStrike === r.strike;
                const isFlipNearest =
                  gex?.gamma_flip_price !== null &&
                  gex?.gamma_flip_price !== undefined &&
                  Math.abs(r.strike - gex.gamma_flip_price) <=
                    Math.max(
                      250_000,
                      Math.abs((rows[1]?.strike ?? r.strike) - rows[0].strike) / 2,
                    );
                const isHovered = inspectedRow?.strike === r.strike;

                return (
                  <div
                    key={r.strike}
                    role="button"
                    tabIndex={0}
                    data-strike-row={formatE4(r.strike)}
                    onMouseEnter={() => setHoveredStrike(r.strike)}
                    onFocus={() => setHoveredStrike(r.strike)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' || e.key === ' ') {
                        e.preventDefault();
                        setHoveredStrike(r.strike);
                      }
                    }}
                    className="grid grid-cols-12 items-center gap-2 px-2 py-1 rounded cursor-pointer"
                    style={{
                      background: isHovered
                        ? 'var(--bg-elevated)'
                        : isAtm
                          ? 'var(--atm-row-bg)'
                          : 'transparent',
                      border: isAtm
                        ? '1px solid var(--border-strong)'
                        : '1px solid transparent',
                    }}
                  >
                    <div className="col-span-2 flex items-center gap-1.5 font-mono-num text-[12px]">
                      <span className="font-medium" style={{ color: 'var(--text-primary)' }}>
                        {formatE4(r.strike)}
                      </span>
                      {isAtm && <span className="th-badge !py-0 !px-1.5">Spot</span>}
                      {isFlipNearest && (
                        <span className="th-badge th-badge-info !py-0 !px-1.5">Flip</span>
                      )}
                    </div>

                    <div className="col-span-7">
                      <svg
                        className="w-full h-[16px] block"
                        viewBox="0 0 100 14"
                        preserveAspectRatio="none"
                        aria-hidden="true"
                      >
                        <line
                          x1="25"
                          y1="0"
                          x2="25"
                          y2="14"
                          stroke="var(--chart-grid)"
                          strokeWidth="0.4"
                        />
                        <line
                          x1="75"
                          y1="0"
                          x2="75"
                          y2="14"
                          stroke="var(--chart-grid)"
                          strokeWidth="0.4"
                        />
                        <line
                          x1="50"
                          y1="0"
                          x2="50"
                          y2="14"
                          stroke="var(--chart-zero)"
                          strokeWidth="0.6"
                        />
                        {halfBar > 0 && (
                          <rect
                            x={sign === 'positive' ? 50 : 50 - halfBar}
                            y="2.2"
                            width={halfBar}
                            height="9.6"
                            rx="1.2"
                            fill={sign === 'positive' ? 'var(--bid-fg)' : 'var(--ask-fg)'}
                            fillOpacity="0.86"
                          />
                        )}
                      </svg>
                    </div>

                    <div
                      className="col-span-3 text-right font-mono-num text-[12px] font-medium"
                      style={{ color: r.net_gex_inr >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                      title={formatInrSymbol(r.net_gex_inr, true)}
                    >
                      {formatCompactInr(r.net_gex_inr, true)}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </section>

      {/* Option Chain & Strike Greeks Table */}
      <section className="th-panel">
        <div className="th-panel-header">
          <h2 className="th-panel-title">Option Chain</h2>
        </div>
        <div className="th-table-wrap">
          <table className="th-table">
            <thead>
              <tr>
                <th className="num">Call OI</th>
                <th className="num">Call LTP</th>
                <th className="num">Call IV</th>
                <th className="num">Call Δ</th>
                <th className="num">Strike</th>
                <th className="num" title="Option Gamma scaled by 10⁶ (divide by 1,000,000 for raw per-point Gamma)">
                  Gamma (×10⁻⁶)
                </th>
                <th className="num" title="Daily Call time-decay (Theta)">
                  Call Θ
                </th>
                <th className="num">Put Δ</th>
                <th className="num">Put IV</th>
                <th className="num">Put LTP</th>
                <th className="num">Put OI</th>
                <th className="num">Net GEX</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => {
                const isAtm = atmStrike === r.strike;
                const callOiPct = Math.round((r.call_oi / maxOi) * 100);
                const putOiPct = Math.round((r.put_oi / maxOi) * 100);
                const isCallWall = gex?.top_call_wall?.[0] === r.strike;
                const isPutWall = gex?.top_put_wall?.[0] === r.strike;

                return (
                  <tr key={r.strike} style={isAtm ? { background: 'var(--atm-row-bg)' } : undefined}>
                    <td className="num">
                      <span
                        className="inline-block px-1.5 py-0.5 rounded"
                        style={{
                          background: `linear-gradient(90deg, transparent ${100 - callOiPct}%, var(--call-oi-bar) ${100 - callOiPct}%)`,
                        }}
                      >
                        {groupIndianInteger(r.call_oi)}
                        {isCallWall ? ' · Wall' : ''}
                      </span>
                    </td>
                    <td className="num" style={{ color: 'var(--text-secondary)' }}>
                      {formatE4(r.call_price)}
                    </td>
                    <td className="num">{(r.call_greeks.iv_bps / 100).toFixed(2)}%</td>
                    <td className="num" style={{ color: 'var(--bid-fg)' }}>
                      {(r.call_greeks.delta_e4 / 10000).toFixed(3)}
                    </td>
                    <td className="num font-semibold" style={{ color: 'var(--text-primary)' }}>
                      {formatE4(r.strike)}
                    </td>
                    <td
                      className="num"
                      title={`Exact Gamma: ${(r.call_greeks.gamma_e6 / 1_000_000).toFixed(6)}`}
                    >
                      {groupIndianInteger(r.call_greeks.gamma_e6)}
                    </td>
                    <td className="num" style={{ color: 'var(--text-secondary)' }}>
                      {(r.call_greeks.theta_e4 / 10000).toFixed(2)}
                    </td>
                    <td className="num" style={{ color: 'var(--ask-fg)' }}>
                      {(r.put_greeks.delta_e4 / 10000).toFixed(3)}
                    </td>
                    <td className="num">{(r.put_greeks.iv_bps / 100).toFixed(2)}%</td>
                    <td className="num" style={{ color: 'var(--text-secondary)' }}>
                      {formatE4(r.put_price)}
                    </td>
                    <td className="num">
                      <span
                        className="inline-block px-1.5 py-0.5 rounded"
                        style={{
                          background: `linear-gradient(90deg, var(--put-oi-bar) ${putOiPct}%, transparent ${putOiPct}%)`,
                        }}
                      >
                        {groupIndianInteger(r.put_oi)}
                        {isPutWall ? ' · Wall' : ''}
                      </span>
                    </td>
                    <td
                      className="num font-medium"
                      style={{ color: r.net_gex_inr >= 0 ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
                      title={formatInrSymbol(r.net_gex_inr, true)}
                    >
                      {formatCompactInr(r.net_gex_inr, true)}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
}
