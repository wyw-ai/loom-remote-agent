'use strict';
// Exercise the bundled files against deterministic private work and external summaries.
const assert = require('node:assert/strict');
const path = require('node:path');
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const {assertFitsHorizontally} = require('./browser_layout.cjs');
const base = 'http://127.0.0.1:7361/webui/';
const ui = path.join(__dirname, '../src/catalog/bundled/webui');
const agent = {id:'desk', name:'发布助手', work_mode:'matter', revision:1, owner:'qa', capability_mode:'standard'};
const agents = [agent, {id:'old', name:'旧版助手', owner:'qa'}];
const matters = [
  {matter_id:'release', source:'ra', title:'发布计划', goal:'核实本周发布时间', status:'waiting_user',
    next:'等你确认后通知发布人', completion_condition:'发布人确认时间', evidence:'已收到测试回执'},
  {matter_id:'docs', source:'ra', title:'整理项目文档', goal:'汇总待办和负责人', status:'waiting_event',
    due_at:Date.now()+3600000,next:'核对待办人选'},
  {matter_id:'room', source:'chat', title:'研发群的进度', status:'active',next:'外部私有安排',evidence:'外部私有回执'},
  {matter_id:'phone', source:'wechat', title:'客户回访', status:'completed'},
  {matter_id:'pending',source:'ra',title:'安排项目复盘',status:'active',needs_review:true},
  {matter_id:'review-main',source:'ra',title:'内部回看',status:'active'},
].map((m,i)=>({...m, revision:1, session_id:'session-'+i, created_at:1796066400-i*600}));
const initiative={owner:'ra',enabled:true,revision:2,main_id:'review-main',session_id:'review-internal',
  earliest_minutes:30,latest_minutes:240,last_review_at:Date.now()-360000,
  earliest_at:Date.now()+1440000,latest_at:Date.now()+14040000,
  gaps:[{matter_id:'pending',title:'安排项目复盘',revision:1},{matter_id:'room',title:'外部私有安排'}]};
const schedules=[];
const sessions = [
  {owner:'qa',id:'independent',agent_id:'desk',title:'我的独立会话'},
  {owner:'qa',id:'hidden',agent_id:'desk',title:'接待',work_session:true},
  {owner:'qa',id:'room',agent_id:'desk',title:'群聊推理',chat_route:true},
];
const items = [
  {...matters[0], role:'user', content:'请查发布计划。'},
  {...matters[1], role:'user', content:'把文档也整理一下。'},
  {...matters[0], role:'assistant', content:'周五发布可以吗？', run_id:'qa-run',automatic:true},
  // The projection must refuse a misrouted external body even on a partial refresh.
  {...matters[2], role:'user', content:'群里说的秘密'},
  {session_id:'review-internal',source:'ra',role:'assistant',content:'内部回看结果'},
];
const errors = [], posts = [], changes = [];
const reads=[];
const original={message_id:'m0',content:'先看这个较早的方案',role:'user',source:'ra',created_at:1796066000};
items[0].message_id='m1';
items[1].message_id='m2';
items[2].message_id='m3';
items[2].quote=original;
items[2].reply_to='m0';
const figures=(input,output,hit,calls=1,reported=calls)=>({
  tokens:{input,output,total:input+output},
  cache:hit==null?{sampled_calls:0,hit_rate:null}:
    {hit_tokens:hit,miss_tokens:input-hit,hit_rate:hit/input,sampled_calls:reported},
  calls:{total:calls,reported},
});
const auto={run_id:'qa-run',status:'completed',trigger:'automatic',trigger_kind:'oi_event',created_at:1796066400,
  elapsed_ms:2100,elapsed_precision_ms:1,...figures(2000,400,1760)};
const stats={...figures(11000,1600,8360,4),automatic:figures(2000,400,1760)};
const review=figures(100,100,50),continuation=figures(300,100,90);
const watches=[{watch_id:'w1',app:'release-check',event:'release.ready',purpose:'验证通过后继续发布',once:true,
  connection:'test',instance_ref:'build-1',status:'listening',ignored:42,woken:0,collected:3,revision:2,
  code:'return function(event) return "wake" end'}];
