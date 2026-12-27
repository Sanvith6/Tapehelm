// 100% local, zero-CDN, pure HTML5 Canvas PNG exporter for Tab 4 Tradebook Autopsy Proof Card.

import type { AuditReport } from '../types';
import { buildProofCardData, computeAuditChart } from './formatCore.js';

export const PROOF_CARD_WIDTH = 1200;
export const PROOF_CARD_HEIGHT = 630;

/**
 * Renders a publication-ready 1200x630 Obsidian Dark proof card directly onto an HTML5 Canvas.
 * Never makes any network request or loads external fonts/images.
 */
export function renderProofCardToCanvas(
  canvas: HTMLCanvasElement,
  audit: AuditReport,
  brokerLabel: string,
  maskRupees: boolean,
): boolean {
  const data = buildProofCardData(audit, brokerLabel, maskRupees);
  if (!data) return false;

  canvas.width = PROOF_CARD_WIDTH;
  canvas.height = PROOF_CARD_HEIGHT;
  const ctx = canvas.getContext('2d');
  if (!ctx) return false;

  // Obsidian Dark background + hairline frame
  ctx.fillStyle = '#09090B';
  ctx.fillRect(0, 0, PROOF_CARD_WIDTH, PROOF_CARD_HEIGHT);
  ctx.strokeStyle = '#27272A';
  ctx.lineWidth = 2;
  ctx.strokeRect(24, 24, PROOF_CARD_WIDTH - 48, PROOF_CARD_HEIGHT - 48);

  // Header bar
  ctx.fillStyle = '#FAFAFA';
  ctx.font = '700 22px system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif';
  ctx.fillText(data.title, 60, 82);

  // Broker pill
  ctx.font = '600 15px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  const brokerW = Math.max(90, ctx.measureText(data.broker).width + 28);
  ctx.fillStyle = '#18181B';
  ctx.fillRect(PROOF_CARD_WIDTH - 60 - brokerW, 56, brokerW, 34);
  ctx.strokeStyle = '#3F3F46';
  ctx.lineWidth = 1;
  ctx.strokeRect(PROOF_CARD_WIDTH - 60 - brokerW, 56, brokerW, 34);
  ctx.fillStyle = '#E4E4E7';
  ctx.fillText(data.broker, PROOF_CARD_WIDTH - 60 - brokerW + 14, 79);

  // Divider line
  ctx.strokeStyle = '#27272A';
  ctx.beginPath();
  ctx.moveTo(60, 110);
  ctx.lineTo(PROOF_CARD_WIDTH - 60, 110);
  ctx.stroke();

  // 4 Hero KPI cards
  const cards = [
    {
      label: data.masked ? 'NET P&L (MASKED)' : 'NET REALIZED P&L',
      value: data.netValue,
      color: data.netPositive ? '#10B981' : '#EF4444',
    },
    {
      label: 'STATUTORY FEE DRAG',
      value: data.feeValue,
      color: '#FAFAFA',
    },
    {
      label: 'WIN RATE & PROFIT FACTOR',
      value: data.winRateValue,
      color: '#FAFAFA',
    },
    {
      label: 'BEHAVIORAL TILT',
      value: data.tiltValue,
      color: '#F59E0B',
    },
  ];

  const cardGap = 18;
  const cardW = (PROOF_CARD_WIDTH - 120 - cardGap * 3) / 4;
  cards.forEach((c, idx) => {
    const x = 60 + idx * (cardW + cardGap);
    const y = 136;
    const h = 114;
    ctx.fillStyle = '#111114';
    ctx.fillRect(x, y, cardW, h);
    ctx.strokeStyle = '#27272A';
    ctx.lineWidth = 1;
    ctx.strokeRect(x, y, cardW, h);

    ctx.fillStyle = '#A1A1AA';
    ctx.font = '600 12px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
    ctx.fillText(c.label, x + 18, y + 32);

    ctx.fillStyle = c.color;
    ctx.font = '700 21px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
    ctx.fillText(c.value, x + 18, y + 76, cardW - 32);
  });

  // Top Counterfactual Rule Saving banner
  ctx.fillStyle = 'rgba(16, 185, 129, 0.12)';
  ctx.fillRect(60, 272, PROOF_CARD_WIDTH - 120, 56);
  ctx.strokeStyle = 'rgba(16, 185, 129, 0.45)';
  ctx.strokeRect(60, 272, PROOF_CARD_WIDTH - 120, 56);
  ctx.fillStyle = '#10B981';
  ctx.font = '700 20px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  ctx.fillText(data.topRuleText, 84, 307);

  // Mini Counterfactual Equity Curve (Actual crimson vs Simulated emerald)
  const plotX = 60;
  const plotY = 352;
  const plotW = PROOF_CARD_WIDTH - 120;
  const plotH = 186;
  ctx.fillStyle = '#111114';
  ctx.fillRect(plotX, plotY, plotW, plotH);
  ctx.strokeStyle = '#27272A';
  ctx.strokeRect(plotX, plotY, plotW, plotH);

  ctx.font = '600 12px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  ctx.fillStyle = '#EF4444';
  ctx.fillText('— ACTUAL', plotX + 20, plotY + 26);
  ctx.fillStyle = '#10B981';
  ctx.fillText('— SIMULATED (DAILY LOSS CAP)', plotX + 116, plotY + 26);

  const chart = computeAuditChart(
    audit.round_trips ?? [],
    audit.max_daily_loss_paise ?? 300_000,
    plotW - 60,
    plotH - 48,
  );
  if (chart && chart.points.length > 1) {
    const ox = plotX + 20;
    const oy = plotY + 38;
    // Zero reference line
    ctx.strokeStyle = '#3F3F46';
    ctx.lineWidth = 1;
    ctx.setLineDash([4, 4]);
    ctx.beginPath();
    ctx.moveTo(ox + chart.padLeft, oy + chart.zeroY);
    ctx.lineTo(ox + chart.plotRight, oy + chart.zeroY);
    ctx.stroke();
    ctx.setLineDash([]);

    // Actual curve (crimson)
    ctx.strokeStyle = '#EF4444';
    ctx.lineWidth = 3;
    ctx.beginPath();
    chart.points.forEach((pt, idx) => {
      if (idx === 0) ctx.moveTo(ox + pt.x, oy + pt.actualY);
      else ctx.lineTo(ox + pt.x, oy + pt.actualY);
    });
    ctx.stroke();

    // Capped curve (emerald)
    ctx.strokeStyle = '#10B981';
    ctx.lineWidth = 3;
    ctx.beginPath();
    chart.points.forEach((pt, idx) => {
      if (idx === 0) ctx.moveTo(ox + pt.x, oy + pt.cappedY);
      else ctx.lineTo(ox + pt.x, oy + pt.cappedY);
    });
    ctx.stroke();
  }

  // Footer
  ctx.fillStyle = '#A1A1AA';
  ctx.font = '500 14px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  ctx.fillText(data.footer, 60, PROOF_CARD_HEIGHT - 48);
  const metaText = `${data.fills} fills · ${data.roundTrips} round-trips`;
  const metaW = ctx.measureText(metaText).width;
  ctx.fillText(metaText, PROOF_CARD_WIDTH - 60 - metaW, PROOF_CARD_HEIGHT - 48);

  return true;
}

/** Triggers a pure client-side PNG file download (`tapehelm-autopsy-card.png`). */
export function downloadProofCardPng(canvas: HTMLCanvasElement, filename = 'tapehelm-autopsy-card.png'): void {
  const url = canvas.toDataURL('image/png');
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  document.body.removeChild(link);
}
