// Called by oi_onboarding_e2e.py against isolated RA and OIS processes.
const assert = require('node:assert/strict');
const { chromium } = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');

async function run() {
  const base = process.env.LOOM_BROWSER_BASE;
  const ois = process.env.LOOM_BROWSER_OIS;
  const browser = await chromium.launch({
    headless: true, executablePath: process.env.LOOM_BROWSER_EXECUTABLE || undefined,
  });
  try {
    const page = await browser.newPage();
    await page.goto(base + '/webui/');
    await page.locator('#connection-button').click();
    await page.locator('#token-input').fill('admin-token');
    await page.locator('#credential-save').click();
    const offer = page.locator('#oi-local-offer');
    await offer.getByText(ois, {exact: true}).waitFor();
    const connect = () => page.waitForResponse(r => r.url().endsWith('/api/oi/connect') && r.request().method() === 'POST');
    const first = connect();
    await offer.getByRole('button', {name: '一键连接'}).click();
    const initial = await (await first).json();
    assert.equal(initial.status, 'connected');
    assert.ok(initial.instance);
    await page.getByRole('heading', {name: 'public-files', exact: true}).waitFor();
    await offer.waitFor({state: 'hidden'});
    await page.getByRole('button', {name: '管理服务授权'}).click();
    const dialog = page.getByRole('dialog', {name: '授权 Loom OI'});
    const code = await dialog.locator('code').innerText();
    const verifier = page.waitForEvent('popup');
    await dialog.getByRole('link', {name: '打开 OIS 授权页'}).click();
    const approval = await verifier;
    assert.equal(new URL(approval.url()).origin, new URL(ois).origin);
    await approval.locator('[name=admin_token]').fill(process.env.LOOM_BROWSER_OIS_ADMIN);
    await approval.locator('#load').click();
    await approval.locator('[name=user_code]').fill(code);
    await approval.getByLabel(process.env.LOOM_BROWSER_SERVICE, {exact:true}).check();
    await approval.locator('#approve').click();
    await dialog.waitFor({state:'hidden'});
    await page.getByRole('heading', {name:process.env.LOOM_BROWSER_SERVICE, exact:true}).waitFor();
    await page.locator('#desk-nav [data-section=oi]').click();
    await page.getByRole('button', {name:'连接 Loom OI', exact:true}).click();
    const form = page.getByRole('dialog', {name:'连接 Loom OI', exact:true});
    assert.deepEqual(await form.locator('input').evaluateAll(fields => fields.map(f => f.name)), ['url']);
    await form.getByLabel('OIS 地址').fill(ois + '/');
    const again = connect();
    await form.getByRole('button', {name:'连接', exact:true}).click();
    assert.equal((await (await again).json()).instance, initial.instance);
    await form.waitFor({state:'hidden'});
  } finally { await browser.close(); }
}
run().catch(err => { console.error(err); process.exitCode = 1; });
