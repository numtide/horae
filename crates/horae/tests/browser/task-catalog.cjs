// This suite changes only the database created by run-design-checks.sh.
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const { execFileSync } = require('node:child_process');
const assert = require('node:assert/strict');
const { setAsideSeededStates, signInAsAdmin } = require('./seeded-permissions.cjs');
const { mkdirSync } = require('node:fs');
const { join } = require('node:path');
const evidence = process.env.HORAE_TASK_CATALOG_EVIDENCE;
if (evidence) mkdirSync(evidence, { recursive: true });
const base = process.env.HORAE_TEST_URL;
const target = new URL(base), database = new URL(process.env.DATABASE_URL);
assert.ok(['localhost', '127.0.0.1'].includes(target.hostname) && target.port === '8093');
assert.equal(database.pathname, '/horae');
assert.match(database.searchParams.get('host') || '', /^\/tmp\/horae-browser\.[A-Za-z0-9]+$/);
const sql = query => execFileSync('psql', [process.env.DATABASE_URL, '-X', '-v', 'ON_ERROR_STOP=1', '-qAt', '-c', query], { encoding: 'utf8' }).trim();
const actor = JSON.parse(sql("SELECT row_to_json(u) FROM (SELECT id,org_id FROM users WHERE email='admin@example.com' AND active) u"));
const task = '019f4300-0000-7000-8000-000000000001';
const state = '019f4300-0000-7000-8000-000000000002';
// Fixtures for the selection: one task with time, one without.
const tracked = '019f4300-0000-7000-8000-000000000003';
const unused = '019f4300-0000-7000-8000-000000000004';
const entry = '019f4300-0000-7000-8000-000000000005';
const createdTasks = [];
const floor = ['time_read_own', 'time_write_own', 'expense_read_own', 'expense_write_own'];
// Adding a task to all projects also needs project editing.
const grants = ['task_read_all', 'task_write_all', 'project_read_managed', 'project_read_all', 'project_write_managed', 'project_write_all', 'billable_rate_read_managed', 'billable_rate_read_all', 'billable_rate_write_managed', 'billable_rate_write_all'];
const array = values => `ARRAY[${values.map(value => `'${value}'`).join(',')}]`;
const authorize = extra => sql(`BEGIN;
  UPDATE organizations SET access_revision=access_revision+1 WHERE id='${actor.org_id}';
  UPDATE person_permission_states SET grants=${array([...floor, ...extra])}, revision=revision+1 WHERE id='${state}'; COMMIT;`);
