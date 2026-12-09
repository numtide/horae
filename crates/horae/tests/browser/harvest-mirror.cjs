// The Harvest mirror (spec 027, PR 6): an edit saved after the mirror took
// the entry over is refused with the mirror's message; the timesheet then
// marks the entry and disables its edit and the New entry action; and the
// status panel pauses, resumes and starts a pass. The server runs without
// HORAE_HARVEST_MIRROR, so no pass ever reaches Harvest. Fixtures are
// restricted to the browser runner's disposable database and removed at the end.
// With HORAE_BROWSER_ARTIFACTS it saves 1280px dark and light screenshots of each state.
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const { execFileSync } = require('node:child_process');
const { mkdirSync } = require('node:fs');
const { join } = require('node:path');
const assert = require('node:assert/strict');
const evidence = process.env.HORAE_BROWSER_ARTIFACTS;
if (evidence) mkdirSync(evidence, { recursive: true });
const base = process.env.HORAE_TEST_URL;
const target = new URL(base);
const database = new URL(process.env.DATABASE_URL);
assert.ok(['localhost', '127.0.0.1'].includes(target.hostname) && target.port === '8093');
assert.equal(database.pathname, '/horae');
assert.ok(database.searchParams.get('host')?.startsWith('/tmp/horae-browser.'));
const sql = query => execFileSync('psql', [process.env.DATABASE_URL, '-X', '-v', 'ON_ERROR_STOP=1', '-At', '-c', query], { encoding: 'utf8' }).trim();
const READ_ONLY = 'Synced from Harvest: keep tracking and editing in Harvest while the mirror runs.';
const REFUSED = 'Synced from Harvest: edit this in Harvest while the mirror is on.';

const week = process.env.HORAE_TEST_WEEK;
assert.match(week, /^\d{4}-\d{2}-\d{2}$/);
const [org, admin] = sql(`SELECT org_id || ' ' || id FROM users WHERE email = 'admin@example.com'`).split(' ');
// Every open entry of the administrator's first day is taken over, so the
// test does not depend on the order the day view lists them in.
const day = sql(`SELECT min(spent_date) FROM time_entries WHERE user_id = '${admin}' AND state = 'open'`);
const dayEntries = `FROM time_entries WHERE user_id = '${admin}' AND spent_date = '${day}' AND state = 'open'`;
const dayMinutes = () => sql(`SELECT string_agg(id || ':' || minutes, ',' ORDER BY id) ${dayEntries}`);
const minutes = dayMinutes();

const mirrorOn = () => sql(`BEGIN;
  INSERT INTO harvest_import_map (org_id, harvest_entity_type, harvest_import_id, horae_id)
    SELECT '${org}', 'time_entry', 990000 + row_number() OVER (ORDER BY id), id ${dayEntries};
  INSERT INTO harvest_mirrors (id, org_id, state, authority_id, enabled_at)
    VALUES (gen_random_uuid(), '${org}', 'on', '${admin}', now());
  INSERT INTO harvest_mirror_differences (org_id, kind, harvest_id, project_id, harvest_value, horae_value)
    SELECT '${org}', 'billing', 990001, id, 'Hourly', 'Fixed fee' FROM projects
     WHERE org_id = '${org}' ORDER BY name LIMIT 1;
  COMMIT;`);
