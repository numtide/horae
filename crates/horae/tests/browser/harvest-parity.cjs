// The parity page: the verdict and its figures, differences that open to
// their records, a check run from the page and the nightly schedule; and its
// summary on the Harvest page. Every importer request is intercepted, so
// nothing reaches Harvest.
// HORAE_TEST_URL=http://127.0.0.1:8093 node crates/horae/tests/browser/harvest-parity.cjs
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const assert = require('node:assert/strict');
const path = require('node:path');
const base = process.env.HORAE_TEST_URL;
const shots = process.env.HORAE_SCREENSHOT_DIR;
assert.ok(base, 'Set HORAE_TEST_URL to an isolated fixture instance');
assert.ok(['127.0.0.1', 'localhost'].includes(new URL(base).hostname), 'Fixtures require a loopback instance');

const firstRun = '019956ed-0000-7000-8000-0000000000c1';
const secondRun = '019956ed-0000-7000-8000-0000000000c2';
const queuedRun = '019956ed-0000-7000-8000-0000000000c3';
const jobId = '019956ed-0000-7000-8000-0000000000d2';
const person = '019956ed-0000-7000-8000-0000000000e1';
const counts = { equal: 120, missing_in_horae: 0, extra_in_horae: 0, different: 0, refused: 0, skipped: 0, known: { rounding: 2, in_flight: 4 } };
const summary = (id, status, unexplained) => ({
  id, job_id: id === secondRun ? jobId : id, started_at: id === secondRun ? '2026-12-01T09:00:00Z' : '2026-11-30T02:30:00Z',
  finished_at: status === 'running' ? null : '2026-12-01T09:02:00Z', status,
  snapshot_at: '2026-11-29T18:00:00Z', months: ['2026-12-01'], weeks: ['2026-11-30'],
  harvest_rounding: 'up 15', horae_rounding: 'off', counts: status === 'running' ? {} : { records: counts },
  not_imported: [{ entity: 'project', field: 'budget', records: 3, changes_amount: false }],
  expenses_excluded: [{ from: '2025-12-02', to: '2026-12-01', currency: 'USD', cents: 2500 }],
  pending: 0, unexplained, error: null, months_mode: 'nightly',
  reports_read: status === 'running' ? 41 : 75, reports_total: 75,
});
const impact = { minutes: 45, amounts: [{ currency: 'EUR', cents: 1226875 }] };
const group = (layer, entity, cause, records, minutes, cents) => ({
  cause: { layer, entity, class: 'different', cause }, records, confirmed: 1, pending: 0, since: '2026-11-30T02:30:00Z',
  impact: { minutes, amounts: cents ? [{ currency: 'EUR', cents }] : [] },
});
const differences = {
  groups: [group('records', 'project', 'fixed_fee', 1, 0, 1200000), group('records', 'time_entry', 'minutes', 2, 45, 26875),
    group('totals', 'report_project', '', 1, 135, 21375)],
  explained: [{ rule: 'rounding', not_compared: false, records: 2, impact: { minutes: 0, amounts: [] } },
    { rule: 'in_flight', not_compared: true, records: 4, impact: { minutes: 30, amounts: [] } }],
  impact,
};
const record = (n, minutes) => ({
  id: `019956ed-0000-7000-8000-00000000000${n}`, harvest_id: 2280193410 + n,
  subject: { person: 'Ana Sanz', project: 'Website redesign', task: 'Design', date: '2026-11-18' },
  link: { time_entry: { user_id: person, date: '2026-11-18' } },
  fields: [{ field: 'minutes', kind: 'minutes', harvest: String(minutes + 15), horae: String(minutes), expected: null }],
  confirmed: true, minutes: 15, amount: null,
});

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const failures = [];
  const errors = [];
  let runs, schedule, starts, schedules, reads, recordReads, allMonths, held;
  const reset = () => { runs = [summary(firstRun, 'succeeded', 3)]; schedule = null; starts = []; schedules = []; reads = 0; recordReads = []; allMonths = true; held = false; };
  reset();
  page.on('pageerror', error => { if (error.name !== 'AbortError') errors.push(error.message); });
  await page.route(url => url.pathname.startsWith('/api/') && url.pathname.includes('harvest'), async route => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    const reply = value => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(value) });
    if (pathname === '/api/import/harvest/connection') {
      return reply({ configured: true, connected: true, account_id: 'fixture-account', token_expired: false,
        account_generation: 2, connection_revision: 4, has_provenance: true, active_imports: 0 });
    }
    if (pathname === '/api/import/harvest/history') return reply([]);
    if (pathname === '/api/import/harvest/parity/overview') {
      // The third read after a start finds the check finished, unless it is held.
      if (!held && runs[0].status === 'running' && ++reads >= 3) runs = [summary(secondRun, 'succeeded', 0), ...runs.slice(1)];
      const ready = runs[0].id === secondRun && runs[0].status === 'succeeded';
      return reply({ schedule, runs, days_since_unexplained: 0, ready: true,
        checking: runs[0].status === 'running', all_months_checked: allMonths, mirror_ready: ready });
    }
    if (pathname === '/api/import/harvest/parity/differences') {
      const clean = request.postDataJSON().run_id === secondRun;
      return reply(clean ? { ...differences, groups: [], impact: { minutes: 0, amounts: [] } } : differences);
    }
    if (pathname === '/api/import/harvest/parity/records') {
      const body = request.postDataJSON();
      recordReads.push(body);
      return reply(body.offset === 0 ? { records: [record(1, 60)], more: true } : { records: [record(2, 90)], more: false });
    }
    if (pathname === '/api/import/harvest/parity/run') {
      starts.push(request.postDataJSON().months);
      runs = [summary(secondRun, 'running', 0), ...runs];
      return reply(jobId);
    }
    if (pathname === '/api/import/harvest/parity/schedule') {
      const body = request.postDataJSON();
      schedules.push(body);
      schedule = { enabled: body.enabled, local_time: body.local_time, next_due_at: null };
      return reply(schedule);
    }
    // The mirror's reads reach the server, whose mirror is off, so its panel stays hidden.
    if (pathname === '/api/harvest/mirror/read-only' || pathname === '/api/import/harvest/mirror/status') {
      return route.continue();
    }
    errors.push(`Unrecognized importer request was blocked: ${pathname}`);
    return route.abort('failed');
  });
  async function check(name, body) {
    try { reset(); await body(); console.log(`PASS: ${name}`); }
    catch (error) { failures.push(name); console.error(`FAIL: ${name}: ${error.message}`); }
  }
  const overview = `${base}/admin/importers/harvest`;
  const parity = `${overview}/parity`;
  const verdict = page.getByTestId('parity-verdict');
  const row = name => page.getByTestId('parity-group').filter({ hasText: name });
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin' }).click();
    await page.waitForURL(url => !url.pathname.startsWith('/auth'));

    await check('the Harvest page sums parity up and leads to it', async () => {
      await page.goto(overview);
      const card = page.getByTestId('parity-summary');
      await expect(card.getByText('Not ready for the mirror')).toBeVisible();
      await expect(card.getByText('EUR 12,268.75')).toBeVisible();
      await card.getByTestId('open-parity').click();
      await page.waitForURL(parity);
      await expect(page.getByRole('heading', { level: 1, name: 'Parity' })).toBeVisible();
    });

    await check('differences are ranked by cause and open to their records', async () => {
      await page.goto(parity);
      await expect(verdict).toHaveText('Not ready for the mirror');
      await expect(page.getByTestId('parity-metrics').getByText('12,268.75')).toBeVisible();
      await expect(page.getByTestId('parity-group')).toHaveCount(3);
      const toggle = row('Entry hours differ').getByRole('button');
      await expect(toggle).toHaveAttribute('aria-expanded', 'false');
      await toggle.click();
      await expect(toggle).toHaveAttribute('aria-expanded', 'true');
      const records = page.getByTestId('parity-records');
      await expect(records.getByRole('row')).toHaveCount(2);
      await expect(records.getByText('−0:15')).toBeVisible();
      await expect(records.getByRole('link', { name: 'Ana Sanz · Website redesign' }))
        .toHaveAttribute('href', `/timesheet/day/2026-11-18?span=week&user=${person}`);
      await page.getByRole('button', { name: 'Load more' }).click();
      await expect(records.getByRole('row')).toHaveCount(3);
      await expect(page.getByRole('button', { name: 'Load more' })).toHaveCount(0);
      assert.deepEqual(recordReads.map(read => read.offset), [0, 1]);
      await expect(page.getByTestId('parity-download'))
        .toHaveAttribute('href', `/api/import/harvest/parity/${firstRun}/findings.csv`);
    });

    await check('what is explained stays folded until it is opened', async () => {
      await page.goto(parity);
      const section = page.getByTestId('parity-explained');
      await expect(section.getByText('2 explained')).toBeVisible();
      await expect(section.getByRole('table')).toHaveCount(0);
      await section.getByRole('button', { name: 'Explained' }).click();
      await expect(section.getByRole('row', { name: /Changed in Harvest since the import/ })).toContainText('0:30');
    });

    await check('a check of every month is followed until it finishes, and an earlier one can be opened', async () => {
      await page.goto(parity);
      await page.locator('#parity-actions-trigger').click();
      await page.getByRole('menuitem', { name: 'Check all months' }).click();
      await expect(page.getByTestId('parity-progress')).toContainText('41 / 75');
      await expect(verdict).toHaveText('Ready for the mirror');
      await expect(page.getByText('No differences')).toBeVisible();
      assert.deepEqual(starts, ['all']);
      await page.getByTestId('parity-checks').getByRole('button', { name: /^30 Nov/ }).click();
      await expect(row('Entry hours differ')).toBeVisible();
      await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
    });

    await check('the main action checks every month until one check has', async () => {
      allMonths = false;
      await page.goto(parity);
      const main = page.getByTestId('parity-run');
      await expect(main).toHaveText('Check all months');
      await main.click();
      await expect(verdict).toHaveText('Ready for the mirror');
      assert.deepEqual(starts, ['all']);
    });

    await check('a running check says what it does and lets no other start', async () => {
      held = true;
      const progress = page.getByTestId('parity-progress');
      const states = [
        ['first-records', [{ ...summary(queuedRun, 'running', 0), reports_read: 0, reports_total: null }], 'Reading Harvest records'],
        ['first-reports', [summary(queuedRun, 'running', 0)], 'Reading Harvest reports41 / 75'],
        ['previous', [summary(queuedRun, 'running', 0), summary(firstRun, 'succeeded', 3)], 'Reading Harvest reports41 / 75'],
      ];
      for (const [name, given, text] of states) {
        runs = given;
        allMonths = given.length > 1;
        for (const width of [360, 1440]) {
          await page.setViewportSize({ width, height: 900 });
          await page.goto(parity);
          await expect(progress).toHaveText(text);
          await expect(page.getByTestId('parity-run')).toBeDisabled();
          await expect(page.getByTestId('parity-run')).toHaveText('Checking…');
          await expect(page.getByTestId('parity-page').locator('.skeleton')).toHaveCount(0);
          if (shots) await page.screenshot({ path: path.join(shots, `parity-running-${name}-${width}.png`), fullPage: true });
        }
      }
      await page.locator('#parity-actions-trigger').click();
      await expect(page.getByRole('menuitem', { name: 'Check all months' })).toHaveAttribute('aria-disabled', 'true');
      assert.deepEqual(starts, []);
    });

    await check('the nightly check turns on and off', async () => {
      await page.goto(parity);
      const actions = page.locator('#parity-actions-trigger');
      await actions.click();
      await page.getByRole('menuitem', { name: /Nightly check/ }).click();
      const toasts = page.getByRole('region', { name: 'Notifications', exact: true });
      await expect(toasts.getByText('Nightly check on')).toBeVisible();
      await actions.click();
      await expect(page.getByRole('menuitem', { name: /Nightly check/ })).toContainText('On · 02:30');
      await page.getByRole('menuitem', { name: /Nightly check/ }).click();
      await expect(toasts.getByText('Nightly check off')).toBeVisible();
      assert.deepEqual(schedules, [{ enabled: true, local_time: '02:30' }, { enabled: false, local_time: '02:30' }]);
    });

    await check('the page fits phone, tablet and desktop widths', async () => {
      for (const width of [360, 768, 1440]) {
        await page.setViewportSize({ width, height: 900 });
        await page.goto(parity);
        await row('Entry hours differ').getByRole('button').click();
        await expect(page.getByTestId('parity-records').getByText('−0:15')).toBeVisible();
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1),
          `No page-wide horizontal scrolling at ${width}px`);
        if (shots) await page.screenshot({ path: path.join(shots, `parity-${width}.png`), fullPage: true });
      }
    });
    assert.deepEqual(errors, [], 'No browser runtime errors');
    assert.deepEqual(failures, [], 'Every browser scenario must pass');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
