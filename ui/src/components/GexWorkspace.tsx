import { useMemo, useState } from 'react';
import type { GexResponse } from '../types';
import {
  formatE4,
  formatInrSymbol,
  formatPriceE4Inr,
  gexSignAndWidthPct,
  groupIndianInteger,
} from './Formatters';
import { IconActivity, IconRefresh } from './Icons';

interface GexWorkspaceProps {
  gex: GexResponse | null;
  loading: boolean;
  onRefresh: () => Promise<void>;
}

export function GexWorkspace({ gex, loading, onRefresh }: GexWorkspaceProps) {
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

  return (
    <div id="panel-gex" role="tabpanel" aria-labelledby="tab-gex" className="flex flex-col gap-3">
      {/* Top 5-Card Dealer Gamma Positioning KPI Strip */}
      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-5 gap-3">
        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Underlying Spot</span>
            <span className="th-badge">{gex?.underlying ?? 'NIFTY'}</span>
          </div>
          <div className="th-kpi-value">{gex ? formatPriceE4Inr(gex.spot_price) : '—'}</div>
          <div className="th-kpi-sub">
            <span>Exp {gex?.expiry ?? '—'}</span>
            <span>· Lot {gex ? groupIndianInteger(gex.lot_size) : '—'}</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Net Dealer GEX (1% Move)</span>
          </div>
          <div
            className="th-kpi-value"
            style={{ color: isPositiveRegime ? 'var(--bid-fg)' : 'var(--ask-fg)' }}
          >
            {gex ? formatInrSymbol(gex.total_net_gex_inr, true) : '—'}
          </div>
          <div className="th-kpi-sub">
            <span className={`th-badge ${isPositiveRegime ? 'th-badge-bid' : 'th-badge-ask'}`}>
              {isPositiveRegime ? 'LONG GAMMA · PINNING' : 'SHORT GAMMA · VOLATILE'}
            </span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Zero-Gamma Flip</span>
          </div>
          <div className="th-kpi-value text-[#38BDF8]">
            {gex?.gamma_flip_price ? formatPriceE4Inr(gex.gamma_flip_price) : 'Unbounded'}
          </div>
          <div className="th-kpi-sub">
            <span>{flipDistancePct ?? 'Single-signed gamma regime'}</span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Top Call OI Wall</span>
            <span className="text-[#34D399] font-mono-num text-[12px]">RESISTANCE</span>
          </div>
          <div className="th-kpi-value text-[#34D399]">
            {gex?.top_call_wall ? formatPriceE4Inr(gex.top_call_wall[0]) : '—'}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>
              OI {gex?.top_call_wall ? groupIndianInteger(gex.top_call_wall[1]) : '—'} shares
            </span>
          </div>
        </div>

        <div className="th-kpi-card">
          <div className="th-kpi-label">
            <span>Top Put OI Wall</span>
            <button
              type="button"
              onClick={() => void onRefresh()}
              disabled={loading}
              className="th-chip-btn inline-flex items-center gap-1"
              title="Refresh live option chain & Black-76 Greeks"
            >
              <IconRefresh size={12} />
              <span>{loading ? 'Sync…' : 'Refresh'}</span>
            </button>
          </div>
          <div className="th-kpi-value text-[#F87171]">
            {gex?.top_put_wall ? formatPriceE4Inr(gex.top_put_wall[0]) : '—'}
          </div>
          <div className="th-kpi-sub font-mono-num">
            <span>
              OI {gex?.top_put_wall ? groupIndianInteger(gex.top_put_wall[1]) : '—'} shares
            </span>
          </div>
        </div>
      </div>

      {/* Diverging Dealer Gamma Profile + Strike Inspector */}
      <section className="th-panel">
        <div className="th-panel-header">
          <div className="flex items-center gap-2.5 flex-wrap">
            <h2 className="th-panel-title">
              <IconActivity size={13} />
              Signed Dealer GEX Profile by Strike
            </h2>
            {gex?.is_synthetic && (
              <span
                className="th-badge th-badge-info"
                title="Live kite binary offline — rendering deterministic synthetic NIFTY chain via th-store::compute_greeks"
              >
                DEMO SYNTHETIC
              </span>
            )}
            <span className="text-[12px] text-[#71717A]">
              Share-quantity calibrated (no double lot multiplication)
            </span>
          </div>

          {inspectedRow && (
            <div className="flex items-center gap-2.5 font-mono-num text-[12px] flex-wrap">
              <span className="th-badge">Strike {formatE4(inspectedRow.strike)}</span>
              <span className="text-[#34D399]">
                Call GEX {formatInrSymbol(inspectedRow.call_gex_inr, true)}
              </span>
              <span className="text-[#F87171]">
                Put GEX {formatInrSymbol(inspectedRow.put_gex_inr, true)}
              </span>
              <span className="text-[#F4F4F5] font-semibold">
                Net {formatInrSymbol(inspectedRow.net_gex_inr, true)}
              </span>
            </div>
          )}
        </div>

        <div className="th-panel-body gap-1.5">
          {rows.length === 0 ? (
            <div className="th-empty-state">
              <IconActivity size={18} />
              <div className="text-[12px] text-[#A1A1AA]">No option-chain strikes loaded</div>
            </div>
          ) : (
            <div className="flex flex-col gap-1">
              {/* Axis Legend Row */}
              <div className="grid grid-cols-12 items-center gap-2 px-2 pb-1 text-[12px] text-[#71717A] border-b border-[rgba(255,255,255,0.06)]">
                <span className="col-span-2">Strike / Tag</span>
                <div className="col-span-7 flex justify-between font-mono-num">
                  <span className="text-[#F87171]">← Short Gamma (-GEX)</span>
                  <span>0</span>
                  <span className="text-[#34D399]">Long Gamma (+GEX) →</span>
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
                    Math.max(250_000, Math.abs((rows[1]?.strike ?? r.strike) - rows[0].strike) / 2);
                const isHovered = inspectedRow?.strike === r.strike;

                return (
                  <div
                    key={r.strike}
                    role="button"
                    tabIndex={0}
                    aria-label={`Inspect strike ${formatE4(r.strike)}, Net GEX ${formatInrSymbol(r.net_gex_inr, true)}`}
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
                          ? 'rgba(255, 255, 255, 0.025)'
                          : 'transparent',
                      border: isAtm
                        ? '1px solid rgba(255, 255, 255, 0.14)'
                        : '1px solid transparent',
                    }}
                  >
                    <div className="col-span-2 flex items-center gap-1.5 font-mono-num text-[12px]">
                      <span className="font-medium text-[#F4F4F5]">{formatE4(r.strike)}</span>
                      {isAtm && <span className="th-badge !py-0 !px-1.5 text-[11px]">SPOT</span>}
                      {isFlipNearest && (
                        <span className="th-badge th-badge-info !py-0 !px-1.5 text-[11px]">
                          FLIP
                        </span>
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
                          stroke="rgba(255,255,255,0.05)"
                          strokeWidth="0.4"
                        />
                        <line
                          x1="75"
                          y1="0"
                          x2="75"
                          y2="14"
                          stroke="rgba(255,255,255,0.05)"
                          strokeWidth="0.4"
                        />
                        <line
                          x1="50"
                          y1="0"
                          x2="50"
                          y2="14"
                          stroke="rgba(255,255,255,0.25)"
                          strokeWidth="0.6"
                        />
                        {halfBar > 0 && (
                          <rect
                            x={sign === 'positive' ? 50 : 50 - halfBar}
                            y="2.2"
                            width={halfBar}
                            height="9.6"
                            rx="1"
                            fill={sign === 'positive' ? '#10B981' : '#EF4444'}
                            fillOpacity="0.86"
                          />
                        )}
                      </svg>
                    </div>

                    <div
                      className={`col-span-3 text-right font-mono-num text-[12px] font-medium ${
                        r.net_gex_inr >= 0 ? 'text-[#34D399]' : 'text-[#F87171]'
                      }`}
                    >
                      {formatInrSymbol(r.net_gex_inr, true)}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </section>

      {/* Full Strike Option Chain & Black-76 Greeks Table */}
      <section className="th-panel">
        <div className="th-panel-header">
          <h2 className="th-panel-title">Option Chain & Black-76 Strike Greeks</h2>
          <span className="text-[12px] text-[#71717A]">
            Newton-Raphson IV + Bisection Fallback (th-store)
          </span>
        </div>
        <div className="th-table-wrap">
          <table className="th-table">
            <thead>
              <tr>
                <th className="num">Call OI</th>
                <th className="num">Call LTP ₹</th>
                <th className="num">Call IV</th>
                <th className="num">Call Δ</th>
                <th className="num">Strike ₹</th>
                <th className="num">Gamma (e6)</th>
                <th className="num">Call Θ</th>
                <th className="num">Put Δ</th>
                <th className="num">Put IV</th>
                <th className="num">Put LTP ₹</th>
                <th className="num">Put OI</th>
                <th className="num">Net GEX ₹</th>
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
                  <tr
                    key={r.strike}
                    style={
                      isAtm
                        ? {
                            background: 'rgba(56, 189, 248, 0.06)',
                          }
                        : undefined
                    }
                  >
                    <td className="num">
                      <span
                        className="inline-block px-1.5 py-0.5 rounded"
                        style={{
                          background: `linear-gradient(90deg, transparent ${100 - callOiPct}%, rgba(16,185,129,0.16) ${100 - callOiPct}%)`,
                        }}
                      >
                        {groupIndianInteger(r.call_oi)}
                        {isCallWall ? ' · WALL' : ''}
                      </span>
                    </td>
                    <td className="num text-[#A1A1AA]">{formatE4(r.call_price)}</td>
                    <td className="num">{(r.call_greeks.iv_bps / 100).toFixed(2)}%</td>
                    <td className="num text-[#34D399]">
                      {(r.call_greeks.delta_e4 / 10000).toFixed(3)}
                    </td>
                    <td className="num font-semibold !text-[#F4F4F5]">
                      {formatE4(r.strike)}
                      {isAtm ? ' ★' : ''}
                    </td>
                    <td className="num">{groupIndianInteger(r.call_greeks.gamma_e6)}</td>
                    <td className="num text-[#A1A1AA]">
                      {(r.call_greeks.theta_e4 / 10000).toFixed(2)}
                    </td>
                    <td className="num text-[#F87171]">
                      {(r.put_greeks.delta_e4 / 10000).toFixed(3)}
                    </td>
                    <td className="num">{(r.put_greeks.iv_bps / 100).toFixed(2)}%</td>
                    <td className="num text-[#A1A1AA]">{formatE4(r.put_price)}</td>
                    <td className="num">
                      <span
                        className="inline-block px-1.5 py-0.5 rounded"
                        style={{
                          background: `linear-gradient(90deg, rgba(239,68,68,0.16) ${putOiPct}%, transparent ${putOiPct}%)`,
                        }}
                      >
                        {groupIndianInteger(r.put_oi)}
                        {isPutWall ? ' · WALL' : ''}
                      </span>
                    </td>
                    <td
                      className={`num font-medium ${
                        r.net_gex_inr >= 0 ? '!text-[#34D399]' : '!text-[#F87171]'
                      }`}
                    >
                      {formatInrSymbol(r.net_gex_inr, true)}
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
