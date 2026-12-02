// The shared toast stack: one region in the shell, saves stack, toasts leave by
// themselves and wait while hovered. Fixtures are restricted to the browser
// runner's disposable database.
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const { execFileSync } = require('node:child_process');
const { mkdirSync } = require('node:fs');
const { join } = require('node:path');
const assert = require('node:assert/strict');
const base = process.env.HORAE_TEST_URL;
const target = new URL(base), database = new URL(process.env.DATABASE_URL);
assert.ok(['localhost', '127.0.0.1'].includes(target.hostname) && target.port === '8093');
assert.equal(database.pathname, '/horae');
assert.match(database.searchParams.get('host') || '', /^\/tmp\/horae-browser\.[A-Za-z0-9]+$/);
const sql = query => execFileSync('psql', [process.env.DATABASE_URL, '-X', '-v', 'ON_ERROR_STOP=1', '-qAt', '-c', query], { encoding: 'utf8' }).trim();
const evidence = process.env.HORAE_BROWSER_ARTIFACTS;
if (evidence) mkdirSync(evidence, { recursive: true });
const actor = JSON.parse(sql("SELECT row_to_json(u) FROM (SELECT id,name FROM users WHERE email='admin@example.com' AND active) u"));
const literal = value => `'${String(value).replaceAll("'", "''")}'`;

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.stack || error.message));
  const region = page.getByRole('region', { name: 'Notifications', exact: true });
  const toasts = region.locator('.toast');
  const name = page.locator('#profile-name');
  const save = async value => {
    await name.fill(value);
    await page.locator('#profile-save').click();
  };
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin', exact: true }).click();
    await page.waitForURL(`${base}/`);
    await page.goto(`${base}/settings/profile`);
    await expect(name).toHaveValue(actor.name);
    await expect(region).toHaveCount(1);
    await expect(toasts).toHaveCount(0);

    // Two quick saves stack, the newest at the bottom, each announced politely.
    await save(`${actor.name} One`);
    await expect(toasts).toHaveCount(1);
    await save(`${actor.name} Two`);
    await expect(toasts).toHaveCount(2);
    for (const toast of await toasts.all()) {
      await expect(toast).toHaveAttribute('role', 'status');
      await expect(toast).toHaveText(/Profile saved/);
    }
    const [first, second] = await Promise.all([toasts.nth(0).boundingBox(), toasts.nth(1).boundingBox()]);
    assert.ok(second.y > first.y, 'the newest toast sits below the older one');
    // Bottom centre, on the black panel in both themes.
    for (const theme of ['dark', 'light']) {
      await page.evaluate(theme => { document.documentElement.dataset.theme = theme; }, theme);
      const box = await toasts.nth(1).boundingBox();
      assert.ok(Math.abs(box.x + box.width / 2 - 720) <= 1, `${theme}: centred`);
      assert.equal(await toasts.nth(1).evaluate(el => getComputedStyle(el).backgroundColor), 'rgb(0, 0, 0)');
      if (evidence) {
        // Let the theme's colour transitions finish before capturing.
        await page.waitForTimeout(500);
        await page.screenshot({ path: join(evidence, `toasts-stacked-${theme}-1440.png`) });
      }
    }
    console.log('PASS: two saves stack in one Notifications region at the bottom centre');

    // Hovering keeps a toast; the other leaves after its five seconds.
    await toasts.nth(0).hover();
    await page.waitForTimeout(6500);
    await expect(toasts).toHaveCount(1);
    await page.mouse.move(10, 10);
    await expect(toasts).toHaveCount(0, { timeout: 8000 });
    console.log('PASS: toasts leave by themselves and wait while hovered');

    // Close removes a toast at once; a long message wraps inside the viewport.
    await page.setViewportSize({ width: 390, height: 844 });
    await save(`${actor.name} Three`);
    await expect(toasts).toHaveCount(1);
    await toasts.first().locator('.toast-msg').evaluate(el => { el.textContent = `Profile saved ${'and wrapped '.repeat(12)}`; });
    const box = await toasts.first().boundingBox();
    assert.ok(box.x >= 0 && box.x + box.width <= 390, `toast inside 390px: ${box.x}..${box.x + box.width}`);
    assert.ok(box.height > 60, 'a long message wraps onto more lines');
    if (evidence) await page.screenshot({ path: join(evidence, 'toasts-long-light-390.png') });
    await toasts.first().getByRole('button', { name: 'Close', exact: true }).click();
    await expect(toasts).toHaveCount(0);
    console.log('PASS: Close removes a toast; long messages wrap at 390px');
    assert.deepEqual(errors, []);
  } catch (error) {
    console.error(error);
    console.error({ url: page.url(), errors, page: await page.locator('body').ariaSnapshot({ timeout: 3000 }).catch(failure => failure.message) });
    throw error;
  } finally {
    sql(`UPDATE users SET name=${literal(actor.name)} WHERE id='${actor.id}'`);
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
