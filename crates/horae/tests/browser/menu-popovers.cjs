// Run against an isolated, seeded DEV_LOGIN instance; no business data is changed.
// HORAE_TEST_URL=http://127.0.0.1:8092 node crates/horae/tests/browser/menu-popovers.cjs
const { chromium, expect } = require(process.env.PLAYWRIGHT_MODULE || 'playwright/test');
const assert = require('node:assert/strict');
const base = process.env.HORAE_TEST_URL;
assert.ok(base, 'Set HORAE_TEST_URL to an isolated test instance');

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
  const page = await browser.newPage({ viewport: { width: 320, height: 1000 }, hasTouch: true });
  page.setDefaultTimeout(30_000);
  page.setDefaultNavigationTimeout(30_000);
  const errors = [], pending = new Set();
  let navigationRead;
  page.on('request', request => pending.add(request));
  page.on('requestfinished', request => pending.delete(request));
  page.on('requestfailed', request => pending.delete(request));
  page.on('pageerror', error => errors.push({ url: page.url(), stack: error.stack || error.message }));
  page.on('console', message => {
    if (message.type() === 'error' && message.text().includes('panicked at')) console.error(message.text());
  });
  async function visit(path, resource) {
    // Cancel may have just started this same read on the outgoing document.
    // Drain it before subscribing, or the next navigation can abort our match.
    await expect.poll(() => [...pending].filter(request => new URL(request.url()).pathname.startsWith('/api/')).length).toBe(0);
    const ready = page.waitForResponse(r => r.url().includes(`/api/${resource}`) && r.status() === 200);
    await page.goto(`${base}${path}`);
    navigationRead = await ready;
    await navigationRead.finished();
  }
  async function check(name, run) {
    console.log(`CHECK: ${name}`);
    let deadline;
    try {
      // Response completion and page evaluations have no Playwright action timeout.
      await Promise.race([run(), new Promise((_, reject) => {
        deadline = setTimeout(() => reject(new Error('Menu scenario exceeded 60 seconds')), 60_000);
      })]);
      console.log(`PASS: ${name}`);
    } catch (error) {
      console.error(`FAIL: ${name}: ${error.message}`, {
        url: page.url(), pending: [...pending].map(request => request.url()), errors,
        navigationRead: navigationRead && { url: navigationRead.url(), failure: navigationRead.request().failure() },
      });
      // Close the browser in finally rather than overlap a timed-out scenario.
      throw error;
    } finally { clearTimeout(deadline); }
  }
  async function visibleItems(menu) {
    // Inspect before locator.click/focus can auto-scroll and conceal a clipped menu.
    await expect(menu).toBeVisible();
    return menu.evaluate(menu => {
      const box = menu.getBoundingClientRect();
      const items = [...menu.querySelectorAll('button')].map(item => {
        const r = item.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2;
        return { text: item.textContent, x, y, hit: item.contains(document.elementFromPoint(x, y)) };
      });
      return { inside: box.x >= 0 && box.y >= 0 && box.right <= innerWidth && box.bottom <= innerHeight, items };
    });
  }
  try {
    await page.goto(`${base}/auth/login`);
    await page.getByRole('button', { name: 'Sign in as Admin' }).click();
    await page.waitForURL(`${base}/`);
    await check('late popover initialization restores missing focus without overriding deliberate focus', async () => {
      await visit('/projects', 'get_project_overview');
      const script = await page.locator('script[src]').evaluateAll(scripts => scripts.find(script => /\/menu[^/]*\.js$/.test(script.src)).src);
      for (const [kind, content] of [
        ['calendar', '<button id="first" class="dp-day picked">Selected day</button><button id="inside" class="dp-day">Other day</button>'],
        ['select', '<input id="first" aria-label="Search"><button id="inside" role="option">Choice</button>'],
        ['menu', '<button id="first" role="menuitem">Edit</button><button id="inside" role="menuitem">Archive</button>'],
      ]) {
        for (const destination of ['trigger', 'body', 'inside', 'outside']) {
          const probe = await browser.newPage();
          try {
            await probe.setContent(`<button id="panel-trigger" popovertarget="panel" aria-expanded="false">Open</button><div id="panel" class="menu-popover" popover="auto" data-${kind}="true">${content}</div><button id="outside">Next field</button>`);
            await probe.locator('#panel-trigger').click();
            if (destination === 'body') await probe.locator('#panel-trigger').evaluate(button => button.blur());
            else if (destination !== 'trigger') await probe.locator(`#${destination}`).focus();
            await probe.addScriptTag({ url: script });
            await expect(probe.locator(`#${['trigger', 'body'].includes(destination) ? 'first' : destination}`)).toBeFocused();
            await expect(probe.locator('#panel-trigger')).toHaveAttribute('aria-expanded', String(destination !== 'outside'));
            if (destination === 'outside') await expect(probe.locator('#panel')).toBeHidden();
            else await expect(probe.locator('#panel')).toBeVisible();
          } finally { await probe.close(); }
        }
      }
    });
    await check('content reflow preserves an open menu while deliberate scrolling still dismisses it', async () => {
      await visit('/projects', 'get_project_overview');
      await page.evaluate(() => document.fonts.ready);
      const row = page.locator('.proj-row').first();
      const trigger = row.getByRole('button', { name: 'Actions' });
      const menu = row.getByRole('menu');
      const scroller = page.locator('.proj-scroll');
      // Simulate the shrinking scroll range observed during a late font swap,
      // independently of external font downloads and their timing.
      await page.locator('.proj-grid').evaluate(el => { el.style.paddingRight = '64px'; });
      await scroller.evaluate(el => { el.scrollLeft = el.scrollWidth; });
      await trigger.click();
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      const before = await scroller.evaluate(el => ({ width: el.scrollWidth, left: el.scrollLeft }));
      await page.locator('.proj-grid').evaluate(el => { el.style.paddingRight = '0px'; });
      await expect.poll(() => scroller.evaluate(el => el.scrollWidth)).toBeLessThan(before.width);
      await expect.poll(() => scroller.evaluate(el => el.scrollLeft)).toBeLessThan(before.left);
      await expect(menu).toBeVisible();
      await expect(trigger).toHaveAttribute('aria-expanded', 'true');
      const geometry = await visibleItems(menu);
      assert.ok(geometry.inside && geometry.items.every(item => item.hit), JSON.stringify(geometry));
      await expect.poll(() => menu.evaluate(el => {
        const anchor = document.getElementById(el.getAttribute('aria-labelledby')).getBoundingClientRect();
        return Math.abs(anchor.right - el.getBoundingClientRect().right);
      })).toBeLessThan(1);
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await scroller.evaluate(el => { el.scrollLeft -= 40; });
      await expect(menu).toBeHidden();
      await expect(trigger).toBeFocused();
      await page.locator('.proj-grid').evaluate(el => { el.style.paddingRight = '64px'; });
      await scroller.evaluate(el => { el.scrollLeft = el.scrollWidth; });
      await trigger.click();
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      // A genuine scroll in the same frame as reflow must still dismiss.
      await scroller.evaluate(el => {
        el.querySelector('.proj-grid').style.paddingRight = '0px';
        el.scrollLeft -= 40;
      });
      await expect(menu).toBeHidden();
      await expect(trigger).toBeFocused();
    });
    await check('first and last project-row actions are initially visible and clickable', async () => {
      for (const [width, height] of [[320, 1000], [390, 320], [1440, 800]]) {
        await page.setViewportSize({ width, height });
        await visit('/projects', 'get_project_overview');
        await expect(page.locator('.proj-row').first()).toBeVisible();
        for (const row of [page.locator('.proj-row').first(), page.locator('.proj-row').last()]) {
          await row.getByRole('button', { name: 'Actions' }).click();
          const menu = row.getByRole('menu');
          const geometry = await visibleItems(menu);
          assert.ok(geometry.inside && geometry.items.every(item => item.hit), JSON.stringify({ width, height, geometry }));
          if (process.env.HORAE_TEST_SCREENSHOT && width === 320)
            await page.screenshot({ path: process.env.HORAE_TEST_SCREENSHOT });
          const edit = geometry.items.find(item => item.text === 'Edit');
          await page.mouse.click(edit.x, edit.y);
          await expect(page.locator('.np-page').getByRole('heading', { name: 'Edit project', exact: true })).toBeVisible();
          await expect(menu).toBeHidden();
          await page.locator('.np-footer').getByRole('button', { name: 'Cancel', exact: true }).click();
        }
      }
    });
    await check('menu keyboard, disabled items, outside click and repeated opening', async () => {
      await page.setViewportSize({ width: 1280, height: 800 });
      await visit('/components', 'get_current_timer');
      const trigger = page.getByRole('button', { name: 'Actions ▾', exact: true });
      await trigger.scrollIntoViewIfNeeded();
      await trigger.focus();
      await page.keyboard.press('Enter');
      const menu = page.getByRole('menu');
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      // A disabled item stays focusable so its reason is reachable, and Enter on it does nothing.
      const unavailable = menu.getByRole('menuitem', { name: 'Unavailable', exact: true });
      await page.keyboard.press('End');
      await expect(unavailable).toBeFocused();
      await page.keyboard.press('Enter');
      await expect(menu).toBeVisible();
      await page.keyboard.press('ArrowDown');
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await page.keyboard.press('p');
      await expect(menu.getByRole('menuitem', { name: 'Pin', exact: true })).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(menu).toBeHidden();
      await expect(trigger).toBeFocused();
      await expect(trigger).toHaveAttribute('aria-expanded', 'false');
      await page.keyboard.press('ArrowUp');
      await expect(unavailable).toBeFocused();
      await page.keyboard.press('Home');
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await page.keyboard.press('Tab');
      await expect(menu).toBeHidden();
      assert.equal(await trigger.evaluate(el => el === document.activeElement), false);
      for (let i = 0; i < 3; i++) {
        await trigger.tap();
        await expect(menu).toBeVisible();
        await expect(trigger).toHaveAttribute('aria-expanded', 'true');
        await trigger.tap();
        await expect(menu).toBeHidden();
        await trigger.tap();
        await expect(menu).toBeVisible();
        const disabled = menu.getByRole('menuitem', { name: 'Unavailable', exact: true });
        await expect(disabled).toBeDisabled();
        const disabledBox = await disabled.boundingBox();
        await page.mouse.click(disabledBox.x + disabledBox.width / 2, disabledBox.y + disabledBox.height / 2);
        await expect(menu).toBeVisible();
        await page.mouse.click(2, 2);
        await expect(menu).toBeHidden();
      }
    });
    await check('scroll and resize dismiss without leaving stale menus or focus', async () => {
      await page.setViewportSize({ width: 390, height: 600 });
      await visit('/projects', 'get_project_overview');
      const row = page.locator('.proj-row').last();
      const trigger = row.getByRole('button', { name: 'Actions' });
      const menu = row.getByRole('menu');
      await trigger.click();
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await page.keyboard.press('ArrowDown');
      await expect(menu.getByRole('menuitem', { name: 'Archive', exact: true })).toBeFocused();
      await page.locator('.proj-scroll').evaluate(el => { el.scrollLeft -= 40; });
      await expect(menu).toBeHidden();
      await expect(trigger).toHaveAttribute('aria-expanded', 'false');
      await trigger.click();
      await expect(menu).toBeVisible();
      await page.setViewportSize({ width: 320, height: 600 });
      await expect(menu).toBeHidden();
      await expect(trigger).toBeFocused();
      await trigger.click();
      await expect(menu).toBeVisible();
      await page.evaluate(() => window.scrollBy(0, -30));
      await expect(menu).toBeHidden();
    });
    await check('short-screen menu scrolls internally and supports reverse Tab and Space', async () => {
      await page.setViewportSize({ width: 390, height: 200 });
      await visit('/components', 'get_current_timer');
      const trigger = page.getByRole('button', { name: 'Actions ▾', exact: true });
      await trigger.click();
      const menu = page.getByRole('menu');
      await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
      await page.keyboard.press('End');
      // The disabled item is last and, like the others, focusable.
      const last = menu.getByRole('menuitem', { name: 'Unavailable', exact: true });
      await expect(last).toBeFocused();
      assert.ok(await menu.evaluate(el => el.scrollTop > 0));
      assert.ok(await last.evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }));
      await page.keyboard.press('Shift+Tab');
      await expect(menu).toBeHidden();
      assert.equal(await trigger.evaluate(el => el === document.activeElement), false);
      await trigger.focus();
      await page.keyboard.press('Space');
      const first = menu.getByRole('menuitem', { name: 'Edit', exact: true });
      await expect(first).toBeFocused();
      assert.ok(await first.evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }), 'Reopening makes the focused first item visible');
      await page.keyboard.press('Space');
      await expect(menu).toBeHidden();
      await expect(trigger).toBeFocused();
      await page.keyboard.press('ArrowUp');
      await expect(last).toBeFocused();
      assert.ok(await last.evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }), 'ArrowUp makes the focused last item visible');
      await page.keyboard.press('Escape');
    });
    await check('filter and calendar menus keep their callbacks and survive route changes', async () => {
      await page.setViewportSize({ width: 390, height: 600 });
      await visit('/projects', 'get_project_overview');
      const filter = page.getByRole('button', { name: /^Active projects/ });
      await filter.click();
      let geometry = await visibleItems(page.getByRole('menu'));
      assert.ok(geometry.inside && geometry.items.every(item => item.hit));
      await page.getByRole('menuitem', { name: /^Archived projects/ }).click();
      await expect(page.getByRole('button', { name: /^Archived projects/ })).toBeVisible();
      await expect(page.getByRole('menu')).toBeHidden();
      await page.getByRole('button', { name: /^Archived projects/ }).click();
      await expect(page.getByRole('menuitem', { name: /^Archived projects/ })).toHaveAttribute('aria-current', 'true');
      await page.getByRole('menuitem', { name: /^Active projects/ }).click();
      await expect(filter).toBeVisible();
      await visit('/timesheet/calendar/2027-10-04', 'load_timesheet_page');
      for (const name of ['Day view', '5-day view', 'Week view']) {
        await page.locator('button[aria-controls="calendar-span-menu"]').click();
        geometry = await visibleItems(page.getByRole('menu'));
        assert.ok(geometry.inside && geometry.items.every(item => item.hit));
        await page.getByRole('menuitem', { name, exact: true }).click();
        await expect(page.locator('button[aria-controls="calendar-span-menu"]')).toContainText(name);
        await expect(page.getByRole('menu')).toBeHidden();
      }
      await page.locator('button[aria-controls="calendar-span-menu"]').click();
      await page.getByRole('button', { name: 'Week', exact: true }).click();
      await expect(page).toHaveURL(/\/week\//);
      await expect(page.locator('#calendar-span-menu')).toHaveCount(0);
      await page.getByRole('button', { name: 'Calendar', exact: true }).click();
      await page.locator('button[aria-controls="calendar-span-menu"]').click();
      await expect(page.getByRole('menu')).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(page.getByRole('menu')).toBeHidden();
      assert.equal(await page.locator('script[src]').evaluateAll(scripts => scripts.filter(s => /\/menu[^/]*\.js$/.test(s.src)).length), 1);
    });
    await check('Timesheet keeps the shared calendar and week selection behavior', async () => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await visit('/timesheet/week/2027-10-04', 'load_timesheet_page');
      await page.locator('.ts-pager-label').click();
      const calendar = page.locator('.dp-pop .dp');
      await expect(calendar).toBeVisible();
      await expect(calendar.locator('.dp-day')).toHaveCount(42);
      await expect(calendar.locator('.dp-day.picked, .dp-day.band')).toHaveCount(7);
      await calendar.getByRole('button', { name: 'Previous month' }).click();
      await expect(calendar.locator('.font-display')).toHaveText('September 2027');
      await calendar.getByRole('button', { name: 'Next month' }).click();
      await calendar.getByRole('button', { name: '11 October 2027', exact: true }).click();
      await expect(page).toHaveURL(/\/week\/2027-10-11/);
      await expect(calendar).toHaveCount(0);
    });
    // CSS zoom on the root (the suites' 200% emulation), not browser Ctrl+ zoom:
    // rectangles are visual pixels while the popover's own lengths are zoomed.
    await check('menus, selects and calendars stay anchored inside the viewport under CSS zoom', async () => {
      await visit('/projects', 'get_project_overview');
      const script = await page.locator('script[src]').evaluateAll(scripts => scripts.find(script => /\/menu[^/]*\.js$/.test(script.src)).src);
      const items = count => Array.from({ length: count }, (_, i) => `<button role="menuitem">Item ${i + 1}</button>`).join('');
      for (const zoom of [1, 2]) {
        for (const [kind, data, content] of [
          ['menu', '', items(3)],
          ['select', 'data-select="true"', '<input aria-label="Search"><button role="option">Choice</button>'],
          ['calendar', 'data-calendar="true"', '<button class="dp-day picked">Selected day</button><button class="dp-day">Other day</button>'],
        ]) {
          for (const [align, height] of [['left', 600], ['right', 600], ['right', 260]]) {
            const label = `${kind}/${align}/${height}px/zoom ${zoom}`;
            const probe = await browser.newPage({ viewport: { width: 768, height } });
            try {
              // The app stylesheet is not loaded here, so mirror its reset and the
              // .menu/.menu-popover rules that affect placement (horae.css).
              // The trigger is wider than the popover's 180px minimum, as select fields are.
              await probe.setContent(`<html style="zoom:${zoom}"><head><style>
                *, *::before, *::after { box-sizing: border-box; }
                body { margin: 0; }
                .row { display: flex; justify-content: ${align === 'right' ? 'flex-end' : 'flex-start'}; padding: 24px 16px; }
                #panel-trigger { width: 200px; }
                .menu-popover {
                  position: fixed; inset: auto; margin: 0; padding: 4px; border: 1px solid;
                  width: max-content; min-width: min(180px, calc(100vw - 16px));
                  max-width: calc(100vw - 16px); max-height: calc(100dvh - 16px); overflow-y: auto;
                }
                .menu-popover [role="menuitem"] { display: block; width: 100%; padding: 8px 12px; text-align: left; }
                </style></head><body>
                <div class="row"><button id="panel-trigger" popovertarget="panel" aria-haspopup="menu" aria-expanded="false">Open</button></div>
                <div id="panel" class="menu-popover${align === 'right' ? ' menu-popover-right' : ''}" popover="auto" ${data}>${kind === 'menu' && height < 600 ? items(14) : content}</div>
                </body></html>`);
              await probe.addScriptTag({ url: script });
              await probe.locator('#panel-trigger').click();
              await expect(probe.locator('#panel')).toBeVisible();
              // menu.js focuses after the native toggle event; wait for that before any keys.
              const initial = { menu: '[role="menuitem"]', select: 'input', calendar: '.dp-day.picked' }[kind];
              await expect(probe.locator(`#panel ${initial}`).first()).toBeFocused();
              const g = await probe.evaluate(() => {
                const panel = document.getElementById('panel');
                const a = document.getElementById('panel-trigger').getBoundingClientRect(), p = panel.getBoundingClientRect();
                return { a: a.toJSON(), p: p.toJSON(), innerWidth, innerHeight, zoom: panel.currentCSSZoom };
              });
              const where = `${label}: ${JSON.stringify(g)}`;
              if (g.zoom !== undefined) assert.equal(g.zoom, zoom, where);
              assert.ok(g.p.left >= 7 && g.p.top >= 7 && g.p.right <= g.innerWidth - 7 && g.p.bottom <= g.innerHeight - 7, `inside ${where}`);
              assert.ok(Math.abs(g.p.top - (g.a.bottom + 4)) <= 1 || Math.abs(g.p.bottom - (g.a.top - 4)) <= 1, `adjacent ${where}`);
              if (kind === 'select') assert.ok(Math.abs(g.p.width - g.a.width) <= 1 && Math.abs(g.p.left - g.a.left) <= 1, `select width ${where}`);
              else if (align === 'right') assert.ok(Math.abs(g.p.right - g.a.right) <= 1, `right edge ${where}`);
              else assert.ok(Math.abs(g.p.left - g.a.left) <= 1, `left edge ${where}`);
              if (kind === 'menu' && height < 600) {
                // Keyboard scrolling inside a clipped, zoomed menu keeps the focused item visible.
                assert.ok(await probe.locator('#panel').evaluate(el => el.scrollHeight > el.clientHeight), `long menu is clipped ${label}`);
                await probe.keyboard.press('End');
                const last = probe.getByRole('menuitem', { name: 'Item 14', exact: true });
                await expect(last).toBeFocused();
                assert.ok(await last.evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }), `End reveals last ${label}`);
                const endScroll = await probe.locator('#panel').evaluate(el => el.scrollTop);
                assert.ok(endScroll > 0, `End scrolls the menu ${label}`);
                await probe.keyboard.press('Home');
                assert.ok(await probe.locator('#panel').evaluate(el => el.scrollTop) < endScroll, `Home scrolls back ${label}`);
                assert.ok(await probe.getByRole('menuitem', { name: 'Item 1', exact: true }).evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }), `Home reveals first ${label}`);
              }
            } finally { await probe.close(); }
          }
        }
      }

      // Real app menus: project rows and the scope filter, then the shared component menu by keyboard.
      await page.setViewportSize({ width: 768, height: 900 });
      try {
        for (const zoom of [1, 2]) {
          await visit('/projects', 'get_project_overview');
          await page.evaluate(zoom => { document.documentElement.style.zoom = String(zoom); }, zoom);
          await expect(page.locator('.proj-row').first()).toBeVisible();
          for (const row of [page.locator('.proj-row').first(), page.locator('.proj-row').last()]) {
            const trigger = row.getByRole('button', { name: 'Actions' });
            await trigger.scrollIntoViewIfNeeded();
            await trigger.click();
            const menu = row.getByRole('menu');
            const geometry = await visibleItems(menu);
            assert.ok(geometry.inside && geometry.items.every(item => item.hit), JSON.stringify({ zoom, geometry }));
            assert.ok(await menu.evaluate(el => Math.abs(document.getElementById(el.getAttribute('aria-labelledby')).getBoundingClientRect().right - el.getBoundingClientRect().right) <= 1), `row actions stay right-anchored at zoom ${zoom}`);
            await menu.getByRole('menuitem', { name: 'Edit', exact: true }).hover();
            await page.keyboard.press('Escape');
            await expect(menu).toBeHidden();
            await expect(trigger).toBeFocused();
          }
          const scope = page.getByRole('button', { name: /^Active projects/ });
          await scope.scrollIntoViewIfNeeded();
          await scope.click();
          const scopeGeometry = await visibleItems(page.getByRole('menu'));
          assert.ok(scopeGeometry.inside && scopeGeometry.items.every(item => item.hit), JSON.stringify({ zoom, scopeGeometry }));
          await page.keyboard.press('Escape');
          await expect(page.getByRole('menu')).toBeHidden();
          await expect(scope).toBeFocused();

          await page.setViewportSize({ width: 1280, height: 800 });
          await visit('/components', 'get_current_timer');
          await page.evaluate(zoom => { document.documentElement.style.zoom = String(zoom); }, zoom);
          const trigger = page.getByRole('button', { name: 'Actions ▾', exact: true });
          await trigger.scrollIntoViewIfNeeded();
          await trigger.focus();
          await page.keyboard.press('Enter');
          const menu = page.getByRole('menu');
          await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
          const geometry = await visibleItems(menu);
          assert.ok(geometry.inside, JSON.stringify({ zoom, geometry }));
          // A zoomed menu may scroll internally: every item becomes visible
          // as the keyboard reaches it, rather than all rows at once.
          const hit = item => item.evaluate(el => { const b = el.getBoundingClientRect(); return el.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); });
          for (const name of ['Edit', 'Pin', 'Archive', 'Delete']) {
            const item = menu.getByRole('menuitem', { name, exact: true });
            if (name !== 'Edit') await page.keyboard.press('ArrowDown');
            await expect(item).toBeFocused();
            assert.ok(await hit(item), `keyboard reveals ${name} at zoom ${zoom}`);
          }
          await page.keyboard.press('Home');
          await expect(menu.getByRole('menuitem', { name: 'Edit', exact: true })).toBeFocused();
          // The final, disabled row is reachable by scrolling inside the menu with the pointer.
          const unavailable = menu.getByRole('menuitem', { name: 'Unavailable', exact: true });
          const scrollable = await menu.evaluate(el => el.scrollHeight > el.clientHeight);
          if (zoom === 2) assert.ok(scrollable, 'The zoomed gallery menu scrolls internally');
          if (scrollable) {
            const box = await menu.boundingBox();
            await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
            await page.mouse.wheel(0, 400);
            await expect.poll(() => hit(unavailable), { message: `pointer scroll reveals Unavailable at zoom ${zoom}` }).toBe(true);
            await expect(menu).toBeVisible();
          } else {
            assert.ok(await hit(unavailable), `Unavailable visible at zoom ${zoom}`);
          }
          await page.keyboard.press('End');
          await expect(unavailable).toBeFocused();
          await page.keyboard.press('Escape');
          await expect(menu).toBeHidden();
          await expect(trigger).toBeFocused();
          await page.setViewportSize({ width: 768, height: 900 });
        }
      } finally {
        await page.evaluate(() => { document.documentElement.style.zoom = ''; }).catch(() => {});
      }
    });
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
