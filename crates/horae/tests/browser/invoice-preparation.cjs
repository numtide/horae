// Fee/conflict fixtures are restricted to the runner's disposable database.
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const { execFileSync } = require('node:child_process');
const assert = require('node:assert/strict');
const base = process.env.HORAE_TEST_URL;
const target = new URL(base);
const database = new URL(process.env.DATABASE_URL);
assert.ok(['localhost', '127.0.0.1'].includes(target.hostname) && target.port === '8093');
assert.equal(database.pathname, '/horae');
assert.ok(database.searchParams.get('host')?.startsWith('/tmp/'));
const sql = query => execFileSync('psql', [process.env.DATABASE_URL, '-X', '-v', 'ON_ERROR_STOP=1', '-At', '-c', query], { encoding: 'utf8' }).trim();
sql(`BEGIN;
  UPDATE projects SET client_id = (SELECT id FROM clients WHERE name = 'Acme Corp'),
    currency = 'EUR', project_type = 'fixed_fee', starts_on = '2026-09-01'
    WHERE code IN ('ACME-01', 'TECH-01');
  INSERT INTO project_settings (id, org_id, project_id, creator_id, rate_mode,
    fee_mode, fee_amount_cents, terms_days, tax1_bps, po_number)
    SELECT id, org_id, id, (SELECT id FROM users WHERE email = 'admin@example.com'),
      'person', 'single', CASE code WHEN 'ACME-01' THEN 12500 ELSE 90000 END,
      CASE code WHEN 'ACME-01' THEN 14 ELSE 90 END,
      CASE code WHEN 'ACME-01' THEN 2100 ELSE 0 END, code
    FROM projects WHERE code IN ('ACME-01', 'TECH-01');
  COMMIT;`);
const project = JSON.parse(sql(`SELECT row_to_json(p) FROM (SELECT id, name FROM projects WHERE code = 'ACME-01') p`));
const acme = sql("SELECT id FROM clients WHERE name = 'Acme Corp'");
const invoicesBefore = Number(sql('SELECT count(*) FROM invoices'));
const feesBefore = Number(sql('SELECT count(*) FROM project_fee_occurrences'));

