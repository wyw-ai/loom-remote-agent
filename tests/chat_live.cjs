'use strict';
// Exercise ONLY a fresh local stack with an explicitly configured model.
// The test must not accept a conversation captured during a previous run.
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const assert = require('node:assert/strict');
const url = process.env.CHAT_LAB_URL;
const token = process.env.CHAT_LAB_TOKEN;
assert(token && /^http:\/\/127\.0\.0\.1:\d+$/.test(url));
const title = 'Loom 开发组';
const agents = ['小明','小红'];

async function run() {
  const browser = await chromium.launch({headless:true, executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  const page = await browser.newPage({viewport:{width:1380,height:960}});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const click = id => page.locator('#'+id).click();
  const read = async data => {
    const res = await page.request.fetch(url + '/api/chat', {
      headers:{Authorization:'Bearer ' + token}, method:data?'POST':'GET', data,
    });
    assert.equal(res.status(),200);
    return res.json();
  };
  try {
    const state = await read();
    assert.equal(state.enabled,true);
    const handoff=process.argv.includes('--handoff');
    if (handoff) {
      assert.equal(state.agents.length,2);
      assert.equal(state.scopes.length,1);
      assert.equal(state.scopes[0].title,title);
    } else assert(!state.agents.length && !state.scopes.length, 'use a fresh dedicated Chat lab');
    await page.goto(url + '/webui/');
    await click('connection-button');
    await page.locator('#token-input').fill(token);
    await click('credential-save');
    await page.locator('#desk-nav[data-connected=true]').waitFor({state:'attached'});
    if (handoff) {
      await page.locator('[data-kind=群聊] .lc-open').click();
      await page.locator('.lc-line-msg').nth(6).waitFor();
      const msg=page.locator('#chat-message');
      await msg.fill('稍后补充发布说明。');
      await page.locator('.lc-to-dm[title="私聊 小明"]').first().click();
      await page.locator('.lc-welcome').waitFor();
      await page.getByRole('button',{name:'请 TA 联系其他 Agent'}).click();
      await page.locator('.lc-dialog .lc-item').filter({hasText:'小红'}).click();
      assert.equal(await msg.inputValue(),'请你私聊「小红」，');
      await msg.press('End');
      await msg.pressSequentially('确认回归测试结果。');
      await msg.press('Enter');
      await page.locator('.lc-bubble').filter({hasText:'确认回归测试结果'}).waitFor();
      // The originating DM gets no visible reply. Its receipt must still
      // arrive on an empty history poll without switching conversations.
      const peer = page.locator('.lc-contact-peer').filter({hasText:'小红'});
      await peer.waitFor({timeout:50000});
      await msg.fill('待补充的私聊草稿');
      await peer.click();
      const viewer = page.locator('dialog.lc-inspector');
      await viewer.locator('.lc-at-contact .lc-bubble').filter({hasText:'小红，请私下检查变更 42。'}).waitFor();
      assert.equal(await viewer.locator('.lc-at-contact').count(),1);
      await viewer.locator('.lc-stamp').first().waitFor();
      assert.equal(await viewer.locator('textarea,[contenteditable=true],.lc-send').count(),0);
      // Wait for the reply in the receipt view first. The heading must open
      // at that newer message even though the receipt still points at #1.
      const reply = viewer.locator('.lc-line-msg .lc-bubble').filter({hasText:'变更 42 已通过'});
      const deadline = Date.now()+30000;
      while (!await reply.count() && Date.now()<deadline) {
        await viewer.getByRole('button',{name:'刷新消息',exact:true}).click();
        await viewer.locator('.lc-watch-feed:not([aria-busy])').waitFor();
        if (!await reply.count()) await new Promise(resolve=>setTimeout(resolve,400));
      }
      assert.equal(await reply.count(),1);
      await viewer.getByRole('button',{name:'关闭聊天',exact:true}).first().click();
      await viewer.waitFor({state:'detached'});
      assert.equal(await msg.inputValue(),'待补充的私聊草稿');
      const toggle=page.locator('.lc-peers-toggle');
      const option=page.locator('.lc-peer-option').filter({hasText:'小红'});
      await toggle.hover();
      await option.waitFor();
      assert.equal(await page.locator('.lc-peer-option').count(),1);
      await option.click();
      const newest=viewer.locator('.lc-line-msg:last-of-type');
      await newest.locator('.lc-bubble').filter({hasText:'变更 42 已通过'}).waitFor();
      assert.equal(await newest.locator('.lc-byline strong').innerText(),'小红');
      assert.equal(await viewer.locator('textarea,[contenteditable=true],.lc-send').count(),0);
      await viewer.locator('.lc-watch-back').filter({hasText:'最新消息'}).click();
      await viewer.getByRole('button',{name:'关闭聊天',exact:true}).first().click();
      await viewer.waitFor({state:'detached'});
      assert.equal(await msg.inputValue(),'待补充的私聊草稿');
      assert.equal(await page.locator('.lc-bubble').filter({hasText:'变更 42'}).count(),0);
      await page.locator('[data-kind=群聊] .lc-open').click();
      await page.locator('.lc-line-msg').nth(6).waitFor();
      assert.equal(await toggle.isVisible(),false);
      assert.equal(await msg.inputValue(),'稍后补充发布说明。');
      await msg.clear();
      const recents=page.locator('#agent-list');
      assert.equal(await recents.locator('.lc-recent').count(),2);
      assert.equal(await recents.locator('[data-kind=群聊]').count(),1);
      assert.equal(await recents.locator('[data-kind=私聊]').count(),1);
      assert.equal(await recents.locator('.lc-new-work,.lc-work-mark').count(),0);
      assert.deepEqual(errors,[]);
      if (process.env.CHAT_LAB_SCREENSHOT) {
        await page.evaluate(()=>Promise.all(document.getAnimations().filter(a=>a.effect.getTiming().iterations!==Infinity).map(a=>a.finished.catch(()=>{}))));
        await page.screenshot({path:process.env.CHAT_LAB_SCREENSHOT});
      }
      console.log('PASS WebUI inspected the receipt and latest peer reply separately, preserving both drafts.');
      return;
    }
    for (const name of agents) {
      await click('new-agent');
      await click('create-person');
      await page.locator('#new-agent-name').fill(name);
      await click('new-agent-submit');
      await page.locator('#new-agent-dialog').waitFor({state:'hidden'});
    }
    await click('new-agent');
    await click('chat-new-group');
    await page.locator('#chat-group-title').fill(title);
    for (const name of agents) await page.getByRole('checkbox',{name,exact:true}).check();
    await page.getByRole('button',{name:'创建群聊',exact:true}).click();
    await page.locator('.lc-welcome').waitFor();
    const ready = await read();
    assert.equal(ready.scopes.length,1);
    const room = ready.scopes[0];
    assert.equal(room.title,title);
    assert.equal(room.members.length,3);
    const [a,b] = agents.map(name => ready.agents.find(x=>x.name===name).actor);
    assert.notDeepEqual(a,b);
    const task = '@小明 请和小红讨论服务重启后怎样验证消息不重复。你先用一句话给出思路并提及小红，请她用一句话补充反例。两人各发一次就结束。';
    await page.locator('#chat-message').fill(task);
    // Exercise the real owner settings and effective directory without
    // navigating away, creating a work Session or sending the draft.
    await page.locator('#chat-heading').getByRole('button',{name:'Agent 设置'}).click();
    await page.locator('.lc-agent-picker .lc-item').filter({hasText:'小明'}).click();
    const editor=page.locator('#desk-dialog');
    await editor.locator('#as-tab-tools').click();
    await editor.locator('#as-tab-tools[aria-selected=true]').waitFor();
    await editor.locator('.agent-tools input[type=search]').waitFor();
    assert.equal(await editor.locator('.agent-tool-option[data-id="chat_send_message"]').count(),0);
    await editor.getByRole('button',{name:'已生效',exact:true}).click();
    await editor.locator('.agent-tool-option[data-id="chat_send_message"]').waitFor();
    await editor.locator('#as-tab-profile').click();
    await editor.locator('[name=description]').fill('负责消息测试');
    await editor.getByRole('button',{name:'保存',exact:true}).click();
    await editor.waitFor({state:'hidden'});
    const edited=ready.agents.find(x=>x.name===agents[0]).agent_id;
    const saved=await page.request.get(url+'/api/agents/'+encodeURIComponent(edited),
      {headers:{Authorization:'Bearer '+token}});
    assert.equal((await saved.json()).description,'负责消息测试');
    assert.equal(await page.locator('#chat-message').inputValue(),task);
    assert.equal((await read()).scopes[0].last_position,0);
    console.log('PASS Chat tool management, owner settings update and unsent group draft.');
    await page.locator('#chat-message').press('Enter');
    await page.waitForFunction(names => names.every(n=>
      [...document.querySelectorAll('article.lc-line-msg:not(.lc-self) .lc-byline strong')]
        .some(e=>e.textContent===n)),agents,{timeout:105000});
    const {messages} = await read({action:'read_history',arguments:{scope_id:room.scope_id}});
    assert.deepEqual(messages.slice(0,3).map(m=>m.author),[ready.me,a,b]);
    assert.deepEqual(messages[0].mentions,[a]);
    assert.deepEqual(messages[1].mentions,[b]);
    assert.deepEqual(errors,[]);
    console.log('PASS WebUI created two Agents, group, user → 小明 → 小红 through Chat.');
    if (process.env.CHAT_LAB_SCREENSHOT) {
      await page.evaluate(()=>Promise.all(document.getAnimations().filter(a=>a.effect.getTiming().iterations!==Infinity)
        .map(a=>a.finished.catch(()=>{}))));
      await page.screenshot({path:process.env.CHAT_LAB_SCREENSHOT});
    }
  } finally {
    await browser.close();
  }
}
run().catch(err=>{console.error(err);process.exitCode=1;});