const operations=[];
let fail = true, pending = false;
let answer;
async function respond(route) {
  const req = route.request(), url = new URL(req.url());
  if (url.origin !== new URL(base).origin) return route.abort();
  if (url.pathname.startsWith('/webui/')) {
    const file = url.pathname.slice(7) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.abort();
    return route.fulfill({path:path.join(ui,file)});
  }
  const api = url.pathname.slice(5);
  const ok = json => route.fulfill({json});
  if (api === 'webui/session') return ok({session:'test-webui'});
  if (api === 'identity') return ok({owner:'qa'});
  if (api === 'openapi.json') return ok({paths:{}});
  if (api === 'agents') return ok(agents);
  if (api === 'agents/desk/usage') {
    if (url.searchParams.has('run_ids')) {
      assert.equal(url.searchParams.get('run_ids'),'qa-run');
      return ok({runs:[auto]});
    }
    if (url.searchParams.has('matter_id')) {
      if (url.searchParams.get('matter_id')==='room') return ok({...figures(0,0,null,0),runs:[]});
      if (url.searchParams.get('matter_id')==='pending') return ok({...figures(0,0,null,0),runs:[]});
      if (url.searchParams.get('matter_id')==='review-main') return ok({
        ...review,review,automatic:review,runs:[{...review,trigger:'automatic',trigger_kind:'review',run_id:'private-review'}],
      });
      if (url.searchParams.get('matter_id')==='docs') return ok({
        ...continuation,continuation,automatic:continuation,
        runs:[{...continuation,trigger:'automatic',trigger_kind:'continuation',run_id:'next-step'}],
      });
      assert.equal(url.searchParams.get('matter_id'),'release');
      return ok({...stats,matter_id:'release',watch_activity:{ignored:42,collected:3,woken:1},runs:[
        {run_id:'old-claim',trigger:'user',created_at:1796052300,status:'completed',...figures(9000,1200,6600,3)},
        auto,
      ]});
    }
    const start=new Date(), end=new Date();
    start.setHours(0,0,0,0);end.setHours(24,0,0,0);
    assert.equal(url.searchParams.get('from_ms'),String(start.getTime()));
    assert.equal(url.searchParams.get('to_ms'),String(end.getTime()));
    return ok({...figures(11400,1800,8500,7,6),automatic:figures(2400,600,1900,3),review,continuation,
      matters:[{matter_id:'release',title:'发布计划',...stats},
      {matter_id:'docs',title:'整理项目文档',...continuation,continuation,automatic:continuation},
      {matter_id:'review-main',title:'主事项',...review,review,automatic:review},
      {matter_id:null,title:null,tokens:{total:null},cache:{sampled_calls:0},calls:{total:1,reported:0}}]});
  }
  if (api === 'runs/qa-run/usage') return ok({...auto,model_calls:[
    {...auto,reason:'compaction',model:'example/flash',mode:'background'},
  ]});
  if (api === 'agents/desk/matters/release/watches') return ok({items:watches});
  if (api === 'agents/desk/matters/release/watches/w1') {
    const data=req.postDataJSON();
    assert.equal(data.expected_revision,watches[0].revision++);
    operations.push(data.operation);
    watches[0].status=({pause:'paused',resume:'listening',stop:'stopped'})[data.operation];
    return ok(watches[0]);
  }
  if (api === 'agents/desk/event-sources') return ok({
    items:[{connection:'test',app:'release-check',instance_ref:'build-1',revision:'v1',
      event:url.searchParams.get('cursor')?'release.failed':'release.ready',
      description:'发布结果',schema:{type:'object',properties:{title:{type:'string'}}}}],
    issues:[],next_cursor:url.searchParams.get('cursor')?null:'1',
  });
  if (api === 'agents/desk') {
    if (req.method()==='PATCH') {
      const patch=req.postDataJSON();
      changes.push(patch);
      agent.work_mode=patch.work_mode;
      agent.revision++;
    }
    return ok(agent);
  }
  if (api === 'sessions') return ok(sessions.filter(s=>s.agent_id===url.searchParams.get('agent_id')));
  if (api === 'sessions/independent/context/items') return ok([{role:'user',content:'独立记录'}]);
  if (api === 'sessions/hidden/runs') return ok([{id:'waiting',status:answer?'completed':'waiting'}]);
  if (api === 'sessions/hidden/operation-state') return ok({last_run_id:'waiting'});
  if (api === 'runs/waiting/tool-calls')
    return ok([{id:'q1',tool_id:'ask_user',status:'awaiting_input',question:'请确认是否发布。'}]);
  if (api === 'events') {
    assert.deepEqual(req.postDataJSON(),{content:'确认'});
    return ok({id:'answer'});
  }
  if (api === 'events/answer/deliveries') {
    answer=req.postDataJSON();
    items.at(-1).status='completed';
    return ok({run_id:'waiting'});
  }
  if (api === 'agents/desk/matters/release/status') {
    const body=req.postDataJSON();
    assert.equal(body.expected_revision,matters[0].revision);
    matters[0].status=body.status;
    matters[0].revision++;
    return ok(matters[0]);
  }
  if (api === 'agents/desk/initiative') {
    assert.equal(req.method(),'POST');
    assert.equal(initiative.owner,'ra');
    const {expected_revision,...patch}=req.postDataJSON();
    if (expected_revision!==initiative.revision) return route.fulfill({status:409,json:{error:'stale'}});
    schedules.push(req.postDataJSON());
    Object.assign(initiative,patch,{revision:expected_revision+1,
      earliest_at:patch.enabled?Date.now()+patch.earliest_minutes*60000:null,
      latest_at:patch.enabled?Date.now()+patch.latest_minutes*60000:null,
    });
    return ok(initiative);
  }
  const latest={agent_id:'desk',message_id:'m3',role:'assistant',content:'周五发布可以吗？',created_at:1796066400};
  if(api==='direct-inbox') return ok({items:[{...latest,unread:reads.length?0:1}]});
  if(api==='agents/desk/work/read') {
    assert.equal(req.method(),'POST');
    reads.push(req.postDataJSON());
    return ok({status:'ok'});
  }
  if (api === 'agents/desk/work') {
    if (url.searchParams.get('before')==='m1') return ok({items:[original],has_more:false});
    if (req.method()==='POST') {
      const body=req.postDataJSON();
      posts.push({body,key:req.headers()['idempotency-key']});
      if (fail) { fail=false; return route.fulfill({status:503,json:{error:'offline'}}); }
      items.push({...matters[0],role:'user',content:body.content});
      pending=true;
      return ok({state:'accepted',matter_id:'release',session_id:'session-0'});
    }
    const result = await ok({initiative,matters,has_more:true,last_message:latest,unread:reads.length?0:1,items:url.searchParams.has('summary')?[]:items,pending,private_session_ids:['hidden']});
    if (pending) {
      pending=false;
      items.push({...matters[0],role:'assistant',content:'已记入发布计划。'});
    }
    return result;
  }
  if (api.endsWith('/work') || api==='chat' || api.startsWith('sessions/room/')) errors.push(api);
  return ok([]);
}

