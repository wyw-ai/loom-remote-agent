// Launched by github_account_e2e.py with a temporary RA and a local fixture.
const assert = require('node:assert/strict');
const { chromium } = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const base = process.env.LOOM_BROWSER_BASE;
assert.equal(new URL(base).hostname, '127.0.0.1');

(async () => {
  const browser = await chromium.launch({headless:true, executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const errors = [], responses = [];
    const button = name => page.getByRole('button', {name, exact:true});
    const login = button('登录 GitHub');
    const cli = button('使用本机 GitHub CLI · @cli-user');
    const logout = button('断开连接');
    page.on('pageerror', error => errors.push(error.message));
    page.on('response', response => {
      if (response.url().includes('/api/connected-accounts/')) responses.push(response);
    });
    await page.goto(base + '/webui/#view=accounts');
    await page.locator('#token-input').fill('user-token');
    await page.locator('#credential-save').click();
    await login.waitFor();
    assert.equal(await page.locator('.github-account .oi-state').textContent(), '未连接');
    await login.click();
    await page.getByText('ABCD-1234').waitFor();
    const link = page.locator('.github-account a');
    assert.equal(await link.getAttribute('href'), 'https://github.com/login/device');
    assert.equal(await link.getAttribute('rel'), 'noopener noreferrer');
    await page.locator('#desk-nav [data-section=overview]').click();
    await page.locator('.github-account').waitFor({state:'detached'});
    const count = responses.length;
    await page.waitForTimeout(1200);
    assert.equal(responses.length, count, 'polling must stop after leaving the account page');
    await button('已连接账号').click();
    await page.getByText('ABCD-1234').waitFor();
    await button('取消登录').click();
    await login.click();
    await page.getByText('已连接 · @app-user').waitFor();
    page.once('dialog', dialog => dialog.accept());
    await logout.click();
    await login.waitFor();
    await page.setViewportSize({width:375, height:780});
    page.once('dialog', dialog => dialog.dismiss());
    await cli.click();
    await login.waitFor();
    page.once('dialog', dialog => dialog.accept());
    await cli.click();
    await page.getByText('已连接 · @cli-user').waitFor();
    assert.ok(await page.locator('.github-account').evaluate(card => card.scrollWidth <= card.clientWidth));
    page.once('dialog', dialog => dialog.accept());
    await logout.click();
    await login.waitFor();
    assert.deepEqual(errors, []);
    for (const response of responses) {
      assert.equal(response.status(), 200);
      assert.equal(response.headers()['cache-control'], 'no-store');
      assert.doesNotMatch(await response.text(), /server-only|TEST_GH_CONTROL|device_code/);
    }
    const saved = await page.evaluate(() => JSON.stringify([localStorage,sessionStorage,location.hash]));
    assert.doesNotMatch(saved, /ABCD-1234|server-only|TEST_GH_CONTROL/);
    console.log('PASS GitHub login, leave/resume, cancellation, CLI confirmation, disconnect and browser isolation');
  } finally {
    await browser.close();
  }
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
