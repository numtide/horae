// The shared toast stack: one live region in the shell, saves stack, toasts
// leave by themselves and wait while hovered or focused, and Undo hands focus
// back and lets its toast leave, in Chromium and Firefox. Fixtures are
// restricted to the browser runner's disposable database.
const { chromium, firefox, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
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
// A client with no projects, so archiving it is never refused.
const client = { name: `Toast client ${Date.now()}` };
client.id = sql(`INSERT INTO clients (id, org_id, name, currency, active)
  SELECT gen_random_uuid(), org_id, ${literal(client.name)}, 'EUR', true FROM users WHERE id='${actor.id}' RETURNING id`);
const clientActive = () => sql(`SELECT active FROM clients WHERE id='${client.id}'`);

async function signIn(page) {
  await page.goto(`${base}/auth/login`);
  await page.getByRole('button', { name: 'Sign in as Admin', exact: true }).click();
  await page.waitForURL(`${base}/`);
}

// Saves, stacking, the live region, hover and focus, wrapping and Close.
async function profileChecks(page) {
  const region = page.getByRole('region', { name: 'Notifications', exact: true });
  const toasts = region.locator('.toast');
  const name = page.locator('#profile-name');
  const save = async value => {
    await name.fill(value);
    await page.locator('#profile-save').click();
  };
  await page.goto(`${base}/settings/profile`);
  await expect(name).toHaveValue(actor.name);
  await expect(region).toHaveCount(1);
  await expect(toasts).toHaveCount(0);
  // The region is there before any toast, so each one is announced politely.
  await expect(region).toHaveAttribute('aria-live', 'polite');
  await expect(region).toHaveAttribute('aria-atomic', 'false');

  // Two quick saves stack, the newest at the bottom; a confirmation has no
  // role of its own, the region announces it.
  await save(`${actor.name} One`);
  await expect(toasts).toHaveCount(1);
  await save(`${actor.name} Two`);
  await expect(toasts).toHaveCount(2);
  for (const toast of await toasts.all()) {
    await expect(toast).not.toHaveAttribute('role');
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
  console.log('PASS: two saves stack in one polite Notifications region at the bottom centre');

  // Hovering keeps a toast; the other leaves after its five seconds.
  await toasts.nth(0).hover();
  await page.waitForTimeout(6500);
  await expect(toasts).toHaveCount(1);
  await page.mouse.move(10, 10);
  await expect(toasts).toHaveCount(0, { timeout: 8000 });
  console.log('PASS: toasts leave by themselves and wait while hovered');

  // Focus inside a toast keeps it too, until focus moves on.
  await save(`${actor.name} Focus`);
  await expect(toasts).toHaveCount(1);
  await toasts.first().getByRole('button', { name: 'Close', exact: true }).focus();
  await page.waitForTimeout(6500);
  await expect(toasts).toHaveCount(1);
  await name.focus();
  await expect(toasts).toHaveCount(0, { timeout: 8000 });
  console.log('PASS: a focused toast waits and leaves once focus moves on');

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
  await page.setViewportSize({ width: 1440, height: 900 });
  console.log('PASS: Close removes a toast; long messages wrap at 390px');
}

// Archive a client from its row, Undo from the keyboard: the toast turns into
// "restored", focus goes back to the row, and the toast still leaves by itself.
// Firefox fires no focusout when the focused Undo is removed, which once kept
// the toast forever. `failUndo` makes the first Undo fail.
async function clientUndo(page, label, failUndo) {
  const toasts = page.getByRole('region', { name: 'Notifications', exact: true }).locator('.toast');
  const trigger = page.locator(`#client-actions-${client.id}-trigger`);
  await page.goto(`${base}/clients`);
  // The search restarts the list read, and Firefox reports the read it cuts
  // short as a page error; `run` forgives that only until the list settles.
  page.searching = true;
  await page.getByRole('searchbox', { name: 'Search clients by name' }).fill(client.name);
  await expect(page.locator('[id^="client-actions-"][id$="-trigger"]')).toHaveCount(1);
  page.searching = false;
  await trigger.click();
  await page.locator(`#client-activity-${client.id}`).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  const toast = toasts.filter({ hasText: `${client.name} archived` });
  await expect(toast).toHaveCount(1);
  await expect.poll(clientActive).toBe('f');
  const undo = toast.getByRole('button', { name: 'Undo', exact: true });

  if (failUndo) {
    await page.route('**/api/set_client_active*', route => route.fulfill({ status: 500, contentType: 'text/plain', body: 'Store unavailable' }), { times: 1 });
    await undo.focus();
    await page.keyboard.press('Enter');
    // The toast itself reports the failure, as an alert that keeps Undo.
    const failed = toasts.filter({ hasText: 'Could not undo' });
    await expect(failed).toHaveCount(1);
    await expect(failed).toHaveAttribute('role', 'alert');
    await expect(page.locator('main').getByRole('alert')).toHaveCount(0);
    await page.waitForTimeout(11000);
    await expect(failed).toHaveCount(1);
    assert.equal(clientActive(), 'f');
    console.log(`PASS (${label}): a failed Undo turns its toast into an alert that keeps Undo and stays`);
  }

  const retry = toasts.getByRole('button', { name: 'Undo', exact: true });
  await retry.focus();
  await page.keyboard.press('Enter');
  const restored = toasts.filter({ hasText: `${client.name} restored` });
  await expect(restored).toHaveCount(1);
  await expect(restored.getByRole('button', { name: 'Undo', exact: true })).toHaveCount(0);
  await expect.poll(clientActive).toBe('t');
  await expect(trigger).toBeFocused();
  await expect(restored).toHaveCount(0, { timeout: 8000 });
  console.log(`PASS (${label}): Undo restores, returns focus to the row and its toast leaves`);
}

// The Projects list hands focus back through `return_focus`, unlike Clients:
// archive a row, Undo from the keyboard, focus lands on the row's Actions.
async function projectUndo(page) {
  const project = JSON.parse(sql(`SELECT row_to_json(p) FROM (SELECT id, name FROM projects
    WHERE active AND org_id=(SELECT org_id FROM users WHERE id='${actor.id}') ORDER BY name LIMIT 1) p`));
  const projectActive = () => sql(`SELECT active FROM projects WHERE id='${project.id}'`);
  const toasts = page.getByRole('region', { name: 'Notifications', exact: true }).locator('.toast');
  const trigger = page.locator(`#project-actions-${project.id}-trigger`);
  try {
    await page.goto(`${base}/projects`);
    await page.getByRole('searchbox', { name: 'Search by project or client' }).fill(project.name);
    await trigger.click();
    await page.getByRole('menuitem', { name: 'Archive', exact: true }).click();
    const archived = toasts.filter({ hasText: 'Project archived' });
    await expect(archived).toHaveCount(1);
    await expect.poll(projectActive).toBe('f');
    await archived.getByRole('button', { name: 'Undo', exact: true }).focus();
    await page.keyboard.press('Enter');
    await expect(toasts.filter({ hasText: 'Project reactivated' })).toHaveCount(1);
    await expect.poll(projectActive).toBe('t');
    await expect(trigger).toBeFocused();
    console.log('PASS: Undo on a Projects row returns focus to its Actions button');
  } finally {
    sql(`UPDATE projects SET active=true WHERE id='${project.id}'`);
  }
}

async function run(type, label, checks) {
  const browser = await type.launch({ executablePath: type === chromium ? process.env.CHROMIUM_PATH || undefined : undefined });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.setDefaultTimeout(15000);
  const errors = [];
  const forgiven = [];
  page.on('pageerror', error => {
    // Searching restarts the clients list, which cuts short the read in
    // flight. Firefox reports that as a page error, worded either way, and
    // Chromium does not. Only that window is forgiven, and at most one.
    const aborted = error.name === 'AbortError' || error.message === 'NetworkError when attempting to fetch resource.';
    if (type === firefox && page.searching && aborted) forgiven.push(error.message);
    else errors.push(error.stack || error.message);
  });
  try {
    await signIn(page);
    await checks(page);
    assert.deepEqual(errors, []);
    assert.ok(forgiven.length <= 1, `one cut-short read at most: ${forgiven}`);
  } catch (error) {
    console.error(`${label}:`, error);
    console.error({ url: page.url(), errors, page: await page.locator('body').ariaSnapshot({ timeout: 3000 }).catch(failure => failure.message) });
    throw error;
  } finally {
    await browser.close();
  }
}

(async () => {
  try {
    await run(chromium, 'chromium', async page => {
      await profileChecks(page);
      await clientUndo(page, 'chromium', true);
      await projectUndo(page);
    });
    await run(firefox, 'firefox', page => clientUndo(page, 'firefox', false));
  } finally {
    sql(`UPDATE users SET name=${literal(actor.name)} WHERE id='${actor.id}'`);
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
