'use strict';
// Fully local fixtures. The same approval endpoint resumes a paused Run in Chat and Work.
const assert = require('node:assert/strict');
const path = require('node:path');
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const {assertFitsHorizontally} = require('./browser_layout.cjs');

const base = 'http://127.0.0.1:7360/webui/';
const ui = path.join(__dirname, '../src/catalog/bundled/webui');
const actor = subject => ({issuer:'local',subject});
const me = actor('qa');
const agents = ['小明','小夏'].map((name,i)=>({id:'agent-'+i,name,owner:'qa',revision:'1',tools:[]}));
const scopes = ['dm','group'].map((kind,i)=>({
  scope_id:kind+'-1', kind, title:i?'简历讨论':'', last_position:0, permissions:['read','send'],
  members:[me,...agents.slice(0,i+1).map(a=>actor(a.id))].map(actor=>({actor,permissions:['read','send']})),
}));
const access = (id, agent_id, chat_scope, reason, actions) => ({
  id, agent_id, chat_scope, status:'awaiting_approval', session_id:'session-'+id, run_id:'run-'+id,
  tool_id:'remote_agent.access', arguments:{ref:'workspace/windows',actions,reason},
  access_review:{host:'device-66', host_name:'Windows', name:'工作区', target:'桌面',
    ref:'workspace/windows', actions, reason},
});
const queue = [
  access('for-dm','agent-0','dm-1','将简历保存到桌面',['write_file']),
  access('for-group','agent-1','group-1','保存小组汇总',['write_file']),
  access('for-work','agent-0',undefined,'工作会话专属',['write_file']),
  access('foreign','agent-1','dm-1','非本会话成员',['write_file']),
  {id:'promote',run_id:'run-promote',tool_id:'remote_agent.apply',status:'awaiting_approval',
    arguments:{plan_ref:'management-plan'},
    approval_reason:{id:'delegate',name:'管理助手',capability_mode:'full',requires_approval:true}},
];
const errors = [], decisions = [], queries = [];
let admin = true;
async function serve(route) {
  const req=route.request(), url=new URL(req.url());
  if (url.origin!==new URL(base).origin) return route.abort();
  if (url.pathname.startsWith('/webui/')) {
    const file=url.pathname.slice('/webui/'.length) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.abort();
    return route.fulfill({path:path.join(ui,file)});
  }
  const send=json=>route.fulfill({json});
  const dest=url.pathname.slice('/api/'.length);
  if (dest==='webui/session') return send({session:'webui-test'});
  if (dest==='identity') return send({owner:'qa',admin,approve:!admin,chat_enabled:true});
  if (dest==='agents') return send(agents);
  if (dest==='openapi.json') return send({paths:{'/api/access-requests':{get:{}}}});
  if (dest==='chat') {
    if (req.method()==='GET') return send({enabled:true,me,scopes,agents:agents.map(a=>({
      agent_id:a.id,name:a.name,actor:actor(a.id),policy:'default',scopes:{},self_manage:false,
    }))});
    const {action}=req.postDataJSON();
    if (action==='read_history') return send({messages:[],has_more:false});
    errors.push('Unexpected Chat action '+action);
    return send({});
  }
  if (dest==='access-requests') {
    queries.push(url.searchParams.get('chat_scope'));
    // Deliberately include unrelated rows. Even a mis-scoped response must not leak into Chat.
    return send(queue.filter(item=>item.status==='awaiting_approval'));
  }
  if (dest==='runs/run-for-work' || dest==='runs/run-promote') return send({agent_id:'agent-0'});
  if (dest.startsWith('tool-calls/')) {
    const item=queue.find(item=>item.id===dest.split('/')[1]);
    if (req.method()==='POST') {
      decisions.push({dest,body:req.postDataJSON(),key:req.headers()['idempotency-key']});
      item.status=req.postDataJSON().allow?'approved':'failed';
    }
    return send({...item,agent_id:undefined});
  }
  return send([]);
}
async function test(page) {
  page.on('pageerror',e=>errors.push(e.message));
  await page.route('**/*',serve);
  const snap = name=>process.env.LOOM_WORKBENCH_SCREENSHOTS && page.screenshot({
    animations:'disabled', path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name+'.png'),
  });
  const cards=page.locator('.lc-requests');
  const button=(scope,name)=>scope.getByRole('button',{name,exact:true});
  await page.goto(base+'#view=inbox&id=dm-1');
  await cards.getByText('小明 申请使用 工作区 · 桌面').waitFor();
  assert.equal(await cards.locator('.lc-request').count(),1);
  assert.equal(queries[0],'dm-1');
  assert.match(await cards.innerText(),/Windows · device-66 · write_file/);
  assert.match(await cards.innerText(),/所有会话.*拒绝仅限本次/);
  assert.doesNotMatch(await page.locator('.lc-room').innerText(),/小组汇总|工作会话专属|非本会话/);
  await page.locator('#chat-message').fill('未发送的草稿');
  await snap('first-ui-dm');
  await button(cards,'放行').dblclick();
  await cards.waitFor({state:'hidden'});
  assert.equal(await page.locator('#chat-message').inputValue(),'未发送的草稿');
  assert.equal(decisions.length,1);
  assert.deepEqual(decisions[0].body,{allow:true,arguments:queue[0].arguments});
  assert.equal(decisions[0].dest,'tool-calls/for-dm/approval');
  assert.match(decisions[0].key,/^approval-/);
  await page.goto(base+'#view=inbox&id=group-1');
  await cards.getByText('小夏 申请使用 工作区 · 桌面').waitFor();
  assert.equal(queries.at(-1),'group-1');
  assert.equal(await cards.locator('.lc-request').count(),1);
  assert.match(await cards.innerText(),/write_file/);
  assert.match(await cards.innerText(),/所有会话.*拒绝仅限本次/);
  await page.setViewportSize({width:390,height:800});
  await assertFitsHorizontally(page,'.lc-requests','.lc-request','.lc-request-body','.lc-composer');
  await snap('first-ui-group');
  await cards.locator('.lc-denial summary').click();
  await cards.getByLabel('拒绝理由').fill(' 仅可查看，不得写入 ');
  assert.equal(await button(cards,'放行').isDisabled(),true);
  await assertFitsHorizontally(page,'.lc-request','.lc-denial input');
  await button(cards,'拒绝本次').click();
  await cards.waitFor({state:'hidden'});
  assert.deepEqual(decisions[1].body,{allow:false,arguments:queue[1].arguments,reason:'仅可查看，不得写入'});
  assert.equal(decisions[1].dest,'tool-calls/for-group/approval');
  await page.setViewportSize({width:1280,height:800});
  await page.goto(base+'#view=toolcall&id=for-work');
  const details=page.locator('.desk-facts').first();
  await details.getByText('工作会话专属').waitFor();
  await details.getByText('agent-0').waitFor();
  await details.getByText('write_file',{exact:true}).waitFor();
  assert.match(await details.innerText(),/所有会话.*拒绝仅限本次/);
  await button(page,'放行').click();
  const dialog=page.locator('#desk-form');
  await dialog.getByText('工作区 · 桌面').waitFor();
  await dialog.getByText(/所有会话.*拒绝仅限本次/).waitFor();
  assert.equal(await dialog.locator('textarea').first().isDisabled(),true);
  await button(dialog,'确认批准').click();
  await dialog.waitFor({state:'hidden'});
  assert.equal(decisions.length,3);
  assert.deepEqual(decisions[2].body,{allow:true,arguments:queue[2].arguments});
  queue[2].status='awaiting_approval';
  await page.reload();
  await button(page,'拒绝本次').click();
  await dialog.locator('input[name=reason]').fill('只读');
  await button(dialog,'确认拒绝').click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(decisions[3].body,{allow:false,arguments:queue[2].arguments,reason:'只读'});
  await page.goto(base+'#view=toolcall&id=promote');
  await details.getByText('管理助手').waitFor();
  await details.getByText('管理员',{exact:true}).waitFor();
  await button(page,'授予全部能力').click();
  await dialog.getByText(/目标 Agent 将能管理/).waitFor();
  await dialog.getByText('管理助手',{exact:true}).waitFor();
  await snap('first-ui-promote');
  await button(dialog,'确认批准').click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(decisions[4].body,{allow:true,arguments:queue[4].arguments});
  await page.goto(base+'#view=inbox');
  await page.locator('#chat-work').click();
  await page.locator('#new-agent').click();
  await page.locator('.new-agent-capabilities').waitFor();
  assert.match(await page.locator('.new-agent-capabilities').innerText(),/基础工具.*按需申请.*所有会话/);
  assert.equal(await page.locator('#new-agent-access input').isChecked(),false);
  await snap('first-ui-onboarding');
  await page.goto('about:blank');
  const previous=queries.length;
  admin=false;
  queue[0].status='awaiting_approval';
  await page.goto(base+'#view=inbox&id=dm-1');
  await page.locator('.lc-welcome').waitFor();
  assert.equal(queries.length,previous);
  assert.equal(await cards.locator('.lc-request').count(),0);
  queue[4].status='awaiting_approval';
  await page.goto(base+'#view=toolcall&id=promote');
  await details.getByText('管理助手').waitFor();
  assert.equal(await button(page,'授予全部能力').count(),0);
  assert.equal(await button(page,'批准').count(),0);
  assert.equal(await button(page,'拒绝').count(),0);
  assert.deepEqual(errors,[]);
}
(async()=>{
  const browser=await chromium.launch({headless:true,executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const page=await browser.newPage({viewport:{width:1280,height:800}});
    page.setDefaultTimeout(5500);
    await test(page);
    console.log('PASS tool onboarding, DM, group and work approvals, unchanged arguments and admin gating');
  } finally { await browser.close(); }
})().catch(e=>{ console.error(e,errors); process.exitCode=1; });
