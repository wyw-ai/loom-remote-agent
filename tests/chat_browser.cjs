'use strict';
// Browser-facing controls only. Live delivery, models and restarts use chat_stack.py.
const assert = require('node:assert/strict');
const path = require('node:path');
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const {assertFitsHorizontally} = require('./browser_layout.cjs');

const base = 'http://127.0.0.1:7360/webui/';
const ui = path.join(__dirname, '../src/catalog/bundled/webui');
const actor = subject => ({issuer:'qa.chat',subject});
const agents = [{id:'agent-a',name:'小明'},{id:'agent-b',name:'小红'}].map(a => ({...a,owner:'qa',revision:'v1',tools:[],capability_mode:'custom'}));
const optionalTool = {id:'notes.lookup',source:'home',description:'查询笔记',direct:true};
const me = actor('me');
const member = actor => ({actor,permissions:['read','send'],revision:1});
const everyone = ['read','send','invite','remove','manage'];
const events = [], errors = [], scopes = [], history = [];
const contacts=[];
const peerChats=['agent-b','agent-c','agent-d'].map((subject,i)=>({
  id:'chat-'+subject,from:actor('agent-a'),to:actor(subject),
  created_at:new Date(Date.now()-i*86400000).toISOString()
}));
function inspectWindow(args) {
  const nested=args.path.includes('ref-bc');
  const latest=!!args.peer_scope && !args.path.length;
  const from=actor(nested?'agent-b':'agent-a');
  const to=latest?peerChats.find(e=>e.id===args.peer_scope).to:actor(nested?'agent-c':'agent-b');
  const date="2026-11-06T03:58:00.000Z";
  const lines=['上次备份还在吗','在，镜像也留着呢','这次发版的回滚方案咱们再核一下','好，我去确认下数据库的备份','备份已经有了，我再看眼恢复记录'];
  const thread=Array.from({length:nested?1:90},(_,i)=>({
    scope_id:nested?'second':'first',message_id:'watch'+i,position:i+1,author:i%2?to:from,
    created_at:i<44?'2026-11-02T03:58:00.000Z':date,
    content:nested?'确认一下数据库备份':lines[i-42]||('联调记录 '+(i+1)),
  }));
  const after=args.after??(nested?0:latest?90-args.limit:24);
  const messages=thread.slice(after,after+args.limit);
  const another={id:'ref-bc',from:to,to:actor('agent-c'),source_position:46,created_at:date};
  return {messages,anchor_position:nested?1:latest?90:45,from,to,has_more:after+messages.length<thread.length,
    contacts:messages.some(m=>m.position===46)?[another]:[]};
}
const workSessions = [
  {owner:'qa',agent_id:'agent-a',id:'qa-work',title:'检查发布日志',created_at:1730358000},
  {owner:'qa',agent_id:'agent-a',id:'qa-hidden',title:'内部私聊推理',chat_route:true},
  {owner:'other',agent_id:'agent-b',id:'someone',title:'另一个账号'}
];
let enabled = false, offline = false, linked=false, delegated=false;
async function serve(route) {
  const req = route.request();
  const url = new URL(req.url());
  if (url.origin !== new URL(base).origin) return route.abort();
  if (url.pathname.startsWith('/webui/')) {
    const file = url.pathname.slice('/webui/'.length) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.abort();
    return route.fulfill({path:path.join(ui,file)});
  }
  const send = json => route.fulfill({json});
  const dest = url.pathname.slice('/api/'.length);
  if (dest === 'webui/session') return send({session:'webui-test'});
  if (dest === 'identity') return send({owner:'qa',subject:delegated?'member':undefined,admin:true,chat_enabled:enabled});
  if (delegated && (dest==='direct-inbox'||dest.includes('/work'))) {
    errors.push('unexpected personal access: '+dest);
    return route.fulfill({status:403,json:{error:'owner only'}});
  }
  if (dest === 'agents') return send(agents);
  if (dest === 'openapi.json') return send({paths:{}});
  if (dest==='sessions' && offline) return send([]);
  if (dest==='catalog/tools') return send([optionalTool]);
  const agent=dest.startsWith('agents/') && agents.find(a=>a.id===dest.split('/')[1]);
  if (agent && dest==='agents/'+agent.id) {
    if (req.method()==='PATCH') {
      const patch=req.postDataJSON();
      events.push({action:'updateAgent',agent:agent.id,patch});
      const {expected_revision,...fields}=patch;
      if (expected_revision!==agent.revision) return route.fulfill({status:409,json:{error:'Stale revision'}});
      Object.assign(agent,fields,{revision:'v2'});
    }
    return send(agent);
  }
  if (agent && dest==='agents/'+agent.id+'/tools') {
    events.push({action:'agentTools',agent:agent.id});
    return send(agent.tools.some(t=>t.tool===optionalTool.id) ? [optionalTool] : []);
  }
  if (dest==='sessions' && req.method()==='POST') {
    const session={...req.postDataJSON(),owner:'qa',title:'新的工作记录'};
    assert.ok(!('selection' in session));
    workSessions.push(session);
    return send(session);
  }
  if (dest==='sessions') {
    events.push({action:'listSessions',agent:url.searchParams.get('agent_id')});
    return send(workSessions);
  }
  if (dest==='sessions/qa-work/context/items')
    return send([{role:'user',content:'上次查到了第 7 行。'}]);
  if (dest==='direct-inbox') return send({items:linked?[{agent_id:'agent-a',message_id:'a1',role:'assistant',content:'这条来自原生单聊',created_at:Math.ceil(Date.now()/1000)+2,unread:1}]:[]});
  if (dest==='agents/agent-a/work') {
    events.push({action:'direct',method:req.method()});
    return send({last_message:{message_id:'a1'},items:[
      {message_id:'q',role:'user',source:'ra',content:'请问下小红',created_at:1699999000},
      {message_id:'a1',role:'assistant',source:'ra',content:'这条来自原生单聊',created_at:1700000000}],matters:[]});
  }
  if (dest !== 'chat') return send([]);
  if (offline) return route.fulfill({status:502,json:{error:'Chat offline'}});
  events.push(req.method()==='POST' ? req.postDataJSON() : {action:'index'});
  if (req.method()==='GET') return send({enabled,me,site_id:'chat-fixture',can_inspect:true,scopes:scopes.map(s=>{
    const m = history.findLast(m=>m.scope_id===s.scope_id);
    return {...s,last_position:m?.position||0,last_message:m && {...m,preview:m.content}};
  }),agents:agents.map(a=>({
    agent_id:a.id,name:a.name,actor:actor(a.id),policy:'default',scopes:{},self_manage:false,
    expected_replies:a.id==='agent-b',native_direct:linked && a.id==='agent-a',
  }))});
  const {action, arguments:args} = events.at(-1);
  const room = scopes.find(s=>s.scope_id===args.scope_id);
  switch (action) {
    case 'create_group':
      scopes.push({scope_id:'group1',kind:'group',title:args.title,permissions:everyone,
        members:[member(me),...args.members.map(member)]});
      return send(scopes[0]);
    case 'open_dm':
      scopes.push({scope_id:'dm1',kind:'dm',title:'',permissions:['read','send'],members:[member(me),member(args.peer)]});
      return send({scope_id:'dm1'});
    case 'get_scope': return send(room);
    case 'read_history':
      return send({messages:history.filter(m=>m.scope_id===args.scope_id && m.position>args.after)
        .slice(0,args.limit),has_more:false,contacts:args.scope_id==='dm1' && args.activity_from?contacts:[]});
    case 'contact_peers': return send({
      peers:(args.scope_id==='dm1'||args.agent_id==='agent-a') && (contacts.length || peerChats.length>4)?peerChats:[],
      contacts:args.source_message_ids?.includes('q')?[{...peerChats[0],id:'handoff',source_message_id:'q'}]:[],
    });
    case 'inspect_contact': return send(inspectWindow(args));
    case 'send_message': {
      const msg = {message_id:'m'+(history.length+1),position:history.length+1,scope_id:args.scope_id,
        created_at:new Date().toISOString(),author:me,mentions:args.mentions,content:args.content,reply_to_message_id:args.reply_to};
      history.push(msg);
      return send(msg);
    }
    case 'set_policy': return send({ok:true});
    case 'remove_member': room.members=room.members.filter(m=>m.actor.subject!==args.actor.subject);return send({});
    case 'invite_member': room.members.push(member(args.actor)); return send({});
    case 'leave_group': scopes.splice(scopes.indexOf(room),1);return send({});
    case 'set_member_permissions':
      room.members.find(m=>m.actor.subject===args.actor.subject).permissions=args.permissions; return send({});
  }
  return route.fulfill({status:400,json:{error:'Unexpected request'}});
}
async function test(page) {
  page.on('pageerror',e => errors.push(e.message));
  page.on('dialog',d=>d.accept());
  await page.route('**/*',serve);
  const button = name => page.getByRole('button',{name,exact:true});
  const snap = async name => {
    if (process.env.LOOM_WORKBENCH_SCREENSHOTS)
      await page.screenshot({animations:'disabled',path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name+'.png')});
  };
  await page.goto(base+'#view=inbox');
  await page.locator('#desk-nav[data-connected=true]').waitFor({state:'attached'});
  assert.equal(await page.locator('#chat-nav').isVisible(),false);
  assert.equal(events.length,0);
  enabled=true;
  offline=true;
  await page.goto('about:blank');
  await page.goto(base);
  await page.locator('#chat-state').getByText(/暂时无法更新/).waitFor();
  await page.locator('.agent-directory').waitFor();
  offline=false;
  await page.goto('about:blank');
  // The previous page was the independent composer and read its Agent directory.
  const previousToolReads = events.filter(e=>e.action==='agentTools').length;
  await page.goto(base+'#view=inbox');
  await page.locator('.lc-directory').waitFor();
  const recents=page.locator('#agent-list');
  const chatOnly=async()=>{
    assert.equal(await recents.locator('.lc-recent:not([data-kind="私聊"],[data-kind="群聊"])').count(),0);
    assert.equal(await recents.locator('.lc-new-work,.lc-work-mark').count(),0);
    assert.doesNotMatch(await recents.locator('.lc-recent').allTextContents().then(x=>x.join()),/检查发布日志|新的工作记录|内部私聊推理|另一个账号/);
  };
  await recents.getByText('小明',{exact:true}).waitFor();
  await chatOnly();
  assert.equal(await recents.locator('.lc-recent').count(),0);
  assert.equal(await recents.locator('.agent-row').count(),2);
  assert.ok(!events.some(e=>e.action==='listSessions'),'Chat should not fetch work sessions');
  await page.locator('.agent-directory').waitFor();
  await snap('chat-home');
  await page.locator('#new-agent').click();
  await button('唤醒策略').click();
  const exact = page.getByRole('checkbox',{name:'小明 的精确短答唤醒'});
  assert.equal(await exact.isChecked(),false);
  assert.equal(await page.getByRole('checkbox',{name:'小红 的精确短答唤醒'}).isChecked(),true);
  await page.locator('dialog.lc-dialog input[type=checkbox]').first().check();
  await page.locator('.lc-dialog').getByText('已保存').waitFor();
  const lastPolicy = () => events.filter(e=>e.action==='set_policy').at(-1).arguments;
  assert.deepEqual(lastPolicy(),{agent_id:'agent-a',policy:'default',self_manage:true,expected_replies:false});
  await exact.check();
  await page.locator('.lc-dialog').getByText('已保存').waitFor();
  assert.deepEqual(lastPolicy(),{agent_id:'agent-a',policy:'default',self_manage:true,expected_replies:true});
  await exact.uncheck();
  await page.locator('.lc-dialog').getByText('已保存').waitFor();
  assert.deepEqual(lastPolicy(),{agent_id:'agent-a',policy:'default',self_manage:true,expected_replies:false});
  await page.keyboard.press('Escape');
  await page.locator('#new-agent').click();
  await page.locator('#chat-new-group').click();
  await page.locator('#chat-group-title').fill('Loom 开发组');
  for(const a of agents) await page.getByRole('checkbox',{name:a.name,exact:true}).check();
  await page.getByLabel('搜索群成员').fill('小明');
  assert.equal(await page.locator('.lc-pick:visible').count(),1);
  await page.getByLabel('搜索群成员').clear();
  await snap('chat-new');
  await button('创建群聊').click();
  await page.locator('.lc-welcome').waitFor();
  assert.deepEqual(events.find(e=>e.action==='create_group').arguments.members,[actor('agent-a'),actor('agent-b')]);
  const msg=page.locator('#chat-message');
  const editor=page.locator('#desk-dialog');
  const settings=page.locator('#chat-heading').getByRole('button',{name:'Agent 设置',exact:true});
  assert.equal(await page.locator('.lc-composer').getByRole('button',{name:'选择工具'}).count(),0);
  const people=page.locator('dialog.lc-agent-picker');
  const lastPatch=()=>events.filter(e=>e.action==='updateAgent').at(-1);
  const saveAgent=async()=>{
    await editor.getByRole('button',{name:'保存',exact:true}).click();
    await editor.waitFor({state:'hidden'});
  };
  assert.equal(events.filter(e=>e.action==='agentTools').length,previousToolReads,'Opening Chat must not load every Agent tool list');
  await button('@小明').click();
  await msg.fill('请和小红讨论一下今天的发布计划。');
  await msg.press('Enter');
  await page.locator('.lc-bubble').first().waitFor();
  assert.deepEqual(history[0].mentions,[actor('agent-a')]);
  history.push({message_id:'m2',scope_id:'group1',position:2,created_at:new Date().toISOString(),
    author:actor('agent-a'),content:'我来负责把版本打包。',mentions:[actor('agent-b')]});
  await page.locator('article.lc-line-msg:not(.lc-self)').waitFor();
  const group=page.locator('[data-kind=群聊] .lc-open');
  assert.equal(await group.getAttribute('aria-current'),'page');
  await group.getByText('小明：我来负责把版本打包。').waitFor();
  await snap('chat-room');
  await button('回复').last().click();
  const groupUrl=page.url();
  await msg.fill('那测试交给你了。');
  await settings.click();
  await people.locator('.lc-item').filter({hasText:'小红'}).click();
  await editor.getByRole('heading',{name:'Agent 设置 · 小红'}).waitFor();
  await editor.locator('#as-tab-tools').click();
  await editor.getByRole('checkbox',{name:'工具 · notes.lookup'}).check();
  await saveAgent();
  assert.deepEqual(lastPatch(),{action:'updateAgent',agent:'agent-b',
    patch:{expected_revision:'v1',tools:[{tool:'notes.lookup'}]}});
  assert.equal(page.url(),groupUrl);
  assert.equal(await msg.inputValue(),'那测试交给你了。');
  assert.equal(history.length,2);
  await msg.fill('@小红 那测试交给你了。');
  await msg.press('Enter');
  await page.locator('.lc-quote').waitFor();
  assert.deepEqual(history.at(-1).mentions,[actor('agent-b')]);
  assert.equal(history.at(-1).reply_to_message_id,'m2');
  // Switching to a participant opens a private scope, preserving the original chat.
  await msg.fill('等你测试后我再合并。');
  agents.push({id:'agent-c',name:'小夏',owner:'qa',revision:'v1',tools:[]});
  agents.push({id:'agent-d',name:'小林',owner:'qa',revision:'v1',tools:[]});
  await button('私聊 小明').click();
  await page.locator('.lc-welcome').waitFor();
  assert.equal(await msg.inputValue(),'');
  await group.getByText('草稿').waitFor();
  const peerToggle=page.locator('.lc-peers-toggle');
  assert.equal(await peerToggle.count(),0);
  await button('请 TA 联系其他 Agent').click();
  await page.locator('.lc-dialog .lc-item').filter({hasText:'小红'}).click();
  assert.equal(await msg.inputValue(),'请你私聊「小红」，');
  assert.equal(history.length,3);
  await msg.fill('请你私聊「小红」，商量一下回滚方案。');
  await msg.press('Enter');
  await page.locator('.lc-bubble').waitFor();
  assert.equal(history.at(-1).scope_id,'dm1');
  const receipt=page.locator('.lc-receipt');
  assert.equal(await receipt.innerText().then(s=>s.replace(/\s+/g,'')),'已发送给小明');
  await snap('chat-sent');
  const sent=history.at(-1);
  await msg.fill('保留我的草稿');
  contacts.push({from:actor('agent-a'),to:actor('agent-b'),id:'ref-ab',
    source_position:sent.position,created_at:sent.created_at});
  contacts.push({...contacts[0],id:'ref-ab-extra'},{...contacts[0],id:'ref-ac',to:actor('agent-c')});
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  const contact=page.locator('.lc-room .lc-contact-peer').filter({hasText:'小红'});
  await contact.waitFor();
  assert.match(await contact.innerText(),/2 条/);
  assert.equal(await page.locator('.lc-room .lc-contact').count(),1);
  assert.equal(await page.locator('.lc-room .lc-contact-peer').count(),2);
  const initialURL=page.url();
  await peerToggle.waitFor();
  assert.equal(await peerToggle.locator('.lc-peer-stack .agent-avatar').count(),3);
  await snap('chat-contact');
  // The directory includes 小林 even though that conversation predates
  // every receipt on the visible page. Hover must not load private bodies.
  const topBefore=await contact.boundingBox();
  await peerToggle.hover();
  const peerMenu=page.locator('.lc-peer-list');
  await peerMenu.waitFor();
  assert.deepEqual(await peerMenu.locator('.lc-peer-name').allTextContents(),['小红','小夏','小林']);
  assert.equal(events.some(e=>e.action==='inspect_contact'),false);
  const firstPeer=peerMenu.locator('.lc-peer-option').first();
  const lastPeer=peerMenu.locator('.lc-peer-option').last();
  const finishMotion=()=>peerMenu.evaluate(e=>Promise.all(e.getAnimations({subtree:true}).map(a=>a.finished.catch(()=>{}))));
  await finishMotion();
  const stack=await peerToggle.locator('.lc-peer-stack').boundingBox();
  const row=await firstPeer.locator('.agent-avatar').boundingBox();
  assert.ok(Math.abs(stack.x-row.x)<2 && row.y>stack.y+stack.height);
  assert.ok((await peerMenu.boundingBox()).width<130);
  assert.equal(await peerMenu.locator('time').count(),0);
  assert.equal((await contact.boundingBox()).y,topBefore.y);
  await snap('chat-peers');
  await lastPeer.hover();
  await page.mouse.move(40,620);
  await peerMenu.waitFor({state:'hidden'});
  await peerToggle.hover();
  await firstPeer.hover();
  await peerMenu.getByText('小林',{exact:true}).click();
  const tail=page.locator('dialog.lc-inspector');
  await tail.getByText('联调记录 90',{exact:true}).waitFor();
  assert.match(await tail.locator('.lc-watch-head').innerText(),/小林/);
  assert.equal(await tail.locator('.lc-at-contact').count(),0);
  assert.equal(await tail.locator('article').count(),41);
  const atEnd=()=>tail.locator('.lc-watch-feed').evaluate(e=>Math.abs(e.scrollHeight-e.scrollTop-e.clientHeight)<2);
  assert.ok(await atEnd());
  await tail.getByText('查看更早的消息',{exact:true}).click();
  await tail.getByText('联调记录 10',{exact:true}).waitFor();
  await tail.locator('.lc-watch-feed').evaluate(e=>e.scrollTop=0);
  await tail.getByText('最新消息',{exact:true}).click();
  await tail.locator('article').nth(41).waitFor({state:'detached'});
  assert.ok(await atEnd());
  await page.keyboard.press('Escape');
  await tail.waitFor({state:'detached'});
  await peerToggle.focus();
  await page.keyboard.press('ArrowDown');
  assert.equal(await page.locator('.lc-peer-option:focus .lc-peer-name').innerText(),'小红');
  await page.keyboard.press('Escape');
  await peerMenu.waitFor({state:'hidden'});
  await contact.click();
  const inspector=page.locator('dialog.lc-inspector').first();
  const atContact=inspector.locator('.lc-at-contact');
  await atContact.waitFor();
  assert.match(await atContact.innerText(),/回滚方案/);
  assert.equal(await inspector.locator('textarea,.lc-to-dm,.lc-send,.desk-link').count(),0);
  assert.match(await inspector.locator('.lc-stamp').last().innerText(),/11月6日 周五 11:58 · 相隔 4 天$/);
  const centered=()=>atContact.evaluate(e=>{
    const feed=e.closest('.lc-feed').getBoundingClientRect(),rect=e.getBoundingClientRect();
    return Math.abs(rect.y+rect.height/2-feed.y-feed.height/2)<10;
  });
  assert.ok(await centered());
  await snap('chat-inspector');
  // Let the dialog finish moving so Playwright won't scroll the link to the top while retrying.
  await inspector.evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)));
  await inspector.locator('.lc-contact-peer').click();
  const nested=page.locator('dialog.lc-inspector').nth(1);
  await nested.locator('.lc-bubble').filter({hasText:'确认一下数据库备份'}).waitFor();
  assert.deepEqual(events.filter(e=>e.action==='inspect_contact').at(-1).arguments.path,['ref-ab','ref-bc']);
  await page.keyboard.press('Escape');
  await nested.waitFor({state:'hidden'});
  assert.ok(await centered());
  await inspector.getByText('查看更早的消息',{exact:true}).click();
  await inspector.getByText('联调记录 1',{exact:true}).waitFor();
  await inspector.getByText('查看更多消息',{exact:true}).click();
  await inspector.getByText('联调记录 90',{exact:true}).waitFor();
  assert.equal(await inspector.locator('article').count(),90);
  assert.equal(await inspector.locator('.lc-stamp').count(),2);
  await page.setViewportSize({width:375,height:780});
  await inspector.getByText('回到联络处').click();
  assert.ok(await centered());
  await assertFitsHorizontally(page,'.lc-inspector','.lc-watch-feed','.lc-watch-tools');
  await snap('chat-inspector-mobile');
  await inspector.getByText('关闭聊天').click();
  await inspector.waitFor({state:'detached'});
  await page.mouse.move(10,700);
  await peerToggle.tap();
  await peerMenu.waitFor();
  await finishMotion();
  await assertFitsHorizontally(page,'.lc-peers-toggle','.lc-peer-list');
  await snap('chat-peers-mobile');
  await peerMenu.getByText('小夏',{exact:true}).tap();
  await tail.getByText('联调记录 90',{exact:true}).waitFor();
  assert.match(await tail.locator('.lc-watch-head').innerText(),/小夏/);
  assert.ok(await atEnd());
  await tail.getByText('关闭聊天').click();
  await tail.waitFor({state:'detached'});
  await page.setViewportSize({width:1280,height:800});
  assert.equal(page.url(),initialURL);
  assert.equal(await msg.inputValue(),'保留我的草稿');
  await msg.clear();
  assert.equal(history.at(-1),sent);
  assert.equal(await page.locator('.lc-watch-feed').count(),0);
  agents.splice(2);
  contacts.length=0;
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  await contact.waitFor({state:'detached'});
  await peerToggle.waitFor({state:'detached'});
  await chatOnly();
  await button('私聊设置').click();
  await page.locator('dialog.lc-dialog').waitFor();
  assert.equal(await button('新建工作会话').count(),0);
  await page.keyboard.press('Escape');
  await button('邀请其他 Agent 建群').click();
  assert.equal(await page.getByRole('checkbox',{name:'小明'}).isChecked(),true);
  await page.keyboard.press('Escape');
  const privateUrl=page.url();
  await msg.fill('这条先别发。');
  await settings.click();
  await editor.locator('input[name=name]').fill('明哥');
  await snap('chat-settings');
  await saveAgent();
  assert.deepEqual(lastPatch(),{action:'updateAgent',agent:'agent-a',
    patch:{expected_revision:'v1',name:'明哥'}});
  await page.locator('#chat-heading .lc-title strong').filter({hasText:/^明哥$/}).waitFor();
  await recents.locator('[data-kind=私聊]').getByText('明哥',{exact:true}).waitFor();
  assert.equal(page.url(),privateUrl);
  assert.equal(await msg.inputValue(),'这条先别发。');
  await msg.clear();
  history.push({message_id:'m5',scope_id:'group1',position:4,created_at:new Date().toISOString(),
    author:actor('agent-b'),content:'好的，验证完会回到这里。'});
  await group.locator('.lc-unread').waitFor({timeout:11000});
  await snap('chat-direct');
  assert.ok(!events.some(e=>e.action==='listSessions'),'Chat settings must not load work sessions');
  await page.keyboard.press('Control+k');
  await page.locator('#quick-query').fill('Loom 开发组');
  await page.locator('#quick-query').press('Enter');
  await page.locator('.lc-bubble').filter({hasText:'验证完'}).waitFor();
  assert.equal(await msg.inputValue(),'等你测试后我再合并。');
  assert.equal(await group.locator('.lc-unread').count(),0);
  await msg.clear();
  await snap('chat-continued');
  const motion=()=>page.locator('.lc-room').evaluate(e=>getComputedStyle(e).animationName);
  assert.match(await motion(),/lc-rise/);
  await page.emulateMedia({reducedMotion:'reduce'});
  assert.equal(await motion(),'none');
  // A member joined elsewhere while this tab was open. Both the roster and the
  // audience must catch up without dropping the in-memory draft.
  await msg.fill('同步成员，暂不发送');
  scopes[0].members.push(member(actor('observer')));
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  await page.locator('.lc-title').getByText('4 人').waitFor();
  await settings.click();
  await people.waitFor();
  assert.equal(await people.locator('.lc-item').count(),2,'Unknown participants cannot be configured');
  await page.keyboard.press('Escape');
  assert.equal(await msg.inputValue(),'同步成员，暂不发送');
  scopes[0].members.pop();
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  await page.locator('.lc-title').getByText('3 人').waitFor();
  await page.locator('#connection-button').click();
  await page.locator('#token-input').fill('browser-test-only');
  await page.locator('#credential-save').click();
  await page.locator('#credential-save').waitFor({state:'hidden'});
  await page.locator('.lc-bubble').filter({hasText:'验证完'}).waitFor();
  assert.equal(await msg.inputValue(),'同步成员，暂不发送');
  await msg.clear();
  await page.setViewportSize({width:375,height:780});
  await assertFitsHorizontally(page,'#desk-panel','.lc-room','.lc-feed','.lc-composer');
  await snap('chat-mobile');
  await settings.click();
  await people.waitFor();
  await assertFitsHorizontally(page,'#chat-heading','.lc-agent-picker');
  await snap('chat-agent-picker-mobile');
  await people.locator('.lc-item').filter({hasText:'小红'}).click();
  await editor.locator('#as-tab-tools').click();
  await editor.locator('#as-tab-tools[aria-selected=true]').waitFor();
  assert.ok(await editor.getByRole('checkbox',{name:'工具 · notes.lookup'}).isChecked());
  await page.keyboard.press('Escape');
  await page.locator('#sidebar-toggle').click();
  await assertFitsHorizontally(page,'#sidebar','#agent-list');
  await snap('chat-mobile-list');
  await group.click();
  await page.locator('#sidebar').waitFor({state:'hidden'});
  await button('群成员与设置').click();
  await page.getByLabel('小红 的唤醒策略').selectOption('active');
  assert.equal(await page.getByRole('checkbox',{name:/精确短答唤醒/}).count(),0);
  await page.locator('.lc-dialog').getByText('已保存').waitFor();
  assert.deepEqual(events.filter(e=>e.action==='set_policy').at(-1).arguments,
    {agent_id:'agent-b',scope_id:'group1',policy:'active'});
  await assertFitsHorizontally(page,'.lc-dialog');
  await snap('chat-members');
  await button('设置 小红').click();
  await editor.getByRole('heading',{name:'Agent 设置 · 小红'}).waitFor();
  await assertFitsHorizontally(page,'#desk-dialog','.agent-settings');
  await snap('chat-settings-mobile');
  await page.keyboard.press('Escape');
  await button('群成员与设置').click();
  await button('禁言').last().click();
  await button('群成员与设置').click();
  await button('取消禁言').waitFor();
  await button('移除').last().click();
  await button('群成员与设置').click();
  await button('邀请').click();
  await button('群成员与设置').click();
  await page.keyboard.press('Escape');
  // The page boundary (40/41) is mid-conversation. Local midnight, 14:59,
  // 15:00 and four quiet days must group exactly the same on either page.
  const priorEvening='2023-12-31T15:58:00.000Z';
  for(const item of history) if(item.scope_id==='group1') item.created_at=priorEvening;
  const times=['2023-12-31T16:00:00.000Z','2023-12-31T16:14:59.000Z',
    '2023-12-31T16:29:59.000Z','2024-01-04T16:29:59.000Z'];
  for(let i=5;i<=90;i++) history.push({message_id:'more'+i,scope_id:'group1',position:i,
    created_at:i<43 ? priorEvening : times[Math.min(3,i-43)],author:actor('agent-a'),content:'记录 '+i});
  await page.reload();
  await page.locator('.lc-bubble').filter({hasText:'记录 90'}).waitFor();
  assert.equal(await page.locator('.lc-line-msg').count(),50);
  const feed=page.locator('.lc-feed');
  const stamps=()=>feed.locator('time.lc-stamp').allTextContents();
  const year=await page.evaluate(()=>new Date().getFullYear());
  const labels=['2023年12月31日 周日 23:58','2024年1月1日 周一 00:00','00:29','2024年1月5日 周五 00:29 · 相隔 4 天']
    .map(label=>label.replace(year+'年',''));
  assert.deepEqual(await stamps(),labels);
  const exactTime=feed.locator('.lc-byline time').nth(3);
  assert.equal(await exactTime.getAttribute('datetime'),times[1]);
  assert.match(await exactTime.getAttribute('aria-label'),/00:14:59/);
  await button('查看更早的消息').click();
  await page.locator('.lc-line-msg').nth(89).waitFor();
  assert.deepEqual(await stamps(),labels,'Loading older messages must not duplicate the former first divider');
  const position=()=>feed.evaluate(e=>e.scrollTop);
  const prior=await position();
  history.push({message_id:'m91',scope_id:'group1',position:91,created_at:'2024-01-04T16:44:59.000Z',
    author:actor('agent-b'),content:'读旧消息时收到的新消息'});
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  await page.locator('.lc-bubble').filter({hasText:'读旧消息时'}).waitFor();
  assert.deepEqual(await stamps(),[...labels,'00:44']);
  assert.equal(await position(),prior);
  await page.locator('.lc-latest').click();
  assert.ok(await position()>prior);
  await button('群成员与设置').click();
  await button('退出群聊').click();
  await page.locator('.lc-directory').waitFor();
  await assertFitsHorizontally(page,'.lc-directory');
  await page.locator('.lc-item').first().click();
  await msg.fill('你好');
  await msg.press('Enter');
  await page.locator('.lc-bubble').filter({hasText:'你好'}).waitFor();
  await assertFitsHorizontally(page,'.lc-room','.lc-tools','.lc-composer');
  await snap('chat-mobile-private');
  assert.equal(events.filter(e=>e.action==='open_dm').length,1);
  assert.equal(history.at(-1).scope_id,'dm1');
  assert.equal(history.at(-1).mentions,undefined);
  const sessionReads=events.filter(e=>e.action==='listSessions').length;
  const sends=events.filter(e=>e.action==='send_message').length;
  await msg.fill('帮我看看最新的发布日志。');
  await settings.click();
  await editor.locator('#as-tab-workspaces').click();
  await editor.locator('#as-tab-workspaces[aria-selected=true]').waitFor();
  await page.keyboard.press('Escape');
  assert.equal(events.filter(e=>e.action==='listSessions').length,sessionReads);
  assert.equal(events.filter(e=>e.action==='send_message').length,sends);
  assert.equal(await msg.inputValue(),'帮我看看最新的发布日志。');

  // Work stays with the Agent, even after creating and resuming sessions.
  await page.setViewportSize({width:1280,height:800});
  await page.locator('.agent-row[data-agent-id=agent-a]').click();
  const work=page.locator('#session-list');
  const old=work.getByRole('button',{name:'检查发布日志'});
  await old.waitFor();
  assert.equal(await work.locator('.session-button:not(.native-entry)').count(),1);
  assert.equal(events.find(e=>e.action==='listSessions')?.agent,'agent-a');
  await page.locator('.agent-new-session[data-agent-id=agent-a]').click();
  await work.getByRole('button',{name:'新的工作记录'}).waitFor();
  assert.equal(workSessions.at(-1).agent_id,'agent-a');
  await old.click();
  await page.locator('.message-user').filter({hasText:'上次查到了第 7 行。'}).waitFor();
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(1)).get('session'),'qa-work');
  await recents.locator('[data-kind=私聊] .lc-open').first().click();
  await recents.locator('[data-kind=私聊]').getByText('明哥',{exact:true}).waitFor();
  await chatOnly();
  assert.equal(await recents.locator('.lc-recent').count(),1);
  // A long list, no receipt in this page of the human DM. The last
  // contact must be reachable by touch without expanding the timeline.
  for (let i=1;i<=19;i++) {
    const id='peer-'+i;
    agents.push({id,name:'发布协作成员 '+i,owner:'qa',revision:'v1',tools:[]});
    peerChats.push({id:'chat-'+id,from:actor('agent-a'),to:actor(id),created_at:'2025-06-01T01:00:00Z'});
  }
  await page.setViewportSize({width:375,height:780});
  await page.goto('about:blank');
  await page.goto(privateUrl);
  await peerToggle.tap();
  await peerMenu.waitFor();
  assert.ok(await peerMenu.evaluate(e=>e.scrollHeight>e.clientHeight));
  await lastPeer.tap();
  await tail.getByText('联调记录 90',{exact:true}).waitFor();
  assert.match(await tail.locator('.lc-watch-head').innerText(),/发布协作成员 19/);
  await tail.getByText('关闭聊天').tap();
  await tail.waitFor({state:'detached'});
  // Only a verified pair uses native direct. Existing Chat history
  // is a separate read-only archive and never creates a second DM.
  const cut=events.length;
  linked=true;
  scopes.find(s=>s.scope_id==='dm1').native_agent_id='agent-a';
  scopes.push({scope_id:'group2',kind:'group',title:'线上讨论',permissions:everyone,members:[member(me),member(actor('agent-a'))]});
  history.push({scope_id:'group2',message_id:'g1',position:1,author:actor('agent-a'),created_at:new Date().toISOString(),content:'组内消息'});
  await page.setViewportSize({width:1280,height:800});
  await page.goto('about:blank');
  await page.goto(base+'#view=inbox&id=group2');
  await page.locator('.lc-to-dm').click();
  await page.locator('#messages').getByText('这条来自原生单聊').waitFor();
  assert.equal(await recents.locator('[data-kind=私聊]').count(),0);
  await recents.locator(':scope > .agent-entry:first-child .agent-preview').getByText('这条来自原生单聊').waitFor();
  assert.equal(await page.locator('#chat-message').count(),0);
  await page.locator('#native-contact button').click();
  await page.locator('dialog.lc-dialog .lc-item').filter({hasText:'小红'}).click();
  assert.equal(await page.locator('#prompt').inputValue(),'请你私聊「小红」，');
  await page.locator('#prompt').fill('原生私聊草稿');
  await page.locator('#messages [data-message-id=q] + .lc-contacts-sent .lc-contact-peer').click();
  await inspector.locator('.lc-at-contact').filter({hasText:'回滚方案'}).waitFor();
  const receiptPath=events.findLast(e=>e.action==='inspect_contact').arguments;
  assert.deepEqual(receiptPath.path,['handoff']);
  assert.equal(receiptPath.agent_id,'agent-a');
  assert.equal(receiptPath.scope_id,undefined);
  await inspector.locator('.lc-watch-close').click();
  await snap('native-inbox');
  await page.locator('#native-peers .lc-peers-toggle').hover();
  await page.locator('#native-peers .lc-peer-option').first().click();
  await tail.getByText('联调记录 90',{exact:true}).waitFor();
  assert.equal(events.findLast(e=>e.action==='inspect_contact').arguments.agent_id,'agent-a');
  await tail.getByText('关闭聊天').click();
  await page.locator('#work-archive').click();
  await page.getByText('回到单聊',{exact:true}).click();
  assert.equal(await page.locator('#prompt').inputValue(),'原生私聊草稿');
  await page.locator('#prompt').press('Enter');
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(events.slice(cut).filter(e=>e.action==='direct'&&e.method==='POST').length,1);
  assert.ok(!events.slice(cut).some(e=>['send_message','open_dm'].includes(e.action)));

  // A team administrator using a delegated subject retains ordinary Sessions
  // and their own Chat DM, even if the Agent normally opens a Matter inbox.
  await page.goto('about:blank');
  linked=false;
  delegated=true;
  agents[0].work_mode='matter';
  agents.push({id:'other-agent',name:'另一团队',owner:'other',work_mode:'matter'});
  workSessions.push({id:'owner-only',owner:'qa',agent_id:'agent-a',work_session:true,title:'私有事项'});
  delete scopes.find(s=>s.scope_id==='dm1').native_agent_id;
  await page.goto(base+'#agent=agent-a&work=direct');
  await page.locator('#session-list').getByText('检查发布日志').click();
  await page.locator('.message-user').filter({hasText:'上次查到了第 7 行。'}).waitFor();
  assert.equal(await page.locator('#work-return:visible,#work-nav:visible,#work-mode,.native-entry,.agent-row[data-agent-id=other-agent]').count(),0);
  assert.doesNotMatch(await recents.innerText(),/私有事项|工作历史|这条来自原生单聊/);
  await page.locator('#new-agent').click();
  await page.locator('#chat-contacts').click();
  await page.locator('.lc-directory .lc-item').filter({hasText:'明哥'}).click();
  await page.locator('#chat-message').fill('成员私聊草稿');
  assert.equal(await page.locator('#direct-state').innerText(),'');
  assert.deepEqual(errors,[]);
}
(async()=>{
  const browser=await chromium.launch({headless:true,executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  const page=await browser.newPage({viewport:{width:1280,height:800},timezoneId:'Asia/Shanghai',hasTouch:true});
  page.setDefaultTimeout(6200);
  try { await test(page); console.log('PASS delegated Session and Chat access, mixed recents, verified native DM and archive, Agent work sessions, DM, group, in-chat Agent settings and tool bindings, handoff draft, unread, search, history, membership, mobile and disabled state'); }
  catch(err) { console.error(errors,events.slice(-4),await page.locator('body').innerText().then(t=>t.slice(-350))); throw err; }
  finally { await browser.close(); }
})().catch(err=>{console.error(err);process.exitCode=1;});
