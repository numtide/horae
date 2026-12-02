// Run against an isolated, seeded dev-login instance. No business data is changed.
// HORAE_TEST_URL=http://127.0.0.1:8092 node crates/horae/tests/browser/responsive-layout.cjs
// HORAE_TEST_WEEK selects the Monday of a seeded week for the entry checks.
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const assert = require('node:assert/strict');
const base = process.env.HORAE_TEST_URL;
assert.ok(base, 'Set HORAE_TEST_URL to an isolated test instance');
const week = process.env.HORAE_TEST_WEEK || '2027-10-04';
const monday = new Date(`${week}T00:00:00Z`);
assert.ok(/^\d{4}-\d{2}-\d{2}$/.test(week) && monday.getUTCDay() === 1,
  'HORAE_TEST_WEEK must be a Monday in YYYY-MM-DD format');
const nextWeek = new Date(monday.getTime() + 7 * 86400000).toISOString().slice(0, 10);
const sunday = new Date(monday.getTime() + 6 * 86400000).toISOString().slice(0, 10);

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined, headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 } });
  const errors = [];
  const failures = [];
  page.on('pageerror', error => errors.push({ url: page.url(), stack: error.stack || error.message }));
  page.on('console', message => {
    if (message.type() === 'error' && message.text().includes('panicked at')) console.error(message.text());
  });
  async function visit(path, resource) {
    const ready = page.waitForResponse(r => r.url().includes(`/api/${resource}`) && r.status() === 200);
    await page.goto(`${base}${path}`);
    await (await ready).finished();
  }
  async function check(name, run) {
    try { await run(); console.log(`PASS: ${name}`); }
    catch (error) { failures.push(name); console.error(`FAIL: ${name}: ${error.message}`); }
  }
  async function headersFit() {
    await expect(page.locator('.page-header, .ts-header').first()).toBeVisible();
    const problems = await page.locator('.page-header, .ts-header, .ts-toolbar').evaluateAll(headers => {
      const problems = [];
      if (document.documentElement.scrollWidth > window.innerWidth + 1)
        problems.push(`Page width ${document.documentElement.scrollWidth} exceeds viewport ${window.innerWidth}`);
      for (const header of headers) {
        const bounds = header.getBoundingClientRect();
        const controls = [...header.querySelectorAll('.page-title, button, a, input')]
          .filter(el => el.getClientRects().length);
        for (const el of controls) {
          const box = el.getBoundingClientRect();
          if (box.left < bounds.left - 1 || box.right > bounds.right + 1)
            problems.push(`${el.textContent || el.getAttribute('aria-label')}: outside ${header.className}`);
          if (el.tagName !== 'INPUT' && el.scrollWidth > el.clientWidth + 1)
            problems.push(`${el.textContent}: clipped control text`);
        }
        for (let i = 0; i < controls.length; i++) {
          for (let j = i + 1; j < controls.length; j++) {
            const a = controls[i].getBoundingClientRect(), b = controls[j].getBoundingClientRect();
            if (Math.min(a.right, b.right) > Math.max(a.left, b.left) + 1 &&
                Math.min(a.bottom, b.bottom) > Math.max(a.top, b.top) + 1)
              problems.push(`${controls[i].textContent} overlaps ${controls[j].textContent}`);
          }
        }
      }
      return problems;
    });
    assert.deepEqual(problems, []);
  }
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin' }).click();
    await page.waitForURL(`${base}/`);
    for (const [path, resource] of [
      ['/clients', 'client_overview'], ['/projects', 'get_project_overview'],
      ['/invoices', 'list_invoices'], ['/reports', 'report_time'],
      ['/admin/workspace', 'get_profile_options'], ['/approvals', 'list_approvals'],
      ['/settings/profile', 'get_current_timer'], ['/admin/importers', 'get_current_timer'],
      [`/timesheet/week/${week}`, 'load_timesheet_page'],
      [`/timesheet/day/${week}`, 'load_timesheet_page'],
      [`/timesheet/calendar/${week}`, 'load_timesheet_page'],
    ]) {
      await visit(path, resource);
      if (path === '/reports') await expect(page.getByRole('link', { name: 'Export XLSX', exact: true })).toBeVisible();
      for (const width of [320, 390, 768, 1280, 1440]) {
        await page.setViewportSize({ width, height: 1000 });
        await check(`${path} header at ${width}px`, headersFit);
        if (process.env.HORAE_TEST_SCREENSHOT_DIR && width === 320 && path === `/timesheet/week/${week}`)
          await page.screenshot({ path: `${process.env.HORAE_TEST_SCREENSHOT_DIR}/responsive-timesheet.png` });
      }
    }
    await check('project names and badges stay within aligned columns; scrolling to last-row actions opens editing', async () => {
      await page.setViewportSize({ width: 1280, height: 1000 });
      await visit('/projects', 'get_project_overview');
      await expect(page.locator('.proj-row').first()).toBeVisible();
      if (process.env.HORAE_TEST_SCREENSHOT_DIR)
        await page.screenshot({ path: `${process.env.HORAE_TEST_SCREENSHOT_DIR}/responsive-projects.png` });
      // Stress only rendered labels, not stored project data or server behavior.
      await page.locator('.proj-namelink').first().evaluate(el => {
        el.textContent = 'A long project name with multiple words and an_unbroken_reference_'.repeat(3);
      });
      for (const width of [320, 390, 768, 1280, 1440]) {
        await page.setViewportSize({ width, height: 1000 });
        const geometry = await page.locator('.proj-scroll').evaluate(scroll => {
          const head = [...scroll.querySelector('.proj-head').children].map(el => el.getBoundingClientRect());
          return [...scroll.querySelectorAll('.proj-row')].flatMap(row => {
            const cells = [...row.children].map(el => el.getBoundingClientRect());
            const problems = [];
            cells.forEach((cell, i) => {
              if (Math.abs(cell.x - head[i].x) > 1 || Math.abs(cell.width - head[i].width) > 1)
                problems.push(`column ${i} differs from header`);
            });
            const identity = row.querySelector('.proj-namelink').parentElement;
            const nameCell = identity.getBoundingClientRect();
            for (const el of identity.children) {
              const box = el.getBoundingClientRect();
              if (box.left < nameCell.left - 1 || box.right > nameCell.right + 1 || el.scrollWidth > el.clientWidth + 1)
                problems.push(`${el.textContent}: outside name column`);
            }
            return problems;
          });
        });
        assert.deepEqual(geometry, [], `Project columns at ${width}px`);
      }
      await page.setViewportSize({ width: 320, height: 1000 });
      const last = page.locator('.proj-row').last();
      await last.getByRole('button', { name: 'Actions' }).click();
      await last.getByRole('menu').getByRole('menuitem', { name: 'Edit', exact: true }).click();
      await expect(page).toHaveURL(/\/projects\/[0-9a-f-]{36}\/edit\??$/);
      await expect(page.locator('.np-page').getByRole('heading', { name: 'Edit project', exact: true })).toBeVisible();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), true, 'Shared editor fits a 320px viewport');
      await page.locator('.np-footer').getByRole('button', { name: 'Cancel', exact: true }).click();
    });
    await check('every Timesheet week and Projects column is visible without scrolling from 1280px', async () => {
      // Assumes the expanded rail, the default; narrower screens may scroll inside the grid.
      for (const [path, resource, scroller, columns] of [
        [`/timesheet/week/${week}`, 'load_timesheet_page', '.ts-grid-scroll', ['.ts-total-head', '.ts-body .ts-rowtotal', '.ts-body .ts-del', '.ts-foot .ts-grandtotal']],
        ['/projects', 'get_project_overview', '.proj-scroll', ['.proj-head > :nth-last-child(2)', '.proj-row [id^="project-actions-"][id$="-trigger"]']],
      ]) {
        await visit(path, resource);
        await expect(page.locator(columns[1]).first()).toBeVisible();
        for (const width of [1280, 1440]) {
          await page.setViewportSize({ width, height: 1000 });
          const outside = await page.locator(scroller).evaluate((scroll, columns) => {
            const box = scroll.getBoundingClientRect();
            const problems = [];
            if (scroll.scrollWidth > scroll.clientWidth + 1) problems.push(`scrolls: ${scroll.scrollWidth} > ${scroll.clientWidth}`);
            for (const selector of columns) {
              const el = scroll.querySelector(selector);
              if (!el) { problems.push(`${selector}: missing`); continue; }
              const r = el.getBoundingClientRect();
              if (r.left < box.left - 1 || r.right > box.right + 1) problems.push(`${selector}: ${r.left}..${r.right} outside ${box.left}..${box.right}`);
              if (el.scrollWidth > el.clientWidth + 1) problems.push(`${selector}: clipped text`);
            }
            return problems;
          }, columns);
          assert.deepEqual(outside, [], `${path} at ${width}px`);
        }
      }
    });
    await check('at 1024px name columns keep their minimum and names wrap inside them', async () => {
      await page.setViewportSize({ width: 1024, height: 1000 });
      await visit('/projects', 'get_project_overview');
      await expect(page.locator('.proj-namelink').first()).toBeVisible();
      // A name may wrap only once it fills its column; the type badge moves below it instead.
      const squeezed = await page.locator('.proj-namelink').evaluateAll(links => links.flatMap(link => {
        const column = link.parentElement.getBoundingClientRect();
        const box = link.getBoundingClientRect();
        const range = document.createRange();
        range.selectNodeContents(link);
        const lines = new Set([...range.getClientRects()].map(r => Math.round(r.top))).size;
        return lines > 1 && box.width < column.width - 1 ? [`${link.textContent}: ${box.width}px of ${column.width}px on ${lines} lines`] : [];
      }));
      assert.deepEqual(squeezed, []);
      await visit(`/timesheet/week/${week}`, 'load_timesheet_page');
      const row = page.locator('.ts-body').first();
      await expect(row).toBeVisible();
      // Stress only a rendered label, not stored data.
      await row.locator('.ts-project-title strong').evaluate(el => { el.textContent = 'unbroken_project_reference_'.repeat(4); });
      const geometry = await row.evaluate(row => {
        const name = row.querySelector('.ts-project').getBoundingClientRect();
        // The inline text, not its block, shows where an overflowing name ends.
        const title = row.querySelector('.ts-project-title strong').getBoundingClientRect();
        const monday = row.children[1].getBoundingClientRect();
        const minimum = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--width-name-column')) *
          parseFloat(getComputedStyle(document.documentElement).fontSize);
        return { name: name.width, minimum, titleRight: title.right, monday: monday.left };
      });
      assert.ok(geometry.name >= geometry.minimum - 1, `Timesheet name column ${geometry.name}px is below ${geometry.minimum}px`);
      assert.ok(geometry.titleRight <= geometry.monday + 1, `Timesheet name ends at ${geometry.titleRight}px, past Monday at ${geometry.monday}px`);
    });
    await check('small-screen timesheet pager, date picker and view controls remain usable', async () => {
      await page.setViewportSize({ width: 320, height: 1000 });
      await visit(`/timesheet/week/${week}`, 'load_timesheet_page');
      await page.getByRole('button', { name: 'Next week', exact: true }).click();
      await expect(page).toHaveURL(url => url.pathname === `/timesheet/week/${nextWeek}`);
      await page.getByRole('button', { name: 'Previous week', exact: true }).click();
      await expect(page).toHaveURL(url => url.pathname === `/timesheet/week/${week}`);
      await page.locator('.ts-pager-label').click();
      const picker = page.locator('.dp-pop');
      await expect(picker).toBeVisible();
      const box = await picker.boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= 321, 'Date picker fits viewport');
      await page.mouse.click(4, 4);
      await page.getByRole('button', { name: 'Calendar', exact: true }).click();
      await expect(page).toHaveURL(/\/calendar\//);
      await page.getByRole('button', { name: 'Week view', exact: false }).click();
      await page.getByRole('menu').getByRole('menuitem', { name: 'Day view', exact: true }).click();
      await expect(page).toHaveURL(/span=day/);
      await headersFit();
    });
    await check('admin subnavigation and its content remain reachable on mobile', async () => {
      await page.setViewportSize({ width: 320, height: 1000 });
      await visit('/admin/workspace', 'get_profile_options');
      await expect(page.locator('.adm-main .page-title')).toHaveText('Settings');
      await page.locator('.adm-nav').getByRole('link', { name: 'Importers', exact: true }).click();
      await expect(page).toHaveURL(`${base}/admin/importers`);
      await expect(page.locator('.adm-main .page-title')).toHaveText('Importers');
      const panel = await page.locator('.adm-main').boundingBox();
      assert.ok(panel.width >= 288 && panel.x >= 0 && panel.x + panel.width <= 320);
    });
    await check('day strip scrolls to Sunday and long entry labels do not cover actions', async () => {
      await page.setViewportSize({ width: 320, height: 1000 });
      await visit(`/timesheet/day/${week}`, 'load_timesheet_page');
      const first = page.locator('.ts-day-entry').first();
      await expect(first).toBeVisible();
      await first.locator('.ts-day-entry-project').evaluate(el => { el.textContent = 'unbroken_project_reference_'.repeat(10); });
      await headersFit();
      if (process.env.HORAE_TEST_SCREENSHOT_DIR)
        await page.screenshot({ path: `${process.env.HORAE_TEST_SCREENSHOT_DIR}/responsive-day.png` });
      await first.getByRole('button', { name: /^Edit / }).click();
      await expect(page.getByRole('dialog', { name: /Edit time entry/ })).toBeVisible();
      await page.getByRole('dialog').getByRole('button', { name: 'Cancel', exact: true }).click();
      await page.locator('.ts-daystrip').getByRole('button', { name: /^Sun/ }).click();
      await expect(page).toHaveURL(url => url.pathname === `/timesheet/day/${sunday}`);
      await expect(page.locator('.ts-dayitem.active .ts-dayitem-name')).toHaveText('Sun');
      await headersFit();
    });
    await check('shared toasts keep message and dismiss control inside the viewport at normal and enlarged text', async () => {
      await visit('/components', 'get_current_timer');
      const toasts = page.locator('.gallery-section .toast');
      await expect(toasts).toHaveCount(5);
      // Stress only a rendered label, not stored data.
      await toasts.last().locator('.toast-msg').evaluate(el => { el.textContent = `Draft saved ${'unbroken_reference_'.repeat(6)}`; });
      try {
        for (const theme of ['dark', 'light']) {
          for (const fontSize of ['', '200%']) {
            for (const width of [320, 390, 1440]) {
              const label = `${theme}/${width}px/text ${fontSize || '100%'}`;
              await page.setViewportSize({ width, height: 1000 });
              await page.evaluate(({ theme, fontSize }) => {
                document.documentElement.dataset.theme = theme;
                document.documentElement.style.fontSize = fontSize;
              }, { theme, fontSize });
              await toasts.last().scrollIntoViewIfNeeded();
              const problems = await toasts.evaluateAll(toasts => toasts.flatMap(toast => {
                // Five toasts at 200% text are taller than a phone screen; check each in view.
                toast.scrollIntoView({ block: 'center' });
                const box = toast.getBoundingClientRect(), problems = [];
                const name = toast.querySelector('.toast-msg').textContent.slice(0, 20);
                if (box.left < -1 || box.right > innerWidth + 1) problems.push(`${name}: outside viewport ${box.left}..${box.right}`);
                if (toast.scrollWidth > toast.clientWidth + 1) problems.push(`${name}: content overflows the toast`);
                for (const part of toast.querySelectorAll('.toast-msg, .toast-close')) {
                  const r = part.getBoundingClientRect();
                  if (r.left < box.left - 1 || r.right > box.right + 1 || r.top < box.top - 1 || r.bottom > box.bottom + 1)
                    problems.push(`${name}: ${part.className} outside the toast`);
                }
                const close = toast.querySelector('.toast-close');
                if (close) {
                  const r = close.getBoundingClientRect();
                  if (!close.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))) problems.push(`${name}: dismiss control is covered`);
                }
                return problems;
              }));
              assert.deepEqual(problems, [], label);
              await expect(toasts.last().getByRole('button', { name: 'Close', exact: true })).toBeInViewport({ ratio: 1 });
            }
          }
        }
      } finally {
        await page.evaluate(() => { document.documentElement.style.fontSize = ''; delete document.documentElement.dataset.theme; });
      }
    });
    assert.deepEqual(errors, []);
    assert.deepEqual(failures, []);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
