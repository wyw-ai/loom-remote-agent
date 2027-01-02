// Started by webui_login_e2e.py. All credentials belong to its isolated server.
const assert = require('node:assert/strict');
const { chromium } = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');

const { LOOM_BROWSER_BASE: base, LOOM_BROWSER_PROFILE: profile, LOOM_BROWSER_SESSION: session } = process.env;
assert.ok(base && profile && session && new URL(base).hostname === '127.0.0.1');
const root = base + '/webui/';
const deepLink = root + '#agent=first-agent&session=' + encodeURIComponent(session);
const firstAgent = '#agent-list .agent-row[data-agent-id="first-agent"]';
const errors = [];

async function withBrowser(run) {
  // Each call launches a new Chromium process with exactly the same user data.
  const context = await chromium.launchPersistentContext(profile, {
    headless: true,
    executablePath: process.env.LOOM_BROWSER_EXECUTABLE || undefined,
    viewport: { width: 1280, height: 800 },
  });
  try {
    context.setDefaultTimeout(12000);
    context.on('page', page => page.on('pageerror', error => errors.push(error.message)));
    await run(context);
  } finally {
    await context.close();
  }
}

async function tab(context, url = root) {
  const page = await context.newPage();
  await page.goto(url, { waitUntil: 'networkidle' });
  return page;
}

async function noRawCredentials(page) {
  const leaked = await page.evaluate(() => {
    const visible = [document.cookie, JSON.stringify(localStorage), JSON.stringify(sessionStorage)];
    return visible.some(value => /user-token|other-token|mapped-token|fixture-secret/.test(value));
  });
  assert.equal(leaked, false, 'A Bearer token was exposed in browser storage');
}

async function signIn(page, token, remember = true) {
  await page.locator(token === 'user-token' ? '#empty-action' : '#connection-button').click();
  const checkbox = page.locator('#remember-device');
  if (token === 'user-token') assert.ok(await checkbox.isChecked());
  await checkbox.setChecked(remember);
  await page.locator('#token-input').fill(token);
  await page.locator('#credential-save').click();
  await page.locator('#credential-dialog').waitFor({ state: 'hidden' });
  await noRawCredentials(page);
}

async function assertDeepLink(page) {
  await page.locator(firstAgent + '[aria-current]').waitFor();
  await page.locator('#session-list .session-button[aria-current][title="Pinned session"]').waitFor();
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(page.url(), deepLink);
  assert.equal(await page.locator('#connection-state').textContent(), 'qa');
  assert.ok(await page.locator('#credential-dialog').isHidden());
  await noRawCredentials(page);
}

async function assertSignedOut(page) {
  await page.locator('#connection-state').filter({ hasText: '连接账户' }).waitFor();
  await page.locator('#empty-action').waitFor();
  await page.locator('#prompt:disabled').waitFor({ state: 'attached' });
  assert.equal(await page.locator('#agent-list .agent-row').count(), 0);
  assert.equal(await page.locator('#connection-state').textContent(), '连接账户');
  assert.equal(await page.locator('#prompt').inputValue(), '');
  await noRawCredentials(page);
}

(async () => {
  await withBrowser(async context => {
    const page = await tab(context);
    await signIn(page, 'user-token');
    await page.locator(firstAgent).waitFor();
    await assertDeepLink(await tab(context, deepLink));
    console.log('PASS remembered login and direct Session link in a new tab');
  });

  await withBrowser(async context => {
    const page = await tab(context, deepLink);
    await assertDeepLink(page);
    const sibling = await tab(context, deepLink);
    await assertDeepLink(sibling);
    await sibling.locator('#prompt').fill('first account draft');
    await signIn(page, 'other-token');
    // The first account's deep link can redirect this tab to the overview.
    await page.locator('#agent-list .agent-row[data-agent-id="second-agent"]').waitFor({ state: 'attached' });
    await sibling.locator(firstAgent).waitFor({ state: 'detached' });
    assert.notEqual(await sibling.locator('#connection-state').textContent(), 'qa');
    assert.equal(await sibling.locator('#prompt').inputValue(), '');
    assert.ok(await sibling.locator('#prompt').isDisabled() ||
      (await sibling.locator('#connection-state').textContent()) === 'another');
    const current = await tab(context);
    await current.locator('#agent-list .agent-row[data-agent-id="second-agent"]').waitFor();
    assert.equal(await current.locator('#connection-state').textContent(), 'another');
    await noRawCredentials(current);
    console.log('PASS browser restart, account switch and old draft isolation');

    await current.locator('#connection-button').click();
    await current.locator('#logout').click();
    await Promise.all([current, page, sibling].map(assertSignedOut));
    console.log('PASS logout across open tabs');
  });

  await withBrowser(async context => {
    const page = await tab(context);
    await assertSignedOut(page);
    await signIn(page, 'user-token', false);
    await page.locator(firstAgent).waitFor();
    await assertSignedOut(await tab(context));
    await page.locator('#prompt:enabled').waitFor();
    await page.reload({ waitUntil: 'networkidle' });
    await assertSignedOut(page);
    console.log('PASS logout survives restart and opt-out limits login to the current page');
  });

  await withBrowser(async context => {
    const page = await tab(context, deepLink);
    const requests = [];
    page.on('request', request => requests.push(request.url() + JSON.stringify(request.headers())));
    await page.locator('#empty-action').click();
    await page.locator('#remember-device').uncheck();
    await page.locator('#loom-login').click();
    await page.locator('#session-list .session-button[aria-current][title="Pinned session"]').waitFor();
    assert.equal(page.url(), deepLink);
    assert.equal(await page.locator('#connection-state').textContent(), 'Alice');
    await page.locator('#connection-button').click();
    const details = await page.locator('#credential-identity').textContent();
    assert.ok(details.includes('alice-ra') && details.includes('qa') && details.includes(process.env.LOOM_BROWSER_ISSUER));
    assert.ok(details.includes('用户') && !details.includes('管理员'));
    assert.ok(requests.some(req => req.startsWith(process.env.LOOM_BROWSER_ISSUER + '/loom-login/authorize?')));
    assert.ok(!requests.some(req => /mapped-token|fixture-secret|code_verifier/.test(req)));
    // Chromium accepts Secure cookies on loopback HTTP. Playwright's URL
    // filter excludes these, so inspect the isolated profile directly.
    const cookies = await context.cookies();
    assert.ok(!cookies.some(c => c.name === '__Host-loom-ra-login'));
    const saved = cookies.find(c => c.name === '__Host-loom-webui');
    assert.ok(saved?.httpOnly && saved.secure && saved.sameSite === 'Strict');
    assert.equal(saved.expires, -1);
    await noRawCredentials(page);
    const sibling = await tab(context);
    await sibling.locator(firstAgent).waitFor();
    assert.equal(await sibling.locator('#connection-state').textContent(), 'Alice');
    await page.locator('#logout').click();
    await Promise.all([page, sibling].map(assertSignedOut));
    console.log('PASS Loom cross-site login, deep link, mapped subject, browser session and logout');
  });
  assert.deepEqual(errors, []);
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