const billedProject = sql(`SELECT name FROM projects WHERE org_id = '${org}' ORDER BY name LIMIT 1`);
const cleanUp = () => sql(`BEGIN;
  DELETE FROM harvest_import_map WHERE org_id = '${org}' AND harvest_import_id BETWEEN 990001 AND 990999;
  DELETE FROM harvest_mirror_differences WHERE org_id = '${org}' AND harvest_id = 990001;
  DELETE FROM harvest_mirrors WHERE org_id = '${org}';
  DELETE FROM horae_job_schedules WHERE org_id = '${org}' AND name = 'harvest_mirror_pass';
  DELETE FROM horae_jobs WHERE org_id = '${org}' AND kind = 'harvest_mirror_pass';
  DELETE FROM audit_log WHERE org_id = '${org}' AND entity_type = 'harvest_mirror';
  COMMIT;`);

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const shoot = async name => {
    if (!evidence) return;
    for (const theme of ['dark', 'light']) {
      await page.evaluate(t => { document.documentElement.dataset.theme = t; }, theme);
      await page.screenshot({ path: join(evidence, `mirror-${name}-1280-${theme}.png`), animations: 'disabled' });
    }
  };
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin', exact: true }).click();
    await page.waitForURL(`${base}/`);

    // An edit opened before the mirror took the entry over is refused on save.
    await page.goto(`${base}/timesheet/day/${day}`);
    const row = page.locator('.ts-day-entry').first();
    await row.locator('button.btn-icon').click();
    const dialog = page.locator('#time-entry-dialog');
    await dialog.getByLabel('Duration').fill('3:21');
    mirrorOn();
    await dialog.getByRole('button', { name: 'Save entry', exact: true }).click();
    await expect(dialog.getByRole('alert')).toContainText(REFUSED);
    assert.equal(dayMinutes(), minutes);
    await shoot('refused-edit');
    console.log('PASS: an edit saved after the mirror took the entry over is refused with its message');

    // Reloaded, the entry says so and offers no edit; nothing new can be added.
    await page.goto(`${base}/timesheet/day/${day}`);
    await expect(row.locator('.badge').filter({ hasText: 'Synced from Harvest' })).toHaveAttribute('title', READ_ONLY);
    await expect(row.locator('button.btn-icon')).toBeDisabled();
    await expect(row.locator('button.btn-icon')).toHaveAttribute('title', READ_ONLY);
    await expect(page.locator('#ts-add')).toBeDisabled();
    await expect(page.locator('#ts-add')).toHaveAttribute('title', READ_ONLY);
    await expect(page.locator('#ts-mirror')).toHaveText(READ_ONLY);
    await shoot('timesheet');
    await page.locator('#sidebar-timer-trigger').click();
    await expect(page.getByTestId('sidebar-timer-mirror')).toHaveText(READ_ONLY);
    await page.keyboard.press('Escape');
    console.log('PASS: the timesheet marks the mirrored entry and says why it and new entries are unavailable');

    // The status panel: pause, resume and start a pass, each confirmed where it changes state.
    await page.goto(`${base}/admin/importers/harvest`);
    const panel = page.getByTestId('mirror-panel');
    // This server runs no passes, so the state says so and nothing offers to start one.
    await expect(panel.getByTestId('mirror-state')).toHaveText('On, not running');
    await expect(panel).toContainText("Passes don't run on this server");
    await expect(panel).not.toContainText('HORAE_');
    // A billing difference names the project and no person.
    const difference = page.getByTestId('mirror-differences').getByRole('row', { name: billedProject });
    await expect(difference).toContainText('Project billing');
    await expect(difference.getByRole('cell').nth(1)).toHaveText('Hourly');
    await expect(difference.getByRole('cell').nth(2)).toHaveText('Fixed fee');
    await expect(panel.getByTestId('mirror-run')).toHaveCount(0);
    await expect(panel.getByTestId('mirror-run-full')).toHaveCount(0);
    await panel.scrollIntoViewIfNeeded();
    await shoot('status');
    const menu = page.locator('#mirror-actions-trigger');
    await menu.click();
    await panel.getByTestId('mirror-pause').click();
    await page.locator('#mirror-confirm-confirm').click();
    await expect(panel.getByTestId('mirror-state')).toHaveText('Paused');
    await expect(panel).toContainText('An administrator paused it.');
    await panel.getByTestId('mirror-resume').click();
    await page.locator('#mirror-confirm-confirm').click();
    await expect(panel.getByTestId('mirror-state')).toHaveText('On, not running');
    assert.equal(sql(`SELECT state FROM harvest_mirrors WHERE org_id = '${org}'`), 'on');
    assert.equal(
      sql(`SELECT string_agg(action, ',' ORDER BY created_at, id) FROM audit_log WHERE org_id = '${org}' AND entity_type = 'harvest_mirror'`),
      'harvest_mirror.paused,harvest_mirror.resumed',
    );
    await menu.click();
    await panel.getByTestId('mirror-change-interval').click();
    await page.getByTestId('mirror-interval').fill('15');
    await page.locator('#mirror-confirm-confirm').click();
    await expect(panel.getByTestId('mirror-interval-value')).toHaveText('Every 15 minutes');
    console.log('PASS: the status panel says this server runs no passes, pauses, resumes and changes the interval');

    // Turned on, the panel moves to the top of the page and takes the focus along.
    cleanUp();
    let state = 'off';
    const mirror = extra => async route => {
      const response = await route.fetch({ url: `${base}/api/import/harvest/mirror/status` });
      await route.fulfill({ response, json: { ...await response.json(), state, server_switch: true, needs: null, ...extra } });
    };
    await page.route('**/api/import/harvest/mirror/status', mirror({}));
    await page.route('**/api/import/harvest/mirror/enable', route => { state = 'on'; return mirror({})(route); });
    await page.goto(`${base}/admin/importers/harvest`);
    await panel.getByTestId('mirror-turn-on').click();
    await page.locator('#mirror-confirm-confirm').click();
    await expect(panel.getByTestId('mirror-state')).toHaveText('On');
    await expect(page.locator('#mirror-title')).toBeFocused();
    console.log('PASS: turning the mirror on moves the focus to its panel');
    assert.deepEqual(errors, []);
  } catch (error) {
    console.error(error);
    console.error({ url: page.url(), errors });
    throw error;
  } finally {
    cleanUp();
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
