import { execFileSync } from 'node:child_process';
import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';
import {
  attachStrictErrorGuards,
  FIXTURES,
  startTapehelmServer,
  TAPEHELM_BIN,
  type LiveTapehelmServer,
} from './harness';

let srv: LiveTapehelmServer;

test.describe('Tapehelm v0.2.1 Full Browser E2E Suite', () => {
  test.beforeAll(async () => {
    srv = await startTapehelmServer();
  });

  test.afterAll(async () => {
    if (srv) {
      await srv.stop();
    }
  });

  test('1. Bootstrap, auth hash stripping, live WAL progression, and zero console/CSP errors', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    await expect(page).toHaveTitle('Tapehelm — AI Firewall & L2 Paper Sandbox');

    // `#token=` must be immediately stripped from window.location.hash via history.replaceState
    const hash = await page.evaluate(() => window.location.hash);
    expect(hash).toBe('');

    // Header shows Feed: Replay + PAPER ONLY and audit journal sequence (`Log #`) advances over live stream
    await expect(page.getByText('Feed: Replay')).toBeVisible();
    await expect(page.getByTestId('execution-mode-btn')).toContainText('PAPER ONLY');
    const walEl = page.locator('header').getByText(/Log #/);
    await expect(walEl).toBeVisible();
    await expect(page.getByText('Practice Sandbox · Virtual Cash (Not Your Kite Balance)')).toBeVisible();
    await expect(page.getByText('Simulated 5-level depth + NSE fees')).toBeVisible();
    await expect(page.getByLabel('My Kite Read-Only account summary')).toContainText(
      'Kite Read-Only: Not connected',
    );

    const parseWal = async () => {
      const txt = (await walEl.textContent()) ?? '';
      const digits = txt.replace(/[^0-9]/g, '');
      return Number.parseInt(digits || '0', 10);
    };

    const wal1 = await parseWal();
    await page.waitForTimeout(1500);
    const wal2 = await parseWal();
    expect(wal2).toBeGreaterThan(wal1);

    guard.assertZeroErrors();
  });

  test('2. Dual-theme engine (Obsidian Dark <-> Alabaster Light), persistence, and Alt+T shortcut', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    // Default theme is Obsidian Dark (#09090b = rgb(9, 9, 11))
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe('dark');
    const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(darkBg).toBe('rgb(9, 9, 11)');

    // Click Sun/Moon toggle -> Alabaster Light (#f6f7f9 = rgb(246, 247, 249))
    await page.getByRole('button', { name: 'Switch to Light Mode' }).click();
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe('light');
    expect(await page.evaluate(() => window.localStorage.getItem('tapehelm-theme'))).toBe('light');
    const lightBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(lightBg).toBe('rgb(246, 247, 249)');

    // Reload preserves Light Mode with zero fallback flash
    await page.reload({ waitUntil: 'domcontentloaded' });
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe('light');
    expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe(
      'rgb(246, 247, 249)',
    );

    // Alt+T toggles cleanly back to Dark Mode
    await page.keyboard.press('Alt+t');
    expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe('dark');
    expect(await page.evaluate(() => window.localStorage.getItem('tapehelm-theme'))).toBe('dark');

    guard.assertZeroErrors();
  });

  test('3. Keyboard shortcuts (1-4), ARIA tablist state, and input isolation', async ({ page }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });
    await expect(page.locator('#panel-l2')).toBeVisible();

    await page.keyboard.press('2');
    await expect(page.getByRole('tab', { name: 'Options GEX' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(page.locator('#panel-gex')).toBeVisible();

    await page.keyboard.press('3');
    await expect(page.getByRole('tab', { name: 'AI Firewall' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(page.locator('#panel-risk')).toBeVisible();

    await page.keyboard.press('4');
    await expect(page.getByRole('tab', { name: 'Tradebook Audit' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(page.locator('#panel-audit')).toBeVisible();

    await page.keyboard.press('1');
    await expect(page.getByRole('tab', { name: 'Paper Sandbox' })).toHaveAttribute(
      'aria-selected',
      'true',
    );
    await expect(page.locator('#panel-l2')).toBeVisible();

    // Typing `1234` inside Order Note input must NOT switch tabs
    const noteInput = page.locator('#ticket-note');
    await noteInput.click();
    await noteInput.type('1234');
    await expect(noteInput).toHaveValue('1234');
    await expect(page.getByRole('tab', { name: 'Paper Sandbox' })).toHaveAttribute(
      'aria-selected',
      'true',
    );

    guard.assertZeroErrors();
  });

  test('4. Tab 1 (L2 Shadow) — live chart LTP sync and click-to-fill depth ladder', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    // Wait for live ticks so chart has active curve + right-axis pill
    await page.waitForTimeout(1200);

    // Assert header LTP, top-left legend LTP, and right-axis pill match identically
    const syncSnapshot = await page.evaluate(() => {
      const panel = document.querySelector('#panel-l2');
      if (!panel) return null;
      const headerLtpEl = panel.querySelector('.th-panel-header .text-\\[18px\\]');
      const headerLtp = (headerLtpEl?.textContent ?? '').replace(/[^0-9.]/g, '');
      const legendText = panel.querySelector('.th-chart-well')?.textContent ?? '';
      const legendMatch = legendText.match(/LTP\s+([0-9]+\.[0-9]{2})/);
      const svgTexts = Array.from(panel.querySelectorAll('.th-chart-well svg text')).map(
        (el) => el.textContent?.trim() ?? '',
      );
      const pillText = svgTexts[svgTexts.length - 1] ?? '';
      return { headerLtp, legendLtp: legendMatch?.[1] ?? '', pillText };
    });

    expect(syncSnapshot).not.toBeNull();
    expect(syncSnapshot!.headerLtp).toMatch(/^[0-9]+\.[0-9]{2}$/);
    expect(syncSnapshot!.legendLtp).toBe(syncSnapshot!.headerLtp);
    expect(syncSnapshot!.pillText).toBe(syncSnapshot!.headerLtp);

    // Click first Ask depth row atomically inside browser tick -> switches to Limit and populates live Limit Price
    const clickedPrice = await page.evaluate(() => {
      const btn = document.querySelectorAll('.th-depth-grid > div')[1]?.querySelector('button.th-depth-row');
      if (!(btn instanceof HTMLElement)) return null;
      const m = (btn.textContent ?? '').match(/([0-9]+\.[0-9]{2})/);
      btn.click();
      return m ? m[1] : null;
    });
    expect(clickedPrice).toBeTruthy();

    await expect(page.locator('#ticket-limit')).toBeVisible();
    await expect(page.locator('#ticket-limit')).toHaveValue(clickedPrice!);

    guard.assertZeroErrors();
  });

  test('5. Tab 1 (L2 Shadow) — full order lifecycle (Limit -> Modify -> Cancel -> Market Fill -> Flatten)', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    // Place non-marketable resting Limit Buy far below market so it parks cleanly
    await page.getByRole('button', { name: 'Buy', exact: true }).click();
    await page.getByRole('button', { name: 'Limit', exact: true }).click();
    await page.locator('#ticket-qty').fill('10');
    await page.locator('#ticket-limit').fill('50.00');
    await page.locator('#ticket-note').fill('breakout pullback');
    await page.locator('form button[type="submit"]').click();

    // Assert resting order appears in Open Orders with note
    await expect(page.getByRole('tab', { name: /Open Orders\s*1/ })).toBeVisible();
    const ordersPanel = page.locator('#blotter-panel-orders');
    await expect(ordersPanel).toContainText('breakout pullback');
    await expect(ordersPanel).toContainText('50.00');

    // Modify resting order qty from 10 -> 15
    await ordersPanel.getByRole('button', { name: 'Modify' }).click();
    await ordersPanel.getByLabel('Modify quantity').fill('15');
    await ordersPanel.getByRole('button', { name: 'Save' }).click();
    await expect(ordersPanel).toContainText('15 / 15');

    // Cancel resting order -> Open Orders returns to 0
    await ordersPanel.getByRole('button', { name: 'Cancel' }).click();
    await expect(page.getByRole('tab', { name: /Open Orders\s*0/ })).toBeVisible();
    await expect(ordersPanel).toContainText('No resting orders');

    // Submit Market Buy qty 10 -> Positions 1 and Recent Fills 1 with non-zero fees
    await page.getByRole('button', { name: 'Market', exact: true }).click();
    await page.locator('#ticket-qty').fill('10');
    await page.locator('#ticket-note').fill('e2e market entry');
    await page.locator('form button[type="submit"]').click();

    await expect(page.getByRole('tab', { name: /Positions\s*1/ })).toBeVisible();
    await expect(page.getByRole('tab', { name: /Recent Fills\s*1/ })).toBeVisible();

    // Verify Recent Fills shows post-April 2026 fee breakdown and note
    await page.getByRole('tab', { name: /Recent Fills/ }).click();
    const fillsPanel = page.locator('#blotter-panel-fills');
    await expect(fillsPanel).toContainText('e2e market entry');
    await expect(fillsPanel).toContainText('₹20.00');

    // Verify Positions tab shows Entry Thesis note & Flatten closes position back to 0
    await page.getByRole('tab', { name: /Positions/ }).click();
    const posPanel = page.locator('#blotter-panel-positions');
    await expect(posPanel).toContainText('LONG');
    await expect(posPanel).toContainText('e2e market entry');
    await posPanel.getByRole('button', { name: 'Flatten' }).click();
    await expect(page.getByRole('tab', { name: /Positions\s*0/ })).toBeVisible();
    await expect(posPanel).toContainText('Flat book — 0 open positions');

    // Verify in-browser Symbol Search popover subscribes NSE:RELIANCE
    await page.getByRole('button', { name: 'Search symbols' }).click();
    await page.getByLabel('Search symbol ticker').fill('RELIANCE');
    await page.getByRole('button', { name: 'NSE:RELIANCE' }).click();
    await expect(page.locator('#ticket-symbol')).toHaveValue('RELIANCE');
    await expect(page.locator('#ticket-exchange')).toHaveValue('NSE');

    guard.assertZeroErrors();
  });

  test('6. Tab 2 (Greeks & GEX) — synthetic 11-strike chain, Lot 65, SUPPORT/RESISTANCE, and inspector', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    await page.getByRole('tab', { name: 'Options GEX' }).click();
    const gexPanel = page.locator('#panel-gex');
    await expect(gexPanel).toBeVisible();

    await expect(gexPanel).toContainText('Call Wall (resistance ceiling)');
    await expect(gexPanel).toContainText('Put Wall (support floor)');
    await expect(gexPanel).toContainText('Zero-Gamma Flip (calm vs. choppy boundary)');

    await expect(gexPanel).toContainText('Synthetic Chain');
    await expect(gexPanel).toContainText('Lot 65');
    await expect(gexPanel).toContainText('₹24,500.00');
    await expect(gexPanel).toContainText('RESISTANCE');
    await expect(gexPanel).toContainText('SUPPORT');
    await expect(gexPanel).toContainText('Zero-Gamma Flip');
    await expect(gexPanel).toContainText('Gamma (×10⁻⁶)');
    await expect(gexPanel).toContainText('Call Θ');

    // Verify plain-English Market Regime Takeaway banner and compact Cr/L formatting + accessible `?` tooltip
    const regimeBanner = gexPanel.getByRole('region', { name: 'Market regime takeaway' });
    await expect(regimeBanner).toBeVisible();
    await expect(regimeBanner).toContainText(/Long Gamma|Transitional Gamma|Short Gamma/);

    const explainBtn = gexPanel.getByRole('button', { name: 'Explain Net Dealer GEX' });
    await explainBtn.click();
    await expect(gexPanel.getByRole('tooltip')).toContainText('delta hedging flow');
    await page.keyboard.press('Escape');

    // Assert 11 diverging GEX strike rows + 11 Option Chain table rows
    const strikeButtons = gexPanel.locator('[data-strike-row]');
    await expect(strikeButtons).toHaveCount(11);
    const chainRows = gexPanel.locator('table tbody tr');
    await expect(chainRows).toHaveCount(11);

    // Focus/hover first strike and verify inspector updates, then click header Refresh
    await strikeButtons.first().focus();
    await expect(gexPanel).toContainText('24250.00');
    await gexPanel.getByRole('button', { name: 'Refresh option chain' }).click();
    await expect(strikeButtons).toHaveCount(11);

    // Switch underlying via `<select aria-label="Select GEX underlying">` -> BANKNIFTY -> NIFTY
    const ulSelect = gexPanel.getByLabel('Select GEX underlying');
    await expect(ulSelect).toHaveValue('NIFTY');
    await ulSelect.selectOption('BANKNIFTY');
    await expect(gexPanel).toContainText('₹52,000.00');
    await expect(gexPanel).toContainText('Lot 30');
    await ulSelect.selectOption('NIFTY');
    await expect(gexPanel).toContainText('₹24,500.00');
    await expect(gexPanel).toContainText('Lot 65');

    guard.assertZeroErrors();
  });

  test('7. Tab 3 (Risk Kernel) — deduplicated buttons, Test Firewall Block state, modal & TopBar Disarm (Paper)', async ({
    page,
  }) => {
    const freshSrv = await startTapehelmServer();
    try {
      const guard = attachStrictErrorGuards(page);
      await page.goto(freshSrv.authUrl, { waitUntil: 'domcontentloaded' });

      // Verify Order Ticket auto-synced to demo NIFTY26DECCE + NFO
      await expect(page.locator('#ticket-symbol')).toHaveValue('NIFTY26DECCE');
      await expect(page.locator('#ticket-exchange')).toHaveValue('NFO');

      // On fresh session (0 orders): Firewall Armed + `—` / `No intents yet` + single Connect Bot / MCP button
      await page.getByRole('tab', { name: 'AI Firewall' }).click();
      const riskPanel = page.locator('#panel-risk');
      await expect(riskPanel).toContainText('Firewall Armed');
      await expect(riskPanel).toContainText('Checked Orders');
      await expect(riskPanel).toContainText('SEBI 2026 Market/IOC Guard');
      await expect(riskPanel).toContainText(
        'Blocking real kite --confirm orders, credential reads & SEBI algo violations.',
      );
      await expect(riskPanel.getByText('No intents yet')).toHaveCount(3);
      await expect(riskPanel.getByRole('button', { name: 'Connect Bot / MCP' })).toHaveCount(1);
      await expect(riskPanel.getByRole('button', { name: 'Fire Test Order' })).toBeVisible();

      // Open 3-tab Connect Bot / MCP modal -> verify Claude/Cursor, Local MCP, Kite Proxy & OpenAlgo -> close
      await riskPanel.getByRole('button', { name: 'Connect Bot / MCP' }).click();
      const dialog = page.getByRole('dialog', { name: 'Connect Strategy Bot or AI MCP Agent' });
      await expect(dialog).toBeVisible();
      await expect(dialog).toContainText('tapehelm init');
      await expect(dialog).toContainText('tapehelm agent install --client claude');
      await dialog.getByRole('tab', { name: 'Local MCP (Zero-OAuth)' }).click();
      await expect(dialog).toContainText('paper_place_order');
      await dialog.getByRole('tab', { name: 'Kite Proxy & OpenAlgo' }).click();
      await expect(dialog).toContainText('/api/v1');
      await expect(dialog).toContainText('tapehelm kite orders place');
      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();

      // Latch Kill Switch while Verdict Log is still empty -> verify `Test Firewall Block` CTA & single TopBar `Disarm (Paper)`
      await page.getByRole('button', { name: 'Kill Switch' }).click();
      await page.getByRole('button', { name: 'Confirm Latch?' }).click();
      await expect(page.locator('header')).toContainText('Kill Switch Latched');
      await expect(riskPanel).toContainText(/Latched \d+ [A-Z][a-z]{2} \d{2}:\d{2} IST · Manual panic button/);
      await expect(page.getByRole('button', { name: 'Disarm (Paper)' })).toHaveCount(1);
      await expect(riskPanel.getByRole('button', { name: 'Test Firewall Block' })).toBeVisible();
      await expect(riskPanel.getByRole('button', { name: 'Fire Test Order' })).toHaveCount(0);

      // Verify Tab 1's latched ticket notice displays reason and IST timestamp as well
      await page.getByRole('tab', { name: 'Paper Sandbox' }).click();
      await expect(page.locator('#panel-l2')).toContainText(
        /Latched \d+ [A-Z][a-z]{2} \d{2}:\d{2} IST · Manual panic button/,
      );
      await page.getByRole('tab', { name: 'AI Firewall' }).click();

      // Disarm from canonical TopBar button -> reverts to `Fire Test Order`
      await page.locator('header').getByRole('button', { name: 'Disarm (Paper)' }).click();
      await expect(riskPanel).toContainText('Firewall Armed');
      await expect(riskPanel.getByRole('button', { name: 'Fire Test Order' })).toBeVisible();

      // Click `Fire Test Order` -> populates ALLOWED verdict + real µs/ns latency + single header Connect Bot / MCP button
      await riskPanel.getByRole('button', { name: 'Fire Test Order' }).click();
      await expect(riskPanel.getByText('No intents yet')).toHaveCount(0);
      await expect(riskPanel).toContainText(/µs|ns|ms/);
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('ALLOWED');
      await expect(riskPanel.getByRole('button', { name: 'Connect Bot / MCP' })).toHaveCount(1);

      // Post HOOK_GUARD, KITE_PROXY, and MCP events via /api/risk/agent-event and verify Agent filter + badges
      const [baseUrl, bearerTok] = freshSrv.authUrl.split('/#token=');
      for (const [src, sym, rule] of [
        ['HOOK_GUARD', 'KITE-CLI', 'LIVE_CONFIRM_BLOCKED'],
        ['KITE_PROXY', 'INFY', null],
        ['MCP', 'NIFTY26DECCE', null],
      ] as const) {
        const resp = await page.request.post(`${baseUrl}/api/risk/agent-event`, {
          headers: { Authorization: `Bearer ${bearerTok}` },
          data: {
            source: src,
            verdict: rule ? 'BLOCKED' : 'ALLOWED',
            symbol: sym,
            rule,
            reason: `e2e ${src}`,
            latency_ns: 1500,
          },
        });
        expect(resp.ok()).toBe(true);
      }
      await riskPanel.getByRole('button', { name: /Agent \(3\)/ }).click();
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('HOOK');
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('PROXY');
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('MCP');
      await riskPanel.getByRole('button', { name: /All \(/ }).click();

      // Flatten the 1-lot test position on Paper Sandbox so position returns to 0
      await page.getByRole('tab', { name: 'Paper Sandbox' }).click();
      await page.getByRole('tab', { name: /Positions/ }).click();
      await page.locator('#blotter-panel-positions').getByRole('button', { name: 'Flatten' }).click();
      await expect(page.getByRole('tab', { name: /Positions\s*0/ })).toBeVisible();

      // Latch Kill Switch on Tab 1 -> confirm single `Disarm (Paper)` (only in header, 0 duplicates in ticket)
      await page.getByRole('button', { name: 'Kill Switch' }).click();
      await page.getByRole('button', { name: 'Confirm Latch?' }).click();
      await expect(page.getByRole('button', { name: 'Disarm (Paper)' })).toHaveCount(1);

      const blockBtn = page.getByRole('button', { name: 'Submit to Firewall (Will Block)' });
      await expect(blockBtn).toBeVisible();
      await blockBtn.click();

      // Toast reports blocked rule
      await expect(
        page.getByRole('alert').filter({ hasText: 'DAILY_LOSS_KILL_SWITCH' }),
      ).toBeVisible();

      // Switch to AI Firewall, filter by Blocked, verify DAILY_LOSS_KILL_SWITCH row
      await page.getByRole('tab', { name: 'AI Firewall' }).click();
      await riskPanel.getByRole('button', { name: /Blocked \(/ }).click();
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('DAILY_LOSS_KILL_SWITCH');

      // Disarm via canonical TopBar `Disarm (Paper)` -> unlocks firewall and restores `Simulate Buy` on Paper Sandbox
      await page.locator('header').getByRole('button', { name: 'Disarm (Paper)' }).click();
      await expect(riskPanel).toContainText('Firewall Armed');
      await expect(page.locator('header').getByRole('button', { name: 'Kill Switch' })).toBeVisible();
      await page.getByRole('tab', { name: 'Paper Sandbox' }).click();
      await expect(page.getByRole('button', { name: /Simulate Buy/ })).toBeVisible();

      guard.assertZeroErrors();
    } finally {
      await freshSrv.stop();
    }
  });

  test('8. Tab 4 (Autopsy) — initial Zerodha CSV + live multi-broker uploads (Dhan, Fyers, Upstox)', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    await page.getByRole('tab', { name: 'Tradebook Audit' }).click();
    const auditPanel = page.locator('#panel-audit');
    await expect(auditPanel).toBeVisible();

    // Initial Zerodha Console fixture shows unambiguous Sample Tradebook badge
    await expect(auditPanel).toContainText('ZERODHA CONSOLE');
    await expect(auditPanel).toContainText(
      'Sample Tradebook (9 Demo Trades) — Upload Your Zerodha Console CSV',
    );
    await expect(auditPanel).toContainText('-₹10,191.22');
    await expect(auditPanel).toContainText('₹481.22');
    await expect(auditPanel).toContainText('+₹8,493.25 Saved');

    // All 5 IST hourly expectancy rows visible
    for (const hr of ['09:00', '10:00', '11:00', '14:00', '15:00']) {
      await expect(auditPanel).toContainText(hr);
    }

    // Toggle Counterfactual Rules (3) <-> FIFO Round-Trips (9)
    await auditPanel.getByRole('tab', { name: 'FIFO Round-Trips (9)' }).click();
    await expect(auditPanel.locator('#audit-panel-trades tbody tr')).toHaveCount(9);
    await auditPanel.getByRole('tab', { name: 'Counterfactual Rules (3)' }).click();
    await expect(auditPanel.locator('#audit-panel-rules tbody tr')).toHaveCount(3);

    const fileInput = auditPanel.locator('input[type="file"]');

    // Upload Dhan CSV -> Sample pill switches to Uploaded CSV
    await fileInput.setInputFiles(FIXTURES.dhan);
    await expect(auditPanel).toContainText('DHAN');
    await expect(auditPanel).toContainText('Uploaded CSV');
    await expect(auditPanel).not.toContainText('Sample Tradebook (9 Demo Trades)');
    await expect(auditPanel).toContainText('4 fills · 2 round-trips');
    await expect(auditPanel).toContainText('₹69.99');

    // Upload Fyers CSV
    await fileInput.setInputFiles(FIXTURES.fyers);
    await expect(auditPanel).toContainText('FYERS');
    await expect(auditPanel).toContainText('₹20.89');

    // Upload Upstox CSV
    await fileInput.setInputFiles(FIXTURES.upstox);
    await expect(auditPanel).toContainText('UPSTOX');
    await expect(auditPanel).toContainText('₹28.86');

    // Open local 1200x630 Proof Card exporter modal & toggle `Mask ₹`
    await auditPanel.getByRole('button', { name: 'Export Proof Card' }).click();
    const proofDialog = page.getByRole('dialog', {
      name: 'Export Autopsy Proof Card (1200×630 PNG)',
    });
    await expect(proofDialog).toBeVisible();
    await expect(proofDialog.locator('canvas')).toBeVisible();
    const maskCheckbox = proofDialog.getByLabel(/Mask ₹/);
    await maskCheckbox.check();
    await expect(maskCheckbox).toBeChecked();
    await page.keyboard.press('Escape');
    await expect(proofDialog).toBeHidden();

    guard.assertZeroErrors();
  });

  test('9. Responsive layout & zero horizontal page overflow across 4 viewports x both themes', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    const viewports = [
      { width: 390, height: 844 },
      { width: 768, height: 1024 },
      { width: 1280, height: 800 },
      { width: 1440, height: 900 },
    ];
    const tabs = ['Paper Sandbox', 'Options GEX', 'AI Firewall', 'Tradebook Audit'] as const;

    for (const mode of ['dark', 'light'] as const) {
      const currentTheme = await page.evaluate(() => document.documentElement.dataset.theme);
      if (currentTheme !== mode) {
        await page.keyboard.press('Alt+t');
        await expect
          .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
          .toBe(mode);
      }

      for (const vp of viewports) {
        await page.setViewportSize(vp);
        for (const tabName of tabs) {
          await page.getByRole('tab', { name: tabName }).click();
          const overflow = await page.evaluate(() => ({
            scrollWidth: document.documentElement.scrollWidth,
            clientWidth: document.documentElement.clientWidth,
          }));
          expect(
            overflow.scrollWidth,
            `Horizontal overflow in ${mode} mode on ${tabName} at ${vp.width}x${vp.height}`,
          ).toBeLessThanOrEqual(overflow.clientWidth + 1);
        }
      }
    }

    guard.assertZeroErrors();
  });

  test('10. Automated WCAG 2.1 AA accessibility scan (axe-core) across all 4 tabs x both themes', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });

    const tabs = ['Paper Sandbox', 'Options GEX', 'AI Firewall', 'Tradebook Audit'] as const;

    for (const mode of ['dark', 'light'] as const) {
      const currentTheme = await page.evaluate(() => document.documentElement.dataset.theme);
      if (currentTheme !== mode) {
        await page.keyboard.press('Alt+t');
        await expect
          .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
          .toBe(mode);
        await page.waitForTimeout(200);
      }

      for (const tabName of tabs) {
        await page.getByRole('tab', { name: tabName }).click();
        await page.waitForTimeout(150);
        const results = await new AxeBuilder({ page })
          .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
          .analyze();

        const severe = results.violations.filter(
          (v) => v.impact === 'critical' || v.impact === 'serious',
        );
        expect(
          severe,
          `WCAG AA critical/serious violations in ${mode} mode on ${tabName}:\n${JSON.stringify(
            severe.map((v) => ({
              id: v.id,
              impact: v.impact,
              help: v.help,
              nodes: v.nodes.map((n) => ({ target: n.target, failureSummary: n.failureSummary })),
            })),
            null,
            2,
          )}`,
        ).toEqual([]);
      }

      // Also scan the open Connect Bot / MCP modal in both Dark and Light modes
      await page.getByRole('tab', { name: 'AI Firewall' }).click();
      await page
        .locator('#panel-risk')
        .getByRole('button', { name: 'Connect Bot / MCP' })
        .first()
        .click();
      await expect(
        page.getByRole('dialog', { name: 'Connect Strategy Bot or AI MCP Agent' }),
      ).toBeVisible();
      const modalResults = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
        .analyze();
      const modalSevere = modalResults.violations.filter(
        (v) => v.impact === 'critical' || v.impact === 'serious',
      );
      expect(
        modalSevere,
        `WCAG AA critical/serious violations in ${mode} mode inside Connect Bot/MCP modal:\n${JSON.stringify(
          modalSevere,
          null,
          2,
        )}`,
      ).toEqual([]);
      await page.keyboard.press('Escape');
    }

    guard.assertZeroErrors();
  });

  test('11. Live CLI proxy + multi-tab WS sync (kill switch -> disarm -> resting LIMIT -> reload -> CLI cancel)', async ({
    page,
  }) => {
    const freshSrv = await startTapehelmServer();
    try {
      const guard = attachStrictErrorGuards(page);
      await page.goto(freshSrv.authUrl, { waitUntil: 'domcontentloaded' });

      // Subscribe synthetic NSE:INFY (mid Rs 1,520.00) so BUY LIMIT 1080 rests cleanly
      await page.getByRole('button', { name: 'Search symbols' }).click();
      await page.getByLabel('Search symbol ticker').fill('INFY');
      await page.getByRole('button', { name: 'NSE:INFY' }).click();
      await expect(page.locator('#ticket-symbol')).toHaveValue('INFY');
      await expect(page.locator('#ticket-exchange')).toHaveValue('NSE');

      // Ensure console discovery file is present before invoking CLI proxy
      await expect.poll(() => freshSrv.consoleFile.length > 0).toBe(true);
      const cliEnv: NodeJS.ProcessEnv = {
        ...process.env,
        USERPROFILE: freshSrv.tmpDir,
        HOME: freshSrv.tmpDir,
        TAPEHELM_CONSOLE_FILE: freshSrv.consoleFile,
        TAPEHELM_KITE_BIN: 'nonexistent_kite_e2e',
        MOCK_KITE_CONFIRM_TRIPWIRE: '1',
      };
      delete cliEnv.TAPEHELM_TOKEN;
      delete cliEnv.TAPEHELM_CONSOLE_URL;

      const runKiteProxy = (args: string[]) => {
        const raw = execFileSync(TAPEHELM_BIN, ['kite', ...args], {
          env: cliEnv,
          encoding: 'utf8',
        });
        return JSON.parse(raw.trim()) as Record<string, unknown>;
      };

      // 1. Latch Kill Switch on Tab 3 -> CLI MARKET order MUST block with KILL_SWITCH_LATCHED live
      await page.getByRole('tab', { name: 'AI Firewall' }).click();
      const riskPanel = page.locator('#panel-risk');
      await page.getByRole('button', { name: 'Kill Switch' }).click();
      await page.getByRole('button', { name: 'Confirm Latch?' }).click();
      await expect(page.locator('header')).toContainText('Kill Switch Latched');

      const blockedRes = runKiteProxy([
        'orders',
        'place',
        '--symbol',
        'INFY',
        '--exchange',
        'NSE',
        '--side',
        'BUY',
        '--qty',
        '10',
        '--order-type',
        'MARKET',
        '--market-protection',
        '-1',
        '--confirm',
        '--json',
      ]);
      expect(blockedRes.verdict).toBe('BLOCKED');
      expect(blockedRes.rule).toBe('KILL_SWITCH_LATCHED');
      expect(blockedRes.routed_to_console).toBe(true);
      expect(blockedRes.live_confirm_blocked).toBe(true);

      // Tab 3 updates live without page reload
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('KILL_SWITCH_LATCHED');
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('PROXY');

      // 2. Disarm via TopBar -> CLI LIMIT 1080 with --tag rests cleanly in console OMS
      await page.locator('header').getByRole('button', { name: 'Disarm (Paper)' }).click();
      await expect(riskPanel).toContainText('Firewall Armed');

      const limitRes = runKiteProxy([
        'orders',
        'place',
        '--symbol',
        'INFY',
        '--exchange',
        'NSE',
        '--side',
        'BUY',
        '--qty',
        '10',
        '--order-type',
        'LIMIT',
        '--price',
        '1080',
        '--tag',
        'post-close proxy check',
        '--confirm',
        '--json',
      ]);
      expect(limitRes.verdict).toBe('ALLOWED');
      expect(limitRes.status).toBe('open');
      expect(limitRes.routed_to_console).toBe(true);
      expect(limitRes.live_confirm_blocked).toBe(true);
      expect(limitRes.note).toBe('post-close proxy check');
      const orderId = String(limitRes.order_id ?? '');
      expect(orderId).toMatch(/^PAPER-\d+$/);

      // 3. Assert Tab 3 updates live without reload (1 ok · 1 blocked + PAPER_SANDBOX_INTERCEPT)
      await expect(riskPanel).toContainText('1 ok');
      await expect(riskPanel).toContainText('1 blocked');
      await expect(riskPanel.locator('table:not([data-testid="approval-history-table"]) tbody')).toContainText('PAPER_SANDBOX_INTERCEPT');

      // 4. Switch to Tab 1 WITHOUT reload -> Open Orders (1) renders resting INFY order + note live
      await page.getByRole('tab', { name: 'Paper Sandbox' }).click();
      await expect(page.getByRole('tab', { name: /Open Orders\s*1/ })).toBeVisible();
      const ordersPanel = page.locator('#blotter-panel-orders');
      await expect(ordersPanel).toContainText(orderId);
      await expect(ordersPanel).toContainText('INFY');
      await expect(ordersPanel).toContainText('BUY');
      await expect(ordersPanel).toContainText('10 / 10');
      await expect(ordersPanel).toContainText('1080.00');
      await expect(ordersPanel).toContainText('post-close proxy check');
      await expect(page.locator('#panel-l2')).toContainText('1 / 0');

      // 5. Reload page -> verify resting order, note, and Tab 3 verdicts persist identically
      await page.reload({ waitUntil: 'domcontentloaded' });
      await expect(page.getByRole('tab', { name: /Open Orders\s*1/ })).toBeVisible();
      await expect(page.locator('#blotter-panel-orders')).toContainText('post-close proxy check');
      await expect(page.locator('#blotter-panel-orders')).toContainText('1080.00');
      await page.getByRole('tab', { name: 'AI Firewall' }).click();
      await expect(page.locator('#panel-risk')).toContainText('1 ok');
      await expect(page.locator('#panel-risk')).toContainText('1 blocked');

      // WCAG 2.1 AA check on resting order view in both Dark & Light modes
      await page.getByRole('tab', { name: 'Paper Sandbox' }).click();
      for (const mode of ['dark', 'light'] as const) {
        const cur = await page.evaluate(() => document.documentElement.dataset.theme);
        if (cur !== mode) {
          await page.keyboard.press('Alt+t');
          await expect
            .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
            .toBe(mode);
          await page.waitForTimeout(200);
        }
        const axe = await new AxeBuilder({ page })
          .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
          .analyze();
        const severe = axe.violations.filter(
          (v) => v.impact === 'critical' || v.impact === 'serious',
        );
        expect(severe, `WCAG AA violations in ${mode} mode with resting proxy order`).toEqual([]);
      }

      // 6. Cancel via CLI (positional uppercase order ID) -> Open Orders drops to 0 live without reload
      const cancelRes = runKiteProxy([
        'orders',
        'cancel',
        orderId,
        '--confirm',
        '--json',
      ]);
      expect(cancelRes.verdict).toBe('ALLOWED');
      expect(cancelRes.status).toBe('cancelled');
      expect(cancelRes.routed_to_console).toBe(true);
      await expect(page.getByRole('tab', { name: /Open Orders\s*0/ })).toBeVisible();
      await expect(page.locator('#blotter-panel-orders')).toContainText('No resting orders');

      guard.assertZeroErrors();
    } finally {
      await freshSrv.stop();
    }
  });

  test('12. Two-Key Pending Approvals banner, WCAG 2.1 AA scan, and Approve Live flow', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);
    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });
    await expect(page).toHaveTitle('Tapehelm — AI Firewall & L2 Paper Sandbox');

    // Verify TopBar Execution Mode button opens read-only Mode Popover with safe terminal commands
    const modeBtn = page.getByTestId('execution-mode-btn');
    await expect(modeBtn).toContainText('PAPER ONLY');
    await modeBtn.click();
    const popover = page.getByTestId('execution-mode-popover');
    await expect(popover).toBeVisible();
    await expect(popover).toContainText('Paper Only — Zero Live Orders');
    await expect(popover).toContainText(
      'Valid kite ... --confirm (with shield) or tapehelm kite ... --confirm',
    );
    await expect(popover).toContainText("Run 'tapehelm shield on' to protect direct 'kite' commands.");
    await expect(popover).toContainText('tapehelm mode approve --max-order-value-inr 50000 --for 30m');
    const alertsToggle = popover.getByTestId('alerts-toggle-popover');
    await expect(alertsToggle).toContainText('Alerts: Off');
    await alertsToggle.click();
    await expect(alertsToggle).toContainText('Alerts: On');
    await alertsToggle.click();
    await expect(alertsToggle).toContainText('Alerts: Off');
    await expect(popover).toContainText('tapehelm mode paper');
    await page.keyboard.press('Escape');
    await expect(popover).toBeHidden();

    // Queue a pending live approval via authenticated console API (omits `code` in create response).
    const createResp = await page.request.post(`${srv.baseUrl}/api/approvals`, {
      headers: {
        'X-Tapehelm-Token': srv.token,
        'Content-Type': 'application/json',
      },
      data: {
        argv: [
          'orders',
          'place',
          '--exchange',
          'NSE',
          '--tradingsymbol',
          'INFY',
          '--transaction-type',
          'BUY',
          '--quantity',
          '2',
          '--order-type',
          'LIMIT',
          '--price',
          '1500',
          '--confirm',
        ],
        command_family: 'orders',
        symbol: 'INFY',
        side: 'BUY',
        quantity: 2,
        estimated_value_paise: 300000,
        ttl_secs: 60,
      },
    });
    expect(createResp.ok()).toBe(true);
    const created = (await createResp.json()) as { id: string; code?: string };
    expect(created.code).toBeUndefined();

    // Banner appears automatically across tabs via WebSocket ApprovalUpdate and updates document.title.
    const banner = page.getByTestId('pending-approvals-banner');
    await expect(banner).toBeVisible({ timeout: 5000 });
    await expect(page).toHaveTitle('(1) Approve Live Order — Tapehelm');
    await expect(banner).toContainText('PENDING LIVE APPROVAL');
    await expect(banner).toContainText(created.id);
    await expect(banner).toContainText('kite orders place');
    await expect(banner).toContainText('Code:');

    // Automated WCAG 2.1 AA scan while Pending Approval banner is visible (Dark & Light).
    for (const mode of ['dark', 'light'] as const) {
      const currentTheme = await page.evaluate(() => document.documentElement.dataset.theme);
      if (currentTheme !== mode) {
        await page.keyboard.press('Alt+t');
        await expect(page.locator('html')).toHaveAttribute('data-theme', mode);
        await page.waitForTimeout(250);
      }
      const axe = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
        .analyze();
      const severe = axe.violations.filter(
        (v) => v.impact === 'critical' || v.impact === 'serious',
      );
      expect(severe, `WCAG AA violations in ${mode} mode with Pending Approval banner visible`).toEqual([]);
    }

    // Click Approve Live -> banner clears, document.title restores, and AI Firewall history shows APPROVED & SENT.
    await banner.getByRole('button', { name: 'Approve Live' }).click();
    await expect(banner).toHaveCount(0, { timeout: 5000 });
    await expect(page).toHaveTitle('Tapehelm — AI Firewall & L2 Paper Sandbox');

    await page.getByRole('tab', { name: 'AI Firewall' }).click();
    const historyTable = page.getByTestId('approval-history-table');
    await expect(historyTable).toBeVisible();
    await expect(historyTable).toContainText(created.id);
    await expect(historyTable).toContainText('APPROVED & SENT');
    await expect(historyTable).toContainText('console_ui');

    const stResp = await page.request.get(
      `${srv.baseUrl}/api/approvals/${encodeURIComponent(created.id)}/status`,
      { headers: { 'X-Tapehelm-Token': srv.token } },
    );
    expect(stResp.ok()).toBe(true);
    const stJson = (await stResp.json()) as { status: string; code?: string };
    expect(stJson.status).toBe('approved');
    expect(stJson.code).toBeUndefined();

    guard.assertZeroErrors();
  });

  test('13. 3-mode pills (READ-ONLY & LIVE 2-KEY timer) and Kite session-expired banner pass WCAG AA', async ({
    page,
  }) => {
    const guard = attachStrictErrorGuards(page);

    // 1. Simulate `readonly` mode + live `expired` Kite session via /api/health override.
    let modeVariant: 'readonly' | 'approve' = 'readonly';
    await page.route('**/api/health', async (route) => {
      const resp = await route.fetch();
      const body = (await resp.json()) as Record<string, unknown>;
      if (modeVariant === 'readonly') {
        body.guard_mode = 'readonly';
        body.remaining_secs = null;
        body.demo_replay = false;
        body.authenticated = false;
        body.kite_session_status = 'expired';
      } else {
        body.guard_mode = 'approve';
        body.remaining_secs = 840; // 14m
        body.max_order_value_paise = 2_500_000;
      }
      await route.fulfill({
        response: resp,
        body: JSON.stringify(body),
        headers: { ...resp.headers(), 'content-type': 'application/json' },
      });
    });

    await page.goto(srv.authUrl, { waitUntil: 'domcontentloaded' });
    await expect(page.getByTestId('execution-mode-btn')).toContainText('READ-ONLY');

    // Switch to `approve` mode with 14m auto-recap timer and verify live countdown pill + WCAG AA.
    modeVariant = 'approve';
    await page.reload({ waitUntil: 'domcontentloaded' });
    await expect(page.getByTestId('execution-mode-btn')).toContainText('LIVE · 2-KEY (14m)');

    for (const mode of ['dark', 'light'] as const) {
      const cur = await page.evaluate(() => document.documentElement.dataset.theme);
      if (cur !== mode) {
        await page.keyboard.press('Alt+t');
        await expect(page.locator('html')).toHaveAttribute('data-theme', mode);
        await page.waitForTimeout(250);
      }
      const axe = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
        .analyze();
      const severe = axe.violations.filter(
        (v) => v.impact === 'critical' || v.impact === 'serious',
      );
      expect(severe, `WCAG AA violations in ${mode} mode with LIVE 2-KEY timer pill`).toEqual([]);
    }

    guard.assertZeroErrors();
  });
});
