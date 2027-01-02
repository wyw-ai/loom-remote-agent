// Exercise a fresh WebUI on the surviving Pod while an actual OIC plan awaits approval.
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const assert = require('node:assert/strict');
const [base, session, call, sha] = process.argv.slice(2);

(async () => {
  const browser = await chromium.launch({executablePath: process.env.LOOM_BROWSER_EXECUTABLE});
  const page = await browser.newPage({viewport: {width: 1320, height: 900}});
  page.setDefaultTimeout(8000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const button = name => page.getByRole('button', {name, exact: true});
  try {
    await page.goto(base + '/webui/#agent=primary&session=' + session);
    await page.locator('#connection-button').click();
    await page.locator('#token-input').fill('admin-token');
    await page.locator('#credential-save').click();
    await page.locator('#credential-dialog').waitFor({state: 'hidden'});
    await page.locator('#thread-avatar-button').click();
    await page.getByRole('tab', {name:'外部能力'}).click();
    const manager = page.locator('.cap-row').filter({has:page.locator('[data-action=plan_install]')});
    await manager.locator('.cap-details').click();
    for (const name of ['plan_install','install_app','list_apps']) {
      const action = manager.locator('[data-action=' + name + '] input[data-col=default]');
      await action.waitFor();
      assert.equal(await action.isChecked(),name!=='list_apps');
    }
    await page.locator('#desk-dialog').getByRole('button',{name:'取消',exact:true}).click();
    await page.goto(base + '/webui/#view=toolcall&id=' + call);
    await button('批准安装与授权').click();
    const value = name => page.locator('#desk-dialog [name="'+name+'"]').inputValue();
    assert.match(await value('host'), /canfuu-windows/);
    assert.ok((await value('packages')).includes(sha));
    assert.match(await value('actions'), /browser_create_session/);
    assert.match(await value('actions'), /browser_open_tab/);
    assert.equal(await value('scope'), 'primary');
    await page.locator('#desk-dialog').getByText(/会话、事项均可使用/).waitFor();
    await button('确认批准').waitFor();
    assert.deepEqual(errors, []);
    console.log('Verified WebUI device action selection, package, digest and Agent approval scope');
  } finally {
    await browser.close();
  }
})().catch(err => {console.error(err); process.exitCode=1;});
