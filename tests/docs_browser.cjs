'use strict';
// Run with the same Playwright environment as workspace_browser.cjs.
const assert = require('node:assert/strict');
const path = require('node:path');
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const {assertFitsHorizontally} = require('./browser_layout.cjs');
const assets = path.join(__dirname, '../src/catalog/bundled/webui');
const agent = {owner:'qa', id:'desktop', name:'助手', capability_mode:'standard'};
const session = {id:'work', owner:agent.owner, agent_id:agent.id};
const topic = {connection:'office', app:'demo', doc:'intro', target:'office-demo', title:'使用指南'};
const calls = [];
const sample = '<img src="no-image">例子';

async function serve(route) {
  const request = route.request(), pathname = new URL(request.url()).pathname;
  if (pathname.startsWith('/webui/')) {
    const file = pathname.slice('/webui/'.length) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.fulfill({status:404});
    return route.fulfill({path:path.join(assets,file)});
  }
  const send = json => route.fulfill({json});
  switch (pathname.slice('/api/'.length)) {
    case 'webui/session': return send({session:'qa'});
    case 'identity': return send({owner:agent.owner});
    case 'openapi.json': return send({paths:{}});
    case 'agents': return send([agent]);
    case 'agents/desktop': return send(agent);
    case 'agents/desktop/tools': return send([{id:'oi.docs', source:'builtin'}]);
    case 'sessions': return send([session]);
    case 'sessions/work': return send(session);
    case 'sessions/work/usage': return send({runs:[]});
    case 'sessions/work/notes': return send({items:[]});
    case 'agents/desktop/docs': {
      const body = request.postDataJSON();
      calls.push(body);
      if (body.query === 'denied') return route.fulfill({status:403, json:{error:'forbidden'}});
      if (!body.connection) return send({items:[topic, {...topic, connection:'home'}], next:'Select a connection'});
      if (body.doc === 'docs') return send({items:[{...topic, title:'实时说明', doc:'live', action:'docs'}]});
      if (body.section) return send({items:[{...topic, text:'章节内容'}]});
      if (body.doc) return send({items:[{...topic, doc:body.doc, text:body.cursor ? '第二页' : sample}],
        cursor:body.cursor ? undefined : 'read'});
      if (body.cursor) return send({items:[{...topic, title:'动态指南', doc:'docs', action:'docs'}]});
      return send({items:[{...topic, section:body.query && '示例代码', text:body.query && sample}], cursor:'find'});
    }
    default: return send([]);
  }
}

(async () => {
  const browser = await chromium.launch({executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const p = await browser.newPage({viewport:{width:1280,height:800}});
    const errors = [];
    p.on('pageerror', e => errors.push(e.message));
    p.setDefaultTimeout(5000);
    await p.route('**/*', serve);
    const base = 'http://127.0.0.1:7360/webui/#view=';
    await p.goto(base + 'agents&id=desktop');
    const panel = p.locator('.oi-docs');
    const button = name => panel.getByRole('button', {name, exact:true});
    await button('浏览目录').waitFor();
    assert.deepEqual(calls, []);
    await button('浏览目录').click();
    await panel.getByLabel('文档来源').selectOption('office');
    await button('更多文档').waitFor();
    const search = panel.getByRole('searchbox');
    await search.fill('例子');
    await search.press('Enter');
    await panel.getByText(sample, {exact:true}).waitFor();
    await button('更多文档').click();
    await panel.getByText('动态指南').waitFor();
    assert.deepEqual(calls.at(-1), {connection:'office',query:'例子',cursor:'find'});
    await p.setViewportSize({width:320,height:750});
    await assertFitsHorizontally(p, '.oi-docs', '.oi-docs form', '.oi-docs .desk-collection');
    await panel.getByText('使用指南 · 示例代码').click();
    await panel.getByText('章节内容').waitFor();
    assert.deepEqual(calls.at(-1), {connection:'office',app:'demo',doc:'intro',target:'office-demo',section:'示例代码'});
    await button('阅读全文').click();
    await button('继续阅读').click();
    await panel.getByText(sample + '第二页', {exact:true}).waitFor();
    assert.deepEqual(calls.at(-1), {connection:'office',app:'demo',doc:'intro',target:'office-demo',cursor:'read'});
    assert.equal(await panel.locator('img').count(), 0);
    await assertFitsHorizontally(p, '.oi-docs', '.oi-docs pre');
    await button('返回列表').click();
    assert.equal(await search.inputValue(), '例子');
    await panel.getByText('动态指南').click();
    await panel.getByText('实时说明').click();
    await button('继续阅读').waitFor();
    assert.deepEqual(calls.at(-1), {connection:'office',app:'demo',doc:'live',target:'office-demo'});
    await button('返回列表').click();
    await panel.getByText('实时说明').waitFor();
    await p.goto(base + 'session&id=work');
    await button('浏览目录').click();
    await panel.getByText('OI 文档 · Agent 当前范围').waitFor();
    await panel.getByLabel('文档来源').waitFor();
    assert.deepEqual(calls.at(-1), {});
    await search.fill('denied');
    await search.press('Enter');
    await panel.getByText(/连接与授权/).waitFor();
    assert.deepEqual(calls.at(-1), {query:'denied'});
    assert.deepEqual(errors, []);
    console.log('PASS OI documentation sources, search, paging, plain text, mobile layout and shared Agent scope');
  } finally {
    await browser.close();
  }
})().catch(e => { console.error(e); process.exitCode = 1; });