let restoreSeededStates = () => {};

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const shot = async name => {
    if (!evidence) return;
    for (const theme of ['dark', 'light']) {
      await page.evaluate(value => document.documentElement.setAttribute('data-theme', value), theme);
      await page.screenshot({ path: join(evidence, `${name}-${theme}.png`), fullPage: true, animations: 'disabled' });
    }
    await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'dark'));
  };
  try {
    await signInAsAdmin(context, base);
    restoreSeededStates = setAsideSeededStates(actor.org_id);
    assert.equal(sql(`SELECT count(*) FROM person_permission_states WHERE org_id='${actor.org_id}'`), '0');
    const project = sql(`SELECT id FROM projects WHERE org_id='${actor.org_id}' AND active ORDER BY id LIMIT 1`);
    sql(`BEGIN;
      INSERT INTO tasks (id,org_id,name,billable_default,default_rate_cents)
        VALUES ('${task}','${actor.org_id}','Catalog browser task',true,8000),
               ('${tracked}','${actor.org_id}','Browser tracked task',true,NULL),
               ('${unused}','${actor.org_id}','Browser unused task',false,NULL);
      INSERT INTO project_tasks (project_id,task_id,billable) VALUES ('${project}','${tracked}',true);
      INSERT INTO time_entries (id,org_id,user_id,project_id,task_id,spent_date,minutes,billable)
        VALUES ('${entry}','${actor.org_id}','${actor.id}','${project}','${tracked}','2026-01-05',30,true);
      INSERT INTO person_permission_states (id,org_id,user_id,catalog_version,grants,is_administrator,source)
        VALUES ('${state}','${actor.org_id}','${actor.id}',1,${array([...floor, ...grants])},false,'individual'); COMMIT;`);
    await page.goto(`${base}/`);
    await page.goto(`${base}/tasks`);
    const row = page.getByRole('row').filter({ hasText: 'Catalog browser task' });
    const actionsOf = r => r.getByRole('button', { name: /^Actions for / });
    const rowMenu = async (r, item) => {
      await actionsOf(r).click();
      await r.getByRole('menuitem', { name: item, exact: true }).click();
    };
    // The whole catalog, with no pager and no refresh button.
    await expect(row.getByRole('cell', { name: '80.00 / h', exact: true })).toHaveCSS('white-space', 'nowrap');
    await expect(row).not.toContainText(/EUR|USD/);
    await expect(page.locator('#tasks-rate-hint')).toContainText('each project uses them in its own currency');
    await expect(page.getByRole('button', { name: 'Refresh tasks' })).toHaveCount(0);
    await expect(page.getByRole('button', { name: /^(Previous|Next)$/ })).toHaveCount(0);
    await expect(page.locator('.table-container').first()).toHaveCSS('border-top-left-radius', '16px');
    await expect(page.locator('.adm-nav')).toHaveCount(0);
    const organize = page.locator('.app-sidebar .sidebar-section').filter({ hasText: 'Organize' }).locator('+ .sidebar-group .nav-item-label');
    await expect(organize).toHaveText(['Projects', 'Tasks']);
    await expect(page.locator('.app-sidebar a.nav-item.active')).toHaveText('Tasks');
    await shot('tasks-list');

    // Search narrows the list by name.
    const search = page.getByRole('searchbox', { name: 'Search tasks' });
    await search.fill('TRACKED');
    await expect(row).toHaveCount(0);
    await expect(page.getByRole('row').filter({ hasText: 'Browser tracked task' })).toHaveCount(1);
    await search.fill('');
    await expect(row).toHaveCount(1);

    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      const wordLines = await row.locator('td').first().locator('span[id^="task-name-"]').evaluate(cell => {
        const range = document.createRange();
        range.setStart(cell.firstChild, 0);
        range.setEnd(cell.firstChild, 'Catalog'.length);
        return range.getClientRects().length;
      });
      assert.equal(wordLines, 1, `Task names must not split individual words at ${width}px`);
      await page.getByRole('button', { name: 'New task', exact: true }).click();
      const creation = page.getByRole('dialog', { name: 'New task', exact: true });
      await expect(creation.getByLabel('Task name', { exact: true })).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(creation).not.toBeVisible();
      await expect(page.getByRole('button', { name: 'New task', exact: true })).toBeFocused();
      await page.getByRole('button', { name: 'New task', exact: true }).click();
      await creation.getByRole('button', { name: 'Save task', exact: true }).click();
      await expect(creation.getByRole('alert')).toHaveText('Enter a task name.');
      await creation.getByLabel('Task name', { exact: true }).fill(`Browser new task ${width}`);
      const creationRate = creation.locator('#task-rate');
      await expect(creation.getByText('Default hourly rate', { exact: true })).toBeVisible();
      await creationRate.fill('80.505');
      await creation.getByRole('button', { name: 'Save task', exact: true }).click();
      await expect(creation.getByRole('alert')).toContainText('at most two decimal places');
      if (width === 1440) await shot('tasks-dialog');
      // Zero is no rate.
      await creationRate.fill(width === 1440 ? '0' : '125.50');
      await creation.getByRole('button', { name: 'Save task', exact: true }).click();
      await expect(creation).not.toBeVisible();
      // Each width creates a task, so its toast may sit under the last one's.
      await expect(page.locator('.toast').filter({ hasText: 'Task created.' }).last()).toBeVisible();
      const created = JSON.parse(sql(`SELECT row_to_json(t) FROM (SELECT id,default_rate_cents FROM tasks WHERE org_id='${actor.org_id}' AND name='Browser new task ${width}') t`));
      createdTasks.push(created.id);
      assert.equal(created.default_rate_cents, width === 1440 ? null : 12550);
      await expect(page.getByRole('row').filter({ hasText: `Browser new task ${width}` })).toHaveCount(1);
      // The menu is reachable from the keyboard: Enter opens it on its first item.
      const trigger = row.getByRole('button', { name: 'Actions for Catalog browser task', exact: true });
      await trigger.focus();
      await page.keyboard.press('Enter');
      await expect(row.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await page.keyboard.press('ArrowDown');
      await expect(row.getByRole('menuitem', { name: 'Add to all projects…', exact: true })).toBeFocused();
      await page.keyboard.press('ArrowUp');
      await page.keyboard.press('Enter');
      const dialog = page.getByRole('dialog', { name: 'Edit task', exact: true });
      await expect(dialog).toContainText('Current default: 80.00 / h');
      await expect(dialog.getByRole('checkbox', { name: 'Add to all existing projects' })).toHaveCount(0);
      await page.keyboard.press('Escape');
      await expect(dialog).not.toBeVisible();
      await expect(trigger).toBeFocused();
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    }
    await page.setViewportSize({ width: 1440, height: 900 });

    // Creating a common task and adding it to every project at once.
    const activeProjects = sql(`SELECT count(*) FROM projects WHERE org_id='${actor.org_id}' AND active`);
    await page.getByRole('button', { name: 'New task', exact: true }).click();
    const common = page.getByRole('dialog', { name: 'New task', exact: true });
    await common.getByLabel('Task name', { exact: true }).fill('Browser common task');
    await common.getByRole('checkbox', { name: 'Common task', exact: true }).click();
    await common.getByRole('checkbox', { name: 'Add to all existing projects', exact: true }).click();
    await common.getByRole('button', { name: 'Save task', exact: true }).click();
    await expect(common).not.toBeVisible();
    const commonId = sql(`SELECT id FROM tasks WHERE org_id='${actor.org_id}' AND name='Browser common task' AND is_default`);
    createdTasks.push(commonId);
    await expect(page.locator('.toast').filter({ hasText: `Task created and added to ${activeProjects} projects.` })).toBeVisible();
    assert.equal(sql(`SELECT count(*) FROM project_tasks WHERE task_id='${commonId}' AND active`), activeProjects);
    await expect(page.getByRole('table', { name: 'Common tasks', exact: true }).getByRole('row').filter({ hasText: 'Browser common task' })).toHaveCount(1);
    await expect(page.getByRole('table', { name: 'Other tasks', exact: true }).getByRole('row').filter({ hasText: 'Catalog browser task' })).toHaveCount(1);

    // Add to all projects from the row asks first, says it covers the active projects, and repeats safely.
    await rowMenu(row, 'Add to all projects…');
    const adding = page.getByRole('dialog', { name: 'Add this task to all projects?', exact: true });
    await expect(adding).toContainText('every active project');
    await adding.getByRole('button', { name: 'Add to all projects', exact: true }).click();
    await expect(adding).not.toBeVisible();
    await expect(page.locator('.toast').filter({ hasText: `Task added to ${activeProjects} projects.` })).toBeVisible();
    await rowMenu(row, 'Add to all projects…');
    await adding.getByRole('button', { name: 'Add to all projects', exact: true }).click();
    await expect(page.locator('.toast').filter({ hasText: 'The task was already on every active project.' })).toBeVisible();
    assert.equal(sql(`SELECT count(*) FROM project_tasks WHERE task_id='${task}'`), activeProjects);

    // Delete: disabled with its reason for a task with time; asks first otherwise.
    const trackedRow = page.getByRole('row').filter({ hasText: 'Browser tracked task' });
    await actionsOf(trackedRow).click();
    const blocked = trackedRow.getByRole('menuitem', { name: /^Delete…/ });
    await expect(blocked).toBeDisabled();
    await expect(blocked).toContainText('It has tracked time: archive it instead.');
    // Arrow keys reach the disabled item and its reason; activating it does nothing.
    await expect(trackedRow.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
    await page.keyboard.press('End');
    await expect(blocked).toBeFocused();
    await expect(blocked).toHaveAttribute('aria-disabled', 'true');
    await page.keyboard.press('Enter');
    await expect(blocked).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'Delete this task?' })).toHaveCount(0);
    await page.keyboard.press('Escape');
    const created1440 = page.getByRole('row').filter({ hasText: 'Browser new task 1440' });
    await rowMenu(created1440, 'Delete…');
    const deleting = page.getByRole('dialog', { name: 'Delete this task?', exact: true });
    await expect(deleting).toContainText('cannot be undone');
    await deleting.getByRole('button', { name: 'Delete task', exact: true }).click();
    await expect(deleting).not.toBeVisible();
    await expect(created1440).toHaveCount(0);
    assert.equal(sql(`SELECT count(*) FROM tasks WHERE name='Browser new task 1440' AND org_id='${actor.org_id}'`), '0');

    // Selection: one action archives the tasks with time and deletes the others.
    const other = page.getByRole('table', { name: 'Other tasks', exact: true });
    await other.getByRole('row').filter({ hasText: 'Browser tracked task' }).getByRole('checkbox').click();
    await other.getByRole('row').filter({ hasText: 'Browser unused task' }).getByRole('checkbox').click();
    const bar = page.getByRole('group', { name: 'Actions for the selected rows' });
    await expect(bar).toContainText('2 selected');
    await expect(other.getByRole('row').filter({ hasText: 'Browser tracked task' })).toHaveClass(/selected/);
    await shot('tasks-selection');
    await bar.getByRole('button', { name: 'Archive or delete…', exact: true }).click();
    const removing = page.getByRole('dialog', { name: 'Archive or delete 2 tasks?', exact: true });
    await expect(removing).toContainText('Tasks with tracked time are archived');
    await expect(removing).toContainText('1 task has time and will be archived.');
    await expect(removing).toContainText('1 task has no time and will be deleted.');
    await removing.getByRole('button', { name: 'Archive or delete', exact: true }).click();
    await expect(removing).not.toBeVisible();
    await expect(page.locator('.toast').filter({ hasText: '1 archived, 1 deleted.' })).toBeVisible();
    await expect(bar).toHaveCount(0);
    assert.equal(sql(`SELECT active FROM tasks WHERE id='${tracked}'`), 'f');
    assert.equal(sql(`SELECT count(*) FROM tasks WHERE id='${unused}'`), '0');
    // The selection is taken in id order: the tracked task, then the unused one.
    assert.equal(sql(`SELECT string_agg(action, ',' ORDER BY id) FROM audit_log WHERE entity_type='task' AND entity_id IN ('${tracked}','${unused}')`), 'task_archived,task_deleted');

    // The archived list restores a row at once.
    await page.locator('#tasks-status-trigger').click();
    await page.getByRole('menuitem', { name: /^Archived tasks/ }).click();
    const archivedRow = page.getByRole('row').filter({ hasText: 'Browser tracked task' });
    await expect(archivedRow).toHaveCount(1);
    await expect(row).toHaveCount(0);
    await shot('tasks-archived');
    await archivedRow.getByRole('button', { name: 'Restore Browser tracked task', exact: true }).click();
    await expect(page.locator('.toast').filter({ hasText: 'Task restored to the catalog.' })).toBeVisible();
    await expect(archivedRow).toHaveCount(0);
    assert.equal(sql(`SELECT active FROM tasks WHERE id='${tracked}'`), 't');
    await page.locator('#tasks-status-trigger').click();
    await page.getByRole('menuitem', { name: /^Active tasks/ }).click();

    // Archive from the row still asks first.
    await rowMenu(page.getByRole('row').filter({ hasText: 'Browser tracked task' }), 'Archive');
    const archiving = page.getByRole('dialog', { name: 'Archive this task?', exact: true });
    await expect(archiving).toContainText('every project');
    await archiving.getByRole('button', { name: 'Confirm archive', exact: true }).click();
    await expect(archiving).not.toBeVisible();
    await expect(page.getByRole('row').filter({ hasText: 'Browser tracked task' })).toHaveCount(0);

    // Export: the dialog links to the file for the chosen status and format.
    await page.getByRole('button', { name: 'Export', exact: true }).click();
    const exporting = page.getByRole('dialog', { name: 'Export tasks', exact: true });
    // It starts at the list on screen.
    await expect(exporting.getByRole('button', { name: 'Active', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(exporting).toContainText('the search does not apply');
    await exporting.getByRole('button', { name: 'Archived', exact: true }).click();
    const csvHref = await exporting.locator('#tasks-export-dialog-download').getAttribute('href');
    assert.match(csvHref, /^\/api\/tasks\/export\/csv\?status=archived&expected_org_id=/);
    const csv = await context.request.get(`${base}${csvHref}`);
    assert.equal(csv.status(), 200);
    assert.equal(csv.headers()['content-disposition'], 'attachment; filename="archived-tasks.csv"');
    const body = await csv.text();
    assert.match(body, /^Task,Common task,Billable by default,Default hourly rate,Status/);
    assert.match(body, /Browser tracked task,No,Yes,,Archived/);
    await exporting.getByRole('button', { name: 'Excel', exact: true }).click();
    const xlsxHref = await exporting.locator('#tasks-export-dialog-download').getAttribute('href');
    const xlsx = await context.request.get(`${base}${xlsxHref}`);
    assert.equal(xlsx.status(), 200);
    assert.equal(xlsx.headers()['content-disposition'], 'attachment; filename="archived-tasks.xlsx"');
    await page.keyboard.press('Escape');
    await expect(exporting).not.toBeVisible();

    // Without rate or project grants the rate column and adding to all
    // projects go; a reload reads the new access.
    authorize(['task_read_all', 'task_write_all']);
    await page.reload();
    await expect(row).toHaveCount(1);
    await expect(page.getByRole('columnheader', { name: 'Default hourly rate', exact: true })).toHaveCount(0);
    await page.getByRole('button', { name: 'New task', exact: true }).click();
    const creation = page.getByRole('dialog', { name: 'New task', exact: true });
    await expect(creation.locator('#task-rate')).toHaveCount(0);
    await expect(creation.locator('#task-add-all')).toHaveCount(0);
    await creation.getByLabel('Task name', { exact: true }).fill('Browser task without rate');
    await creation.getByRole('button', { name: 'Save task', exact: true }).click();
    await expect(creation).not.toBeVisible();
    createdTasks.push(sql(`SELECT id FROM tasks WHERE org_id='${actor.org_id}' AND name='Browser task without rate'`));
    await rowMenu(row, 'Edit');
    const dialog = page.getByRole('dialog', { name: 'Edit task', exact: true });
    await expect(dialog.locator('#task-rate-action')).toHaveCount(0);
    await dialog.getByLabel('Task name', { exact: true }).fill('Catalog browser renamed');
    await dialog.getByRole('button', { name: 'Save task', exact: true }).click();
    await expect(dialog).not.toBeVisible();
    assert.equal(sql(`SELECT coalesce(default_rate_cents::text, 'none') FROM tasks WHERE id='${task}'`), '8000');
    const renamed = page.getByRole('row').filter({ hasText: 'Catalog browser renamed' });

    // A write after the grant is gone closes the editor and leaves the list read-only.
    await page.getByRole('button', { name: 'New task', exact: true }).click();
    await creation.getByLabel('Task name', { exact: true }).fill('Forbidden browser task');
    authorize(['task_read_all']);
    await creation.getByRole('button', { name: 'Save task', exact: true }).click();
    await expect(creation).not.toBeVisible();
    await expect(page.getByText('You have read-only access to tasks.', { exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'New task', exact: true })).toHaveCount(0);
    assert.equal(sql(`SELECT count(*) FROM tasks WHERE org_id='${actor.org_id}' AND name='Forbidden browser task'`), '0');
    // A reader gets no row menu and no selection.
    await expect(actionsOf(renamed)).toHaveCount(0);
    await expect(renamed.getByRole('checkbox')).toHaveCount(0);
    assert.deepEqual(errors, []);
    console.log('PASS: task catalog search, editing, add to all projects, delete, archive or delete, restore, export and revoked writes');
  } finally {
    await browser.close();
    const ids = [task, tracked, unused, ...createdTasks].filter(id => /^[0-9a-f-]{36}$/.test(id));
    const list = ids.map(id => `'${id}'`).join(',');
    sql(`BEGIN;
      DELETE FROM time_entries WHERE id='${entry}';
      DELETE FROM project_task_settings WHERE task_id IN (${list});
      DELETE FROM project_tasks WHERE task_id IN (${list});
      DELETE FROM audit_log WHERE entity_type='task' AND entity_id IN (${list});
      DELETE FROM tasks WHERE org_id='${actor.org_id}' AND id IN (${list});
      DELETE FROM person_permission_states WHERE id='${state}'; COMMIT;`);
    restoreSeededStates();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