/** "2026-09-01" as the calendar names its day: "1 September 2026". */
const dayLabel = iso => new Date(`${iso}T00:00:00Z`).toLocaleDateString('en-GB', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' });

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const errors = [];
  const pending = new Set();
  page.on('pageerror', error => errors.push(error.stack || error.message));
  page.on('request', request => { if (new URL(request.url()).pathname.startsWith('/api/')) pending.add(request); });
  page.on('requestfinished', request => pending.delete(request));
  page.on('requestfailed', request => pending.delete(request));
  const readsFinished = () => expect.poll(() => pending.size).toBe(0);
  // "Edit draft" is an item of the detail header's "More" menu; it opens the
  // editor screen.
  const editValues = async target => {
    await target.locator('#invoice-actions-trigger').click();
    await target.locator('#invoice-edit').click();
    await expect(target).toHaveURL(/\/invoices\/[0-9a-f-]{36}\/edit$/);
  };
  const pickDate = async (id, iso) => {
    await page.locator(`#${id}`).click();
    const calendar = page.locator(`#${id}-calendar`);
    const day = calendar.getByRole('button', { name: dayLabel(iso), exact: true });
    for (let month = 0; month < 36 && !(await day.count()); month++) {
      await calendar.getByRole('button', { name: 'Previous month', exact: true }).click();
    }
    await day.first().click();
    if (await calendar.isVisible()) await page.keyboard.press('Escape');
    const [year, month, date] = iso.split('-');
    const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
    await expect(page.locator(`#${id}`)).toContainText(`${date} ${months[Number(month) - 1]} ${year}`);
  };
  const choosePeriod = async (from, to) => {
    await page.locator('#inv-period-trigger').click();
    await page.getByRole('menuitem', { name: 'Custom dates', exact: true }).click();
    await pickDate('inv-from', from);
    await pickDate('inv-to', to);
  };
  const generate = page.getByRole('button', { name: 'Create draft', exact: true });
  const charges = page.getByRole('region', { name: 'Preview', exact: true }).getByRole('table');
  const preparedAmount = page.getByLabel('Fee amount (EUR)', { exact: true });
  const preparedDescription = page.getByLabel('Fee description', { exact: true });
  const refreshFees = page.getByRole('button', { name: 'Reload fee sources', exact: true });
  const retryPreview = page.getByRole('button', { name: 'Try again', exact: true });
  const projectBox = name => page.getByRole('region', { name: 'Projects', exact: true }).getByRole('checkbox', { name, exact: true });
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin', exact: true }).click();
    await page.waitForURL(`${base}/`);
    await page.waitForLoadState('networkidle');
    await page.evaluate(() => sessionStorage.setItem('horae-invoice-request:v1:another-org:another-user', 'Private other-account recovery'));
    await page.getByRole('link', { name: 'Invoices', exact: true }).click();
    await readsFinished();
    // A new invoice is its own screen: step 1 chooses the client, with
    // "Continue" its one Primary; step 2's is "Create draft".
    const clientsLoaded = page.waitForResponse(response => response.url().includes('/api/list_clients') && response.status() === 200);
    await page.getByRole('link', { name: 'New invoice', exact: true }).click();
    await expect(page).toHaveURL(`${base}/invoices/new`);
    await expect(page.getByRole('heading', { name: 'New invoice', exact: true })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Back to Invoices', exact: true })).toBeVisible();
    await (await clientsLoaded).finished();
    await readsFinished();
    await expect(page.getByRole('button', { name: 'Continue', exact: true })).toBeDisabled();
    await page.locator('#inv-client').click();
    await page.getByRole('option', { name: 'Acme Corp', exact: true }).click();
    await page.getByRole('button', { name: 'Continue', exact: true }).click();
    await expect(page).toHaveURL(`${base}/invoices/new/client/${acme}`);
    await choosePeriod('2026-09-01', '2026-09-30');
    // Leaving the document asks natively; navigation inside the app asks in
    // the app, to discard unsaved changes or to wait for a pending request.
    const rejectNavigation = async (action, type = 'dirty') => {
      const url = page.url();
      const length = await page.evaluate(() => history.length);
      if (type === 'beforeunload') {
        const nextDialog = page.waitForEvent('dialog', { timeout: 5000 });
        const navigation = action();
        const dialog = await nextDialog;
        assert.equal(dialog.type(), type);
        await dialog.dismiss();
        await navigation;
      } else {
        await action();
        const [held, stay] = type === 'pending'
          ? [page.getByRole('dialog', { name: 'Wait before leaving', exact: true }), 'Stay on this page']
          : [page.getByRole('dialog', { name: 'Discard unsaved invoice changes?', exact: true }), 'Keep editing'];
        await held.getByRole('button', { name: stay, exact: true }).click();
        await expect(held).toBeHidden();
      }
      await expect(page).toHaveURL(url);
      assert.equal(await page.evaluate(() => history.length), length);
    };
    // Different project values need a choice before anything can be created.
    await expect(page.getByRole('status').filter({ hasText: 'different invoice values' })).toBeVisible();
    await rejectNavigation(() => page.locator('a.nav-item[href^="/clients"]').click());
    await rejectNavigation(() => page.evaluate(() => history.back()));
    await rejectNavigation(() => page.evaluate(() => history.replaceState(history.state, '', '/clients')));
    await expect(page.locator('#inv-to')).toContainText('30 Sep 2026');
    await expect(generate).toBeDisabled();
    await expect(page.getByLabel('Days until payment is due', { exact: true })).toHaveValue('');
    await page.getByRole('button', { name: `Use the values of ${project.name}`, exact: true }).click();
    await expect(page.getByLabel('Days until payment is due', { exact: true })).toHaveValue('14');
    // The preview follows the values without a separate review step.
    await expect(generate).toBeEnabled();
    await expect(charges.locator('tbody tr')).toHaveCount(2);
    await expect(charges.locator('tfoot tr').last()).toHaveText(/TotalEUR 1,240.25/);
    for (const row of await charges.locator('tbody tr').all()) {
      await expect(row.locator('td').nth(1)).toHaveText('—');
      await expect(row.locator('td').nth(2)).toHaveText('—');
    }
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore);
    assert.equal(Number(sql('SELECT count(*) FROM project_fee_occurrences')), feesBefore);
    // Every project ticked: the Projects total adds up the rows, time and fees.
    const projectTable = page.getByRole('region', { name: 'Projects', exact: true }).getByRole('table');
    const projectsTotal = projectTable.locator('tfoot tr');
    const cents = text => text === '—' ? 0 : Number(text.replace(/[^0-9]/g, ''));
    const minutes = text => {
      if (text === '—') return 0;
      const [hours, mins] = text.split(':').map(Number);
      return hours * 60 + mins;
    };
    const projectRows = await projectTable.locator('tbody tr').all();
    const rowFees = await Promise.all(projectRows.map(async row => cents(await row.locator('td').last().innerText())));
    const rowTime = await Promise.all(projectRows.map(async row => minutes(await row.locator('td').nth(-2).innerText())));
    assert.ok(rowFees.filter(fee => fee > 0).length >= 2, `two projects with fees: ${rowFees}`);
    assert.equal(cents(await projectsTotal.locator('td').last().innerText()), rowFees.reduce((a, b) => a + b, 0));
    assert.equal(minutes(await projectsTotal.locator('td').nth(-2).innerText()), rowTime.reduce((a, b) => a + b, 0));
    await projectBox('All projects').click();
    await expect(page.getByText('Select at least one project.')).toBeVisible();
    await expect(generate).toBeDisabled();
    // Nothing ticked: the total is empty, not zero.
    await expect(projectsTotal.getByRole('rowheader', { name: 'Total', exact: true })).toBeVisible();
    await expect(projectsTotal.locator('td').last()).toHaveText('—');
    await projectBox(project.name).click();
    await expect(generate).toBeEnabled();
    // The row's checkbox takes its name from the project cell, not a copy of it.
    await expect(projectBox(project.name)).not.toHaveAttribute('aria-label');
    // One project ticked: the total is that project's fees.
    const projectRow = projectTable.locator('tbody tr').filter({ has: page.getByRole('checkbox', { name: project.name, exact: true }) });
    await expect(projectRow.locator('td').last()).toHaveText(/^EUR /);
    await expect(projectsTotal.locator('td').last()).toHaveText(await projectRow.locator('td').last().innerText());
    // A failed preview keeps the form and offers to try again.
    await page.route('**/api/prepare_invoice*', route => route.abort());
    await page.getByLabel('PO number', { exact: true }).fill('Fee review retry');
    await expect(page.locator('.alert-danger')).toBeVisible();
    await expect(generate).toBeDisabled();
    await expect(page.getByLabel('PO number', { exact: true })).toHaveValue('Fee review retry');
    await readsFinished();
    await page.unroute('**/api/prepare_invoice*');
    await retryPreview.click();
    await expect(generate).toBeEnabled();
    await expect(charges.locator('tbody tr')).toHaveCount(1);
    await expect(charges.locator('tfoot tr').last()).toHaveText(/TotalEUR 151.25/);
    await expect(page.getByRole('group', { name: 'Fees to invoice', exact: true })).toBeVisible();
    await expect(refreshFees).toBeVisible();
    const originalDescription = await preparedDescription.inputValue();
    await preparedAmount.fill('unfinished amount');
    await preparedDescription.fill('Keep these local fee edits');
    await page.getByLabel('Days until payment is due', { exact: true }).fill('unfinished days');
    await page.route('**/api/prepare_invoice*', route => route.abort(), { times: 1 });
    await refreshFees.click();
    await expect(page.locator('.alert-danger').first()).toBeVisible();
    await expect(preparedAmount).toHaveValue('unfinished amount');
    await expect(preparedDescription).toHaveValue('Keep these local fee edits');
    await refreshFees.click();
    await expect(refreshFees).toBeEnabled();
    await expect(preparedAmount).toHaveValue('unfinished amount');
    await expect(page.getByLabel('Days until payment is due', { exact: true })).toHaveValue('unfinished days');
    sql(`UPDATE project_settings SET fee_mode='monthly',monthly_day='first' WHERE project_id='${project.id}'`);
    await refreshFees.click();
    await expect(page.getByRole('button', { name: 'Remove unavailable fee edits', exact: true })).toHaveCount(1);
    await expect(preparedAmount).toHaveCount(2);
    await expect(preparedAmount.first()).toHaveValue('unfinished amount');
    await expect(preparedDescription.first()).toHaveValue('Keep these local fee edits');
    const feeChoices = page.getByRole('group', { name: 'Fees to invoice', exact: true }).getByRole('checkbox');
    await expect(feeChoices.first()).toBeDisabled();
    await expect(feeChoices.last()).not.toBeChecked();
    await expect(generate).toBeDisabled();
    sql(`UPDATE project_settings SET fee_mode='single',monthly_day=NULL WHERE project_id='${project.id}'`);
    await refreshFees.click();
    await expect(refreshFees).toBeEnabled();
    await expect(feeChoices.first()).toBeEnabled();
    await page.getByRole('button', { name: 'Remove unavailable fee edits', exact: true }).click();
    await expect(preparedAmount).toHaveCount(1);
    await expect(preparedAmount).toHaveValue('unfinished amount');
    sql(`UPDATE projects SET currency='USD' WHERE id='${project.id}'`);
    await refreshFees.click();
    await expect(page.getByLabel('Fee amount (USD)', { exact: true })).toHaveValue('125.00');
    await expect(preparedAmount).toHaveValue('unfinished amount');
    await expect(feeChoices.last()).not.toBeChecked();
    sql(`UPDATE projects SET currency='EUR' WHERE id='${project.id}'`);
    await refreshFees.click();
    await expect(refreshFees).toBeEnabled();
    await page.getByRole('button', { name: 'Remove unavailable fee edits', exact: true }).click();
    await expect(preparedDescription).toHaveValue('Keep these local fee edits');
    await preparedAmount.fill('125.00');
    await preparedDescription.fill(originalDescription);
    await page.getByLabel('Days until payment is due', { exact: true }).fill('14');
    await expect(generate).toBeEnabled();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore);
    assert.equal(Number(sql('SELECT count(*) FROM project_fee_occurrences')), feesBefore);
    await expect(charges.locator('tbody')).toContainText('Agreed: EUR 125.00');
    await expect(charges.locator('tbody')).toContainText('Invoiced (including drafts): EUR 0.00');
    await expect(charges.locator('tbody')).toContainText('Available: EUR 125.00');
    await expect(charges.locator('tbody')).toContainText('Proposed net before tax: EUR 125.00');
    await page.evaluate(() => {
      window.originalInvoiceSetItem = Storage.prototype.setItem;
      Storage.prototype.setItem = function(key, value) {
        if (key.startsWith('horae-invoice-request:v1:')) throw new DOMException('Full', 'QuotaExceededError');
        return window.originalInvoiceSetItem.call(this, key, value);
      };
    });
    await generate.click();
    await expect(page.locator('.alert-danger')).toContainText('No invoice request was sent');
    await expect(generate).toBeEnabled();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore);
    await page.evaluate(() => { Storage.prototype.setItem = window.originalInvoiceSetItem; delete window.originalInvoiceSetItem; });
    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), true);
    }
    // A refused request is out of date: the screen previews again, and only
    // the new preview can create the draft.
    for (const amount of [13000, 12500]) {
      sql(`UPDATE project_settings SET fee_amount_cents=${amount} WHERE project_id='${project.id}'`);
      await generate.click();
      await expect(page.locator('.alert-danger')).toContainText('sources or fee balances changed');
      assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore);
      assert.equal(Number(sql('SELECT count(*) FROM project_fee_occurrences')), feesBefore);
      await expect(charges.locator('tbody')).toContainText(`Agreed: EUR ${amount === 13000 ? '130.00' : '125.00'}`);
      await expect(generate).toBeEnabled();
    }
    let committed;
    let initialPayload;
    await page.route('**/api/generate_invoice*', async route => {
      initialPayload = route.request().postDataJSON();
      const response = await route.fetch();
      assert.equal(response.status(), 200);
      committed = await response.json();
      await route.abort();
    }, { times: 1 });
    await generate.click();
    await expect(page.getByRole('button', { name: 'Retry creating the draft', exact: true })).toBeEnabled();
    // The header has no Cancel: leaving goes through the back link and its guard.
    await expect(page.locator('.page-header').getByRole('button', { name: 'Cancel', exact: true })).toHaveCount(0);
    await expect(page.getByLabel('PO number', { exact: true })).toBeDisabled();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 1);
    await rejectNavigation(() => page.evaluate(() => history.back()), 'pending');
    await rejectNavigation(() => page.evaluate(() => location.reload()), 'beforeunload');
    page.once('dialog', dialog => dialog.accept());
    await page.reload();
    await expect(page.getByRole('button', { name: 'Recover invoice request', exact: true })).toBeVisible();
    await expect(page.getByRole('link', { name: 'New invoice', exact: true })).toHaveCount(0);
    const recoveryBeforeContext = await page.evaluate(() => Object.entries(sessionStorage));
    const otherClient = sql("SELECT id FROM clients WHERE name = 'TechStart Inc'");
    for (const client of [otherClient, 'not-a-client']) {
      page.once('dialog', dialog => dialog.accept());
      await page.goto(`${base}/invoices/new/client/${client}`);
      await expect(page.getByRole('button', { name: 'Recover invoice request', exact: true })).toBeVisible();
      await expect(page.getByRole('link', { name: 'Change client', exact: true })).toHaveCount(0);
      assert.deepEqual(await page.evaluate(() => Object.entries(sessionStorage)), recoveryBeforeContext);
      assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 1);
    }
    await page.evaluate(() => {
      window.originalInvoiceRemoveItem = Storage.prototype.removeItem;
      Storage.prototype.removeItem = function(key) {
        if (key.startsWith('horae-invoice-request:v1:')) throw new Error('Cannot clear storage');
        return window.originalInvoiceRemoveItem.call(this, key);
      };
    });
    const retried = page.waitForRequest(request => request.url().includes('/api/generate_invoice'));
    const generated = page.waitForResponse(response => response.url().includes('/api/generate_invoice') && response.status() === 200);
    await page.getByRole('button', { name: 'Recover invoice request', exact: true }).click();
    assert.deepEqual((await retried).postDataJSON(), initialPayload);
    const result = await (await generated).json();
    assert.equal(result.invoice.id, committed.invoice.id);
    assert.deepEqual([result.invoice.terms_days, result.invoice.po_number, result.invoice.total_cents], [14, 'Fee review retry', 15125]);
    assert.equal(result.lines.length, 1);
    assert.equal(result.lines[0].minutes, null);
    assert.ok(result.lines[0].fee_occurrence_id);
    await expect(page.locator('.alert-danger')).toContainText('The invoice is saved, but its recovery record could not be cleared');
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 1);
    await page.evaluate(() => { Storage.prototype.removeItem = window.originalInvoiceRemoveItem; delete window.originalInvoiceRemoveItem; });
    const recoveredAgain = page.waitForRequest(request => request.url().includes('/api/generate_invoice'));
    await page.getByRole('button', { name: 'Recover invoice request', exact: true }).click();
    assert.deepEqual((await recoveredAgain).postDataJSON(), initialPayload);
    await expect(page).toHaveURL(`${base}/invoices/${result.invoice.id}`);
    await expect(page.locator('#invoice-actions-trigger')).toBeEnabled();
    await readsFinished();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 1);
    assert.equal(Number(sql('SELECT count(*) FROM project_fee_occurrences')), feesBefore + 1);
    assert.deepEqual(await page.evaluate(() => Object.entries(sessionStorage).filter(([key]) => key.startsWith('horae-invoice-request:v1:'))), [['horae-invoice-request:v1:another-org:another-user', 'Private other-account recovery']]);
    const saveChanges = page.getByRole('button', { name: 'Save draft', exact: true });
    const saved = page.locator('.toast').filter({ hasText: 'Draft saved' });
    await editValues(page);
    await expect(page.getByLabel('Fee amount (EUR)', { exact: true })).toHaveValue('125.00');
    await page.getByLabel('Discount (%)', { exact: true }).fill('10');
    await expect(saveChanges).toBeEnabled();
    await saveChanges.click();
    await expect(saved).toBeVisible();
    assert.equal(Number(sql(`SELECT sum(net_before_tax_cents) FROM invoice_line_items WHERE invoice_id='${result.invoice.id}'`)), 11250);
    await readsFinished();
    const startAcme = async (periodTo = '2026-09-30') => {
      await page.getByRole('link', { name: 'Invoices', exact: true }).first().click();
      await readsFinished();
      await page.getByRole('link', { name: 'New invoice', exact: true }).click();
      await readsFinished();
      await page.locator('#inv-client').click();
      await page.getByRole('option', { name: 'Acme Corp', exact: true }).click();
      await page.getByRole('button', { name: 'Continue', exact: true }).click();
      await expect(page).toHaveURL(`${base}/invoices/new/client/${acme}`);
      await choosePeriod('2026-09-01', periodTo);
    };
    await startAcme();
    await expect(page.getByRole('status').filter({ hasText: 'different invoice values' })).toBeVisible();
    await projectBox('All projects').click();
    await projectBox(project.name).click();
    await page.getByRole('button', { name: `Use the values of ${project.name}`, exact: true }).click();
    await expect(generate).toBeEnabled();
    await expect(charges.locator('tbody tr')).toHaveCount(1);
    await expect(charges.locator('tbody tr').first().locator('td').last()).toHaveText(/12.50/);
    await expect(charges.locator('tbody')).toContainText('Agreed: EUR 125.00');
    await expect(charges.locator('tbody')).toContainText('Invoiced (including drafts): EUR 112.50');
    await expect(charges.locator('tbody')).toContainText('Available: EUR 12.50');
    await expect(charges.locator('tbody')).toContainText('Proposed net before tax: EUR 12.50');
    // Leaving a changed invoice asks before discarding it.
    const discardInvoice = page.getByRole('dialog', { name: 'Discard unsaved invoice changes?', exact: true })
      .getByRole('button', { name: 'Discard changes', exact: true });
    await page.getByRole('link', { name: 'Back to Invoices', exact: true }).click();
    await discardInvoice.click();
    // The list's filters are its query, so an unfiltered list ends in `?`.
    await expect(page).toHaveURL(/\/invoices\??$/);
    await readsFinished();
    await page.goto(`${base}/invoices/${result.invoice.id}`);
    await editValues(page);
    const feeAmount = page.getByLabel('Fee amount (EUR)', { exact: true });
    const feeDescription = page.getByLabel('Fee description', { exact: true });
    const editor = page.locator('[data-editor-kind="invoice"]');
    await feeAmount.fill('-1');
    await expect(page.locator('.alert-danger')).toContainText('cannot be negative');
    await expect(saveChanges).toBeDisabled();
    await feeAmount.fill('60.00');
    await feeDescription.fill('First installment');
    await rejectNavigation(() => page.locator('a.nav-item[href^="/clients"]').click());
    await rejectNavigation(() => page.evaluate(() => history.replaceState(history.state, '', '/clients')));
    await rejectNavigation(() => page.evaluate(() => location.reload()), 'beforeunload');
    await expect(feeDescription).toHaveValue('First installment');
    await expect(saveChanges).toBeEnabled();
    await expect(editor).toContainText('left after this one EUR 71.00');
    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), true);
      await feeAmount.focus();
      await page.keyboard.press('Tab');
      await expect(saveChanges).toBeFocused();
    }
    let committedEdit;
    await page.route('**/api/save_invoice_draft*', async route => {
      committedEdit = route.request().postDataJSON();
      const response = await route.fetch();
      assert.equal(response.status(), 200);
      await route.abort();
    }, { times: 1 });
    await saveChanges.click();
    const retrySave = page.getByRole('button', { name: 'Retry saving', exact: true });
    await expect(retrySave).toBeEnabled();
    await expect(feeAmount).toBeDisabled();
    await expect(page.getByRole('button', { name: 'Discard changes', exact: true })).toBeDisabled();
    const committedRevision = sql(`SELECT edit_revision FROM invoices WHERE id='${result.invoice.id}'`);
    await rejectNavigation(() => page.locator('a.nav-item[href^="/clients"]').click(), 'pending');
    // The editor was opened from the invoice inside the app, so going back is
    // an in-app navigation, blocked like the sidebar link.
    await rejectNavigation(() => page.evaluate(() => history.back()), 'pending');
    await rejectNavigation(() => page.evaluate(() => location.reload()), 'beforeunload');
    page.once('dialog', dialog => dialog.accept());
    await page.reload();
    await expect(page.getByRole('button', { name: 'Recover invoice request', exact: true })).toBeVisible();
    const editRetried = page.waitForRequest(request => request.url().includes('/api/save_invoice_draft'));
    await page.getByRole('button', { name: 'Recover invoice request', exact: true }).click();
    assert.deepEqual((await editRetried).postDataJSON(), committedEdit);
    await expect(page).toHaveURL(`${base}/invoices/${result.invoice.id}`);
    await expect(page.locator('#invoice-actions-trigger')).toBeEnabled();
    assert.equal(sql(`SELECT edit_revision FROM invoices WHERE id='${result.invoice.id}'`), committedRevision);
    assert.equal(Number(sql(`SELECT net_before_tax_cents FROM invoice_line_items WHERE invoice_id='${result.invoice.id}'`)), 5400);
    await page.reload();
    await expect(page.getByRole('cell', { name: 'First installment', exact: true })).toBeVisible();
    await editValues(page);
    await feeAmount.fill('140.00');
    await expect(editor).toContainText('left after this one EUR -1.00');
    await expect(editor).toContainText('Over-invoiced');
    await saveChanges.click();
    const dialog = page.getByRole('dialog', { name: 'Confirm over-invoicing', exact: true });
    await expect(dialog).toContainText('excess EUR 1.00');
    await page.keyboard.press('Escape');
    await expect(dialog).not.toBeVisible();
    assert.equal(sql(`SELECT edit_revision FROM invoices WHERE id='${result.invoice.id}'`), committedRevision);
    await saveChanges.click();
    await dialog.getByRole('button', { name: 'Cancel over-invoicing', exact: true }).click();
    assert.equal(sql(`SELECT edit_revision FROM invoices WHERE id='${result.invoice.id}'`), committedRevision);
    await feeAmount.fill('139.00');
    await expect(editor).toContainText('left after this one EUR -0.10');
    await expect(saveChanges).toBeEnabled();
    await saveChanges.click();
    await expect(dialog).toContainText('excess EUR 0.10');
    await dialog.getByRole('button', { name: 'Confirm excess and save', exact: true }).click();
    await expect(saved).toBeVisible();
    // Close it so the next "Draft saved" can only come from the next save.
    await saved.getByRole('button', { name: 'Close', exact: true }).click();
    await expect(saved).toHaveCount(0);
    assert.equal(Number(sql(`SELECT net_before_tax_cents FROM invoice_line_items WHERE invoice_id='${result.invoice.id}'`)), 12510);
    assert.equal(Number(sql(`SELECT amount_cents FROM project_fee_occurrences WHERE project_id='${project.id}'`)), 12500);
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 1);
    // A draft saved from another tab: this one's edits are reviewed against the
    // old revision, so it cannot save them and keeps what was typed.
    const stalePage = await context.newPage();
    stalePage.on('pageerror', error => errors.push(error.stack || error.message));
    await stalePage.goto(`${base}/invoices/${result.invoice.id}`);
    await editValues(stalePage);
    await expect(stalePage.getByLabel('Fee amount (EUR)', { exact: true })).toHaveValue('139.00');
    await feeAmount.fill('100.00');
    await expect(saveChanges).toBeEnabled();
    await saveChanges.click();
    await expect(saved).toBeVisible();
    await stalePage.getByLabel('Fee description', { exact: true }).fill('Keep this unsaved description');
    await expect(stalePage.locator('.alert-danger')).toContainText('This invoice changed');
    await expect(stalePage.getByLabel('Fee description', { exact: true })).toHaveValue('Keep this unsaved description');
    await expect(stalePage.getByRole('button', { name: 'Save draft', exact: true })).toBeDisabled();
    assert.equal(Number(sql(`SELECT amount_cents FROM invoice_line_items WHERE invoice_id='${result.invoice.id}'`)), 10000);
    await stalePage.close();
    const newFeeInvoice = async (selectedProject = project, periodTo = '2026-09-30', feeCount = 1) => {
      await readsFinished();
      await startAcme(periodTo);
      await projectBox('All projects').click();
      await projectBox(selectedProject.name).click();
      const useDefaults = page.getByRole('button', { name: `Use the values of ${selectedProject.name}`, exact: true });
      await expect(page.getByRole('group', { name: 'Fees to invoice', exact: true }).getByRole('checkbox').or(useDefaults).first()).toBeVisible();
      if (await useDefaults.isVisible()) await useDefaults.click();
      await expect(page.getByRole('group', { name: 'Fees to invoice', exact: true }).getByRole('checkbox')).toHaveCount(feeCount);
      await readsFinished();
    };
    await newFeeInvoice();
    await expect(feeAmount).toHaveValue('35.00');
    const includeFee = page.getByRole('group', { name: 'Fees to invoice', exact: true }).getByRole('checkbox');
    await includeFee.uncheck();
    await expect(charges.locator('tbody tr')).toHaveCount(0);
    await expect(charges.locator('tfoot tr').last()).toHaveText(/TotalEUR 0.00/);
    await expect(generate).toBeDisabled();
    await includeFee.check();
    await feeAmount.fill('-1');
    await expect(page.locator('.alert-danger')).toContainText('cannot be negative');
    await expect(feeAmount).toHaveValue('-1');
    await expect(generate).toBeDisabled();
    await feeAmount.fill('20.00');
    await feeDescription.fill('Second installment');
    await page.getByLabel('Discount (%)', { exact: true }).fill('10');
    await expect(charges.locator('tbody')).toContainText('Proposed net before tax: EUR 18.00');
    await expect(generate).toBeEnabled();
    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), true);
      await feeAmount.focus();
      await page.keyboard.press('Tab');
      await expect(refreshFees).toBeFocused();
    }
    let partialPayload;
    await page.route('**/api/generate_invoice*', async route => {
      partialPayload = route.request().postDataJSON();
      const response = await route.fetch();
      assert.equal(response.status(), 200);
      await route.abort();
    }, { times: 1 });
    await generate.click();
    await expect(page.getByRole('button', { name: 'Retry creating the draft', exact: true })).toBeEnabled();
    await expect(feeAmount).toBeDisabled();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 2);
    const partialRetry = page.waitForRequest(request => request.url().includes('/api/generate_invoice'));
    await page.getByRole('button', { name: 'Retry creating the draft', exact: true }).click();
    assert.deepEqual((await partialRetry).postDataJSON(), partialPayload);
    // A created draft opens in the editor.
    await expect(page).toHaveURL(/\/invoices\/[0-9a-f-]{36}\/edit$/);
    await expect(page.getByLabel('Fee description', { exact: true })).toHaveValue('Second installment');
    assert.equal(Number(sql(`SELECT sum(net_before_tax_cents) FROM invoice_line_items WHERE fee_occurrence_id='${result.lines[0].fee_occurrence_id}'`)), 10800);
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 2);
    await newFeeInvoice();
    await expect(feeAmount).toHaveValue('17.00');
    await feeAmount.fill('18.00');
    await expect(charges.locator('tbody')).toContainText('Proposed net before tax: EUR 18.00');
    await expect(generate).toBeEnabled();
    await generate.click();
    await expect(dialog).toContainText('excess EUR 1.00');
    await page.keyboard.press('Escape');
    await expect(dialog).not.toBeVisible();
    await generate.click();
    await dialog.getByRole('button', { name: 'Cancel over-invoicing', exact: true }).click();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 2);
    await feeAmount.fill('19.00');
    await expect(charges.locator('tbody')).toContainText('Proposed net before tax: EUR 19.00');
    await expect(generate).toBeEnabled();
    await generate.click();
    await expect(dialog).toContainText('excess EUR 2.00');
    await dialog.getByRole('button', { name: 'Confirm excess and create', exact: true }).click();
    await expect(page).toHaveURL(/\/invoices\/[0-9a-f-]{36}\/edit$/);
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 3);
    assert.equal(Number(sql(`SELECT sum(net_before_tax_cents) FROM invoice_line_items WHERE fee_occurrence_id='${result.lines[0].fee_occurrence_id}'`)), 12700);
    assert.equal(Number(sql(`SELECT amount_cents FROM project_fee_occurrences WHERE project_id='${project.id}'`)), 12500);
    await newFeeInvoice();
    await expect(includeFee).not.toBeChecked();
    await expect(feeAmount).toHaveValue('0.00');
    await expect(generate).toBeDisabled();
    await expect(page.getByRole('group', { name: 'Fees to invoice', exact: true })).toContainText('Remaining: EUR -2.00');
    await feeAmount.fill('10.00');
    await includeFee.check();
    await expect(charges.locator('tbody tr')).toHaveCount(1);
    await expect(generate).toBeEnabled();
    await generate.click();
    await expect(dialog).toContainText('excess EUR 12.00');
    await dialog.getByRole('button', { name: 'Cancel over-invoicing', exact: true }).click();
    assert.equal(Number(sql('SELECT count(*) FROM invoices')), invoicesBefore + 3);
    await page.locator('a.nav-item[href^="/clients"]').click();
    await discardInvoice.click();
    await expect(page).toHaveURL(/\/clients\??$/);
    await page.evaluate(() => {
      window.originalInvoiceGetItem = Storage.prototype.getItem;
      Storage.prototype.getItem = function(key) {
        if (key.startsWith('horae-invoice-request:v1:')) throw new Error('Cannot read storage');
        return window.originalInvoiceGetItem.call(this, key);
      };
    });
    await page.getByRole('link', { name: 'Invoices', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Try again', exact: true })).toBeVisible();
    await expect(page.getByRole('link', { name: 'New invoice', exact: true })).toHaveCount(0);
    await page.evaluate(() => { Storage.prototype.getItem = window.originalInvoiceGetItem; delete window.originalInvoiceGetItem; });
    await page.getByRole('button', { name: 'Try again', exact: true }).click();
    await expect(page.getByRole('link', { name: 'New invoice', exact: true })).toBeVisible();
    await page.goto(`${base}/projects/${project.id}`);
    await expect(page.getByRole('region', { name: 'Project details', exact: true })).toBeVisible();
    await readsFinished();
    await expect(page.getByRole('region', { name: 'Project fee balances', exact: true })).toHaveCount(0);

    let preparationRequest;
    page.on('request', request => { if (request.url().includes('/api/prepare_invoice')) preparationRequest = request; });
    await newFeeInvoice();
    const balances = page.getByRole('group', { name: 'Fees to invoice', exact: true });
    await expect(balances).toContainText('Invoiced (including drafts): EUR 127.00');
    await expect(balances).toContainText('Remaining: EUR -2.00');
    await expect(balances).toContainText('Over-invoiced');
    for (const width of [390, 768, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await expect(balances).toBeVisible();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    }
    await page.route('**/api/prepare_invoice*', route => route.abort(), { times: 1 });
    await page.getByLabel('PO number', { exact: true }).fill('Retry the preview');
    await expect(page.locator('.alert-danger')).toBeVisible();
    await expect(generate).toBeDisabled();
    await retryPreview.click();
    await expect(page.locator('.alert-danger')).toHaveCount(0);
    await expect(balances).toContainText('Remaining: EUR -2.00');
    assert.ok(preparationRequest);
    const actor = sql("SELECT id FROM users WHERE email = 'admin@example.com'");
    // Take the invoice grants away as the permission editor does (organization
    // row first) and put the seeded state back afterwards.
    const grants = sql(`SELECT grants::text FROM person_permission_states WHERE user_id='${actor}'`);
    try {
      sql(`BEGIN;
        UPDATE organizations SET access_revision = access_revision + 1
          WHERE id = (SELECT org_id FROM users WHERE id='${actor}');
        UPDATE person_permission_states SET grants = array_remove(array_remove(grants,
          'invoice_write_all'), 'invoice_read_all') WHERE user_id='${actor}';
        COMMIT;`);
      const response = await context.request.post(preparationRequest.url(), {
        headers: { 'content-type': preparationRequest.headers()['content-type'] }, data: preparationRequest.postData(),
      });
      assert.equal(response.status(), 403);
      const body = await response.text();
      assert.ok(!body.includes('127.00') && !body.includes('12700'));
      page.once('dialog', dialog => dialog.accept());
      await page.goto(`${base}/projects/${project.id}`);
      await expect(page.getByRole('heading', { level: 1, name: `[ACME-01] ${project.name}`, exact: true })).toBeVisible();
      await readsFinished();
      await expect(page.getByRole('region', { name: 'Project fee balances', exact: true })).toHaveCount(0);
    } finally {
      sql(`UPDATE person_permission_states SET grants='${grants}' WHERE user_id='${actor}'`);
    }
    const monthlyProject = JSON.parse(sql("SELECT row_to_json(p) FROM (SELECT id, name FROM projects WHERE code='TECH-01') p"));
    sql(`UPDATE project_settings SET fee_mode='monthly', monthly_day='last' WHERE project_id='${monthlyProject.id}'`);
    await page.reload();
    await newFeeInvoice(monthlyProject, '2026-10-31', 2);
    await expect(balances.getByRole('group')).toHaveCount(2);
    for (const month of ['2026-09', '2026-10']) {
      await expect(balances.getByRole('group', { name: `— ${month} fee` })).toContainText('Remaining: EUR 900.00');
    }
    assert.equal(Number(sql(`SELECT count(*) FROM project_fee_occurrences WHERE project_id='${monthlyProject.id}'`)), 0);
    assert.deepEqual(errors, []);
    console.log('PASS: invoice selection, partial balances, exact excess, dirty/pending navigation, reload recovery, account-scoped replay, storage failure safety and authorized per-occurrence balances in invoice preparation');
  } catch (error) {
    console.error(error);
    console.error({ url: page.url(), errors, page: await page.locator('body').ariaSnapshot({ timeout: 3000 }).catch(failure => failure.message) });
    throw error;
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