async function check(page) {
  await page.route('**/*',respond);
  page.on('pageerror',e=>errors.push(e.message));
  page.setDefaultTimeout(7000);
  const prompt=page.locator('#prompt'), timeline=page.locator('#messages');
  const snap=async name=>{
    if (process.env.LOOM_WORKBENCH_SCREENSHOTS)
      await page.screenshot({animations:'disabled',path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name+'.png')});
  };
  const selectMode=async value=>{
    await page.locator('#thread-avatar-button').click();
    const dialog=page.locator('#desk-dialog');
    await dialog.locator('[name=work_mode]').selectOption(value);
    await dialog.getByRole('button',{name:'保存',exact:true}).click();
    await dialog.waitFor({state:'hidden'});
  };
  await page.goto(base+'#agent=desk');
  await page.locator('#work-nav.native-root').waitFor();
  await timeline.getByText('周五发布可以吗？').waitFor();
  await page.locator('.agent-entry .agent-preview').getByText('周五发布可以吗？').waitFor();
  await timeline.locator('.native-quote').click();
  await timeline.locator('[data-message-id=m0]').waitFor();
  assert.deepEqual(reads,[{message_id:'m3'}]);
  await timeline.locator('[data-message-id=m3]').getByText('引用',{exact:true}).click();
  await page.locator('#work-quote').filter({hasText:/周五发布可以吗/}).waitFor();
  await page.locator('#work-quote').click();
  assert.doesNotMatch(await timeline.innerText(),/群里说的秘密|内部回看/);
  const row=page.locator('.agent-row[data-agent-id=desk]');
  const assertDirectOnly=async()=>{
    assert.equal(await row.getAttribute('aria-expanded'),null);
    assert.equal(await row.getAttribute('aria-controls'),null);
    assert.equal(await page.locator('.agent-entry.active .agent-access').count(),1);
    assert.equal(await page.locator('.agent-entry.active :is(.agent-new-session,#session-list,select)').count(),0);
  };
  await assertDirectOnly();
  await row.click();
  await assertDirectOnly();
  await page.locator('#quick-open').click();
  assert.doesNotMatch(await page.locator('#quick-results').innerText(),/新建会话|我的独立会话/);
  await page.keyboard.press('Escape');
  const panel=page.locator('#work-info');
  const total=panel.locator('.work-cost strong');
  const plan=page.locator('#work-initiative');
  const first=panel.locator('[name=earliest_minutes]'),last=panel.locator('[name=latest_minutes]');
  const toggle=panel.locator('[name=enabled]'),save=panel.getByRole('button',{name:'保存安排'});
  await plan.click();
  await panel.getByText(/下次回看/).waitFor();
  assert.equal(await first.inputValue(),'30');
  assert.equal(await last.inputValue(),'240');
  assert.doesNotMatch(await panel.innerText(),/外部私有|review-internal/);
  await snap('work-initiative');
  await panel.getByRole('button',{name:'主事项用量 ›'}).click();
  await panel.locator('.work-stat-list').getByText(/自动唤醒 · 主事项回看/).waitFor();
  assert.match(await panel.locator('.work-auto-line').innerText(),/命中 50 · 未命中 50/);
  await page.keyboard.press('Escape');
  await plan.click();
  await first.fill('300');
  await save.click();
  assert.equal(await last.evaluate(x=>x.validity.customError),true);
  assert.deepEqual(schedules,[]);
  await first.fill('45');
  initiative.revision++;
  initiative.earliest_minutes=60;
  await save.click();
  await panel.getByText(/已在别处更改/).waitFor();
  assert.equal(await first.inputValue(),'60');
  await first.fill('15');
  await last.fill('90');
  await save.click();
  await panel.getByText('已保存回看安排。').waitFor();
  assert.deepEqual(schedules,[{expected_revision:3,enabled:true,earliest_minutes:15,latest_minutes:90}]);
  await toggle.uncheck();
  await save.click();
  await panel.getByText('已暂停周期回看').waitFor();
  assert.equal(await last.isDisabled(),true);
  await page.keyboard.press('Escape');
  await page.setViewportSize({width:320,height:590});
  await plan.click();
  await panel.getByText('已暂停周期回看').waitFor();
  await toggle.check();
  await save.click();
  await panel.getByText(/下次回看/).waitFor();
  assert.deepEqual(schedules.map(s=>s.enabled),[true,false,true]);
  await assertFitsHorizontally(page,'#work-nav','#work-info','#work-info-body','.review-fields');
  await snap('work-initiative-mobile');
  await panel.getByText('整理项目文档').click();
  await page.locator('#work-summary').getByText(/续办 · 核对待办人选/).waitFor();
  await page.locator('#work-usage').click();
  await panel.locator('.work-stat-list').getByText(/自动唤醒 · 事项续办/).waitFor();
  await page.keyboard.press('Escape');
  await plan.click();
  await panel.getByText('安排项目复盘').click();
  await page.locator('#work-summary').getByText('待回看').waitFor();
  await page.locator('#work-feed').click();
  initiative.owner='one';
  await plan.click();
  await panel.getByText('由 One 安排回看').waitFor();
  assert.equal(await panel.locator('input').count(),0);
  await page.keyboard.press('Escape');
  initiative.owner='ra';
  await page.setViewportSize({width:1280,height:820});
  assert.equal(await page.locator('#messages .auto-trigger, #messages .work-event').count(),0);
  await page.locator('#work-events').click();
  await panel.getByText('release.ready').waitFor();
  assert.equal(await panel.locator('[data-scope=watches]').count(),0,'The mixed feed cannot select a watch by recency');
  await page.keyboard.press('Escape');
  await page.locator('#messages button.run-usage').filter({hasText:'本次用量'}).click();
  await total.filter({hasText:'2,400'}).waitFor();
  assert.match(await panel.innerText(),/自动唤醒 · OI 事件/);
  assert.match(await panel.innerText(),/后台压缩/);
  assert.equal(await panel.locator('.work-cache strong').innerText(),'88%');
  await panel.locator('[data-scope=matter]').click();
  await total.filter({hasText:'12,600'}).waitFor();
  assert.equal(await panel.locator('.work-cache strong').innerText(),'76%');
  assert.match(await panel.locator('.work-filter-cost').innerText(),/已忽略 42 · 已收集 3 · 已唤醒 1/);
  assert.equal(await panel.locator('.work-filter-cost strong').innerText(),'0 Token');
  assert.equal(await panel.locator('.work-stat-list details').count(),2);
  await snap('work-usage');
  await panel.locator('[data-scope=day]').click();
  await total.filter({hasText:'≥ 13,200'}).waitFor();
  const automatic=panel.locator('.work-auto-line');
  assert.match(await automatic.filter({hasText:'主事项回看'}).innerText(),/200 Token[\s\S]*50%/);
  assert.match(await automatic.filter({hasText:'事项续办'}).innerText(),/400 Token[\s\S]*30%/);
  await snap('work-day');
  const unassigned=panel.locator('details').filter({hasText:'未归类'});
  await unassigned.locator('summary').click();
  assert.match(await unassigned.innerText(),/缓存未上报/);
  assert.doesNotMatch(await unassigned.innerText(),/0%/);
  assert.match(await panel.innerText(),/6 \/ 7 次请求有缓存回执/);
  await page.setViewportSize({width:320,height:630});
  await panel.locator('#work-info-body').evaluate(node=>{node.scrollTop=0;});
  await snap('work-usage-mobile');
  await assertFitsHorizontally(page,'#work-info','#work-info-tabs','#work-info-body','.work-stat-list');
  await panel.locator('summary').first().click();
  await panel.getByRole('button',{name:'整件事的用量 ›'}).click();
  await panel.locator('.work-stat-list summary').filter({hasText:'自动唤醒'}).click();
  await panel.getByRole('button',{name:'本次用量 ›'}).click();
  await total.filter({hasText:'2,400'}).waitFor();
  await page.keyboard.press('Escape');
  await page.setViewportSize({width:1280,height:820});
  await prompt.fill('单聊的草稿');
  await snap('work-feed');
  await page.locator('.matter-link[data-matter-id=release]').first().click();
  await page.locator('#work-summary').getByText('等你回复').waitFor();
  assert.match(await page.locator('.matter-facts').innerText(),/等你确认后通知发布人[\s\S]*发布人确认时间[\s\S]*已收到测试回执/);
  await page.locator('#work-usage-total').filter({hasText:'12.6K'}).waitFor();
  await page.locator('#work-events').click();
  await panel.getByText('监听中').waitFor();
  await panel.getByText('查看过滤规则').click();
  assert.match(await panel.innerText(),/return function/);
  await panel.locator('[data-scope=sources]').click();
  await panel.getByText('release.ready').click();
  assert.match(await panel.innerText(),/properties/);
  await panel.getByText('加载更多事件').click();
  await panel.getByText('release.failed').waitFor();
  await panel.locator('[data-scope=watches]').click();
  await panel.getByText('暂停关注').click();
  await panel.getByText('已暂停').waitFor();
  await panel.getByText('恢复关注').click();
  await panel.getByText('监听中').waitFor();
  await page.setViewportSize({width:320,height:590});
  await assertFitsHorizontally(page,'#work-nav','#work-info','#work-info-body');
  await snap('work-interest-mobile');
  await panel.getByText('停止关注').click();
  assert.deepEqual(operations,['pause','resume']);
  await panel.getByText('确认停止关注').click();
  await panel.getByText('已停止').waitFor();
  assert.deepEqual(operations,['pause','resume','stop']);
  await panel.locator('#work-info-close').click();
  await page.setViewportSize({width:1280,height:820});
  assert.equal(await prompt.isVisible(),false);
  assert.equal(await prompt.isDisabled(),true);
  assert.doesNotMatch(await timeline.innerText(),/文档|秘密/);
  await page.locator('#work-feed').click();
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(await prompt.inputValue(),'单聊的草稿');
  await timeline.locator('[data-message-id=m3]').getByText('引用',{exact:true}).click();
  await prompt.fill('可以，周五发布。');
  await page.locator('#send').click();
  await page.locator('#status').filter({hasText:'发送失败'}).waitFor();
  assert.equal(await prompt.inputValue(),'可以，周五发布。');
  await page.locator('#send').click();
  await timeline.getByText('已记入发布计划。').waitFor();
  assert.deepEqual(posts[0].body,{content:'可以，周五发布。',reply_to:'m3'});
  assert.ok(posts[0].key);
  assert.deepEqual(posts[1],posts[0]);
  await page.locator('.matter-link[data-matter-id=release]').first().click();
  await page.locator('#work-summary').getByText('等你回复').waitFor();
  await page.setViewportSize({width:375,height:720});
  await page.locator('#conversation-scroll').evaluate(node=>{node.scrollTop=0;});
  await snap('work-detail-mobile');
  await assertFitsHorizontally(page,'#work-nav','#work-summary','#messages');
  for (const [button,status] of [['暂停','已暂停'],['重新开启','进行中'],['标为完成','已完成'],['重新开启','进行中']]) {
    await page.locator('#work-summary').getByRole('button',{name:button}).click();
    await page.locator('#work-summary .matter-status').filter({hasText:status}).waitFor();
    assert.equal(await prompt.isVisible(),false);
    if (status==='已完成') {
      assert.match(await page.locator('.matter-facts').innerText(),/完成依据/);
      assert.doesNotMatch(await page.locator('.matter-facts').innerText(),/下一步/);
    }
  }
  await page.locator('#work-matters').click();
  await page.locator('.matter-row').first().waitFor();
  await assertFitsHorizontally(page,'#matter-list');
  await snap('work-list-mobile');
  assert.match(await page.locator('#matter-list').innerText(),/微信/);
  assert.match(await page.locator('#matter-list').innerText(),/续办 · 核对待办人选/);
  assert.doesNotMatch(await page.locator('#matter-list').innerText(),/外部私有|内部回看/);
  await page.locator('.matter-row[data-matter-id=room]').click();
  await page.locator('.matter-note').waitFor();
  assert.equal(await prompt.isVisible(),false);
  assert.equal(await timeline.innerText(),'');
  assert.equal(await page.locator('#work-summary button').count(),0);
  assert.doesNotMatch(await page.locator('#work-summary').innerText(),/外部私有/);
  await page.goBack();
  await page.locator('.matter-row[data-matter-id=release]').click();
  await page.locator('#work-summary').getByText('发布计划',{exact:true}).waitFor();
  assert.equal(await prompt.isVisible(),false);
  await page.reload();
  await page.locator('#work-summary').getByText('发布计划',{exact:true}).waitFor();
  assert.equal(await prompt.isVisible(),false);
  await page.setViewportSize({width:1280,height:820});
  await page.locator('#work-feed').click();
  await page.locator('#prompt:enabled').waitFor();
  await prompt.fill('查看明日安排');
  await prompt.press('Enter');
  await timeline.getByText('查看明日安排').waitFor();
  assert.deepEqual(posts.at(-1).body,{content:'查看明日安排'});
  await timeline.locator('[data-message-id=m3]').getByText('引用',{exact:true}).click();
  await prompt.fill('周五没问题');
  await prompt.press('Enter');
  await timeline.locator('.message-user .message-content').filter({hasText:'周五没问题'}).waitFor();
  assert.deepEqual(posts.at(-1).body,{content:'周五没问题',reply_to:'m3'});
  await prompt.fill('切换时保留的工作草稿');
  await row.click();
  await assertDirectOnly();
  await selectMode('session');
  await timeline.getByText('独立记录').waitFor();
  await page.locator('.agent-new-session[data-agent-id=desk]').waitFor();
  await page.locator('#session-list').getByText('我的独立会话').waitFor();
  assert.equal(await page.locator('#session-list select').count(),0);
  await prompt.fill('会话草稿');
  await page.locator('#session-list .native-entry').click();
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(await prompt.inputValue(),'切换时保留的工作草稿');
  await page.locator('#work-return').click();
  await timeline.getByText('独立记录').waitFor();
  assert.equal(await prompt.inputValue(),'会话草稿');
  await page.locator('#session-list').getByText('工作历史').click();
  await timeline.getByText('查看明日安排').waitFor();
  assert.equal(await prompt.isVisible(), false);
  initiative.owner='external';
  await plan.click();
  await panel.getByText(/工作历史仅供查阅/).waitFor();
  assert.equal(await panel.locator('input').count(),0);
  await page.keyboard.press('Escape');
  initiative.owner='ra';
  await page.locator('#work-return').click();
  await timeline.getByText('独立记录').waitFor();
  assert.equal(await prompt.inputValue(),'会话草稿');
  await selectMode('matter');
  await page.locator('#work-nav.native-root').waitFor();
  await assertDirectOnly();
  assert.equal(await prompt.inputValue(),'切换时保留的工作草稿');
  assert.deepEqual(changes,[{work_mode:'session',expected_revision:1},{work_mode:'matter',expected_revision:2}]);
  items.push({role:'user',content:'请准备发布。',source:'ra',session_id:'hidden',run_id:'waiting',status:'waiting'});
  await page.locator('#work-refresh').click();
  await page.getByRole('button',{name:'查看等待中的问题或审批'}).click();
  await page.getByText('请确认是否发布。').waitFor();
  await prompt.fill('确认');
  await page.locator('#send').click();
  await prompt.waitFor({state:'hidden'});
  assert.deepEqual(answer,{action:'add_input',run_id:'waiting',target:{session_id:'hidden'},question_id:'q1'});
  await page.locator('#work-return').click();
  await page.locator('#work-nav.native-root').waitFor();
  assert.equal(await prompt.inputValue(),'切换时保留的工作草稿');
  await page.locator('.agent-row[data-agent-id=old]').click();
  await page.locator('#prompt:enabled').waitFor();
  assert.equal(await page.locator('#workspace-select, #new-session-dialog').count(),0);
  assert.equal(await page.locator('#work-nav').isVisible(),false);
  assert.deepEqual(errors,[]);
}

(async () => {
  const browser=await chromium.launch({executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    await check(await browser.newPage({viewport:{width:1280,height:820}}));
    console.log('PASS native DM, flat Matter navigation, read-only records, quoted follow-up, retry, pagination, sources, statuses, mobile, Session, draft isolation, watch controls, review cadence, One, metering and cache coverage');
  } finally { await browser.close(); }
})().catch(e=>{console.error(e,errors); process.exitCode=1;});
