// The parity panel in the Harvest section: a check run from the page, the
// nightly schedule, and a finished run's counts, field gaps and download.
// Every importer request is intercepted, so nothing reaches Harvest.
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
const jobId = '019956ed-0000-7000-8000-0000000000d2';
const counts = (different = 0) => ({ equal: 120, missing_in_horae: 0, extra_in_horae: 1, different, refused: 0, skipped: 0, known: { not_imported: 3, rounding: 2, in_flight: 4, stale: 3 } });
// The mirror's replays through Horae's own operations.
const operations = { equal: 4, missing_in_horae: 0, extra_in_horae: 0, different: 1, refused: 2, skipped: 1, known: { approval_lock: 1 } };
const summary = (id, status, unexplained) => ({
  id, job_id: id === secondRun ? jobId : id, started_at: id === secondRun ? '2026-12-01T09:00:00Z' : '2026-11-30T02:30:00Z',
  finished_at: status === 'running' ? null : '2026-12-01T09:02:00Z', status,
  snapshot_at: '2026-11-29T18:00:00Z', months: ['2026-12-01'], weeks: ['2026-11-30'],
  harvest_rounding: 'up 15', horae_rounding: 'off',
  counts: status === 'running' ? {} : { records: counts(unexplained), totals: counts(), invoices: counts(), operations },
  not_imported: [{ entity: 'project', field: 'budget', records: 3, changes_amount: false },
    { entity: 'project', field: 'fixed_fee', records: 1, changes_amount: true }],
  expenses_excluded: [{ from: '2025-12-02', to: '2026-12-01', currency: 'USD', cents: 2500 }],
  pending: 1, unexplained, error: null, months_mode: 'nightly', reports_read: 0, reports_total: null,
});
const job = status => ({
  id: jobId, kind: 'harvest_parity_check', status, phase: null, processed_count: 0, total_count: null,
  report: null, last_error: null, created_at: '2026-12-01T09:00:00Z', finished_at: null,
  retry_availability: 'unavailable_state', mode: null, source: null, commit_availability: 'not_preview',
  committed_as: null, error_kind: null, sync: null,
});

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const failures = [];
  const errors = [];
  let runs, schedule, starts, schedules, statusReads;
  const reset = () => { runs = [summary(firstRun, 'succeeded', 2)]; schedule = null; starts = 0; schedules = []; statusReads = 0; };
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
      return reply({ schedule, runs, days_since_unexplained: 0, ready: true,
        checking: runs[0].status === 'running', all_months_checked: false, mirror_ready: false });
    }
    if (pathname === '/api/import/harvest/parity/run') {
      starts++;
      assert.deepEqual(request.postDataJSON(), { months: 'nightly' });
      runs = [summary(secondRun, 'running', 0), ...runs];
      return reply(jobId);
    }
    if (pathname === '/api/import/harvest/status') {
      statusReads++;
      // The second read finds the check finished.
      if (statusReads >= 2) runs = [summary(secondRun, 'succeeded', 0), summary(firstRun, 'succeeded', 2)];
      return reply(job(statusReads >= 2 ? 'succeeded' : 'running'));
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
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin' }).click();
    await page.waitForURL(`${base}/`);

    await check('a finished check shows its counts, field gaps and download', async () => {
      await page.goto(overview);
      const panel = page.getByTestId('parity-panel');
      await expect(panel.getByRole('heading', { name: 'Parity with Harvest' })).toBeVisible();
      await expect(panel.getByTestId('parity-unexplained')).toHaveText('2 unexplained differences');
      await expect(panel.getByTestId('parity-pending')).toHaveText('1 difference seen for the first time');
      const table = panel.getByRole('table', { name: 'Results by layer' });
      await expect(table.getByRole('row')).toHaveCount(5);
      // Equal, missing, only in Horae, different, refused, explained, not
      // compared yet: in flight and stale are not explanations.
      await expect(table.getByRole('columnheader', { name: 'Not compared yet' })).toBeVisible();
      const records = table.getByRole('row', { name: /Records/ }).getByRole('cell');
      await expect(records.nth(3)).toHaveText('2');
      await expect(records.nth(4)).toHaveText('0');
      await expect(records.nth(5)).toHaveText('5');
      await expect(records.nth(6)).toHaveText('7');
      const replayed = table.getByRole('row', { name: /Replayed changes/ }).getByRole('cell');
      await expect(replayed.nth(3)).toHaveText('1');
      await expect(replayed.nth(4)).toHaveText('2');
      await expect(replayed.nth(5)).toHaveText('1');
      await expect(replayed.nth(6)).toHaveText('0');
      await expect(panel.getByText('Time rounding: Harvest up 15, Horae off.')).toBeVisible();
      await expect(panel.getByTestId('parity-skipped')).toHaveText('1 change was skipped instead of replayed. The download says why.');
      await expect(panel.getByTestId('parity-not-imported')).toContainText('project fixed_fee: 1 record');
      await expect(panel.getByTestId('parity-not-imported').getByText('changes amounts')).toHaveCount(1);
      await expect(panel.getByText('Expenses left out, 2025-12-02 to 2026-12-01', { exact: false })).toBeVisible();
      await expect(panel.getByTestId('parity-download'))
        .toHaveAttribute('href', `/api/import/harvest/parity/${firstRun}/findings.csv`);
      await expect(panel.getByText('The nightly check is off.')).toBeVisible();
    });

    await check('a check started from the page is followed until it finishes', async () => {
      await page.goto(overview);
      const panel = page.getByTestId('parity-panel');
      await panel.getByTestId('parity-run').click();
      await expect(panel.getByTestId('parity-unexplained')).toHaveText('0 unexplained differences');
      await expect(panel.getByTestId('parity-run')).toBeEnabled();
      await expect(panel.getByTestId('parity-history').getByRole('listitem')).toHaveCount(1);
      assert.equal(starts, 1);
    });

    await check('the nightly check turns on and off', async () => {
      await page.goto(overview);
      const panel = page.getByTestId('parity-panel');
      await panel.getByTestId('parity-schedule-on').click();
      await expect(panel.getByText('Runs every night at 02:30.')).toBeVisible();
      const toasts = page.getByRole('region', { name: 'Notifications', exact: true });
      await expect(toasts.getByText('Nightly check on')).toBeVisible();
      await panel.getByTestId('parity-schedule-off').click();
      await expect(panel.getByText('The nightly check is off.')).toBeVisible();
      await expect(toasts.getByText('Nightly check off')).toBeVisible();
      assert.deepEqual(schedules, [{ enabled: true, local_time: '02:30' }, { enabled: false, local_time: '02:30' }]);
    });

    await check('the panel fits phone, tablet and desktop widths', async () => {
      for (const width of [360, 768, 1440]) {
        await page.setViewportSize({ width, height: 900 });
        await page.goto(overview);
        await expect(page.getByTestId('parity-latest')).toBeVisible();
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1),
          `No page-wide horizontal scrolling at ${width}px`);
        if (shots) await page.getByTestId('parity-panel').screenshot({ path: path.join(shots, `parity-${width}.png`) });
      }
    });
    assert.deepEqual(errors, [], 'No browser runtime errors');
    assert.deepEqual(failures, [], 'Every browser scenario must pass');
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
