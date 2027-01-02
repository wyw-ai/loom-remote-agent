'use strict';
// Exercise the bundled WebUI against an isolated, mutable two-project OI catalog.
// Run with node tests/workspace_browser.cjs. Uses the same Playwright env as workbench_e2e.py.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const { assertCenteredRow, assertFitsHorizontally } = require('./browser_layout.cjs');
const assets = path.join(__dirname, '../src/catalog/bundled/webui');
const base = 'http://127.0.0.1:7360';
const actions = ['list_workspaces','get_workspace','list_available_apps','create_workspace',
  'update_workspace','start_workspace','stop_workspace','delete_workspace'];
const app = (host,name) => ({instance:'office',app:name,name,host,kind:'app',ready:true,
  ref:host + '-' + name, target:host + '/' + name, whole:true,
  actions:['list_files','read_file'].map(id=>({id:name+'-'+id,name:id}))});
let instances = [app('mac-a','docs'), app('mac-b','docs'), app('mac-a','search'), app('mac-b','apps')];
const ref = workspace_ref => ({instance:'office',workspace_ref});
const initial = {workspace_id:'alpha',name:'Loom One',environment:'code',directory:'one',
  apps:['filesystem'],alias:'one',status:'ready',revision:'r1'};
const agent = {owner:'qa',name:'工作助手',id:'desktop',revision:1,capability_mode:'custom',
  grants:{toolsets:['other']},
  basic_tools_disabled:['remote_agent.dispatch'],
  tools:[{toolset:'other'}],allowed_selection:[{ref:'alpha'}], default_selection:[{ref:'alpha'}]};
const settings = {auto_workspaces:false,revision:'r3',admitted_workspaces:['alpha']};
const manager = {instance:'office',instance_ref:'manager',host:'mac',ready:true,actions};
let projects = [initial], session;
const requests = [], errors = [];
const access = [
  {id:'done',status:'allow',name:'背包',ref:'inventory',actions:['take']},
  {id:'ban',status:'ban',name:'内置工具',ref:'builtin',actions:['plugins.install']},
  {id:'mgr',status:'ask',name:'Agent 管理',ref:'admin',actions:['remote_agent.apply']},
  {id:'blocked',status:'ask',name:'外部工作区',ref:'office',actions:['list_files'],request_id:'r1',pending:true},
  {id:'new',status:'ask',name:'共享笔记',ref:'notes',actions:['read_board'],host_name:'Windows',
    origin:'WeChat',pending:true,request_id:'r2',reason:'查上次会话的笔记'},
  {id:'foreign',agent_id:'other',status:'allow',ref:'other',actions:['other_permission']},
].map(record => ({kind:'tool',agent_id:agent.id,updated_at:1700000000,...record}));
const behavior = (description,status,id) => ({kind:'behavior',id,name:description,description,
  ref:'behavior',actions:[description],status,origin:'管理台',revision:1,updated_at:1700000000});
access.push({...behavior('吃苹果','ask','fruit'),pending:true,request_id:'r3',origin:'聊天'});
const toolReview = {id:'call',agent_id:agent.id,session_id:'s1',run_id:'run',
  arguments:{ref:'files',actions:['read_file'],reason:'查看原始文件'},
  access_review:{ref:'files',name:'文档目录',actions:['read_file']}};
function catalog() {
  return projects.filter(p => p.status === 'ready').map(p => ({
    ...ref(p.workspace_id), ...p, host:'mac', ready:true,instance_ref:'project-' + p.alias,
    admitted:settings.admitted_workspaces.includes(p.workspace_id),
    actions:['read_file'],sessions:session ? [session] : [],
  }));
}
async function serve(route) {
  const request = route.request(), pathname = new URL(request.url()).pathname;
  if (pathname.startsWith('/webui/')) {
    const file = pathname.slice('/webui/'.length) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.fulfill({status:404});
    return route.fulfill({path:path.join(assets,file)});
  }
  const dest = pathname.slice('/api/'.length);
  const body = request.postDataJSON();
  const respond = json => route.fulfill({json});
  if (dest === 'workspace-managers') return respond([{...manager, projects:catalog()}]);
  if (dest.startsWith('workspace-managers/office/manager/')) {
    const action = dest.split('/').pop();
    requests.push({action,body});
    if (action === 'list_workspaces') return respond({workspaces:projects});
    if (action === 'list_available_apps') return respond({environments:[{id:'code', name:'项目目录'}],
      apps:['filesystem','shell','skills'].map(code => ({code,version:'1.0',actions:['run']}))});
    if (action === 'create_workspace') {
      // The caller may not know whether the first request was accepted.
      if (requests.filter(r => r.action === action).length === 1)
        return route.fulfill({status:504,json:{error:'回执超时'}});
      projects.push({...body,workspace_id:'beta',status:'ready',revision:'r2'});
      return respond(projects[1]);
    }
    const p = projects.find(p => p.workspace_id === body.workspace_id);
    if (action === 'update_workspace') Object.assign(p, body.changes);
    if (action === 'stop_workspace') p.status = 'stopped';
    if (action === 'start_workspace') p.status = 'ready';
    if (action === 'delete_workspace') projects = projects.filter(x => x !== p);
    return respond(p);
  }
  if (dest === 'webui/session') return respond({session:'qa'});
  if (dest === 'identity') return respond({owner:'qa',admin:true});
  if (dest === 'openapi.json') return respond({paths:{}});
  if (dest === 'agents') return respond([agent]);
  if (dest === 'agents/desktop') {
    if (request.method() === 'PATCH') {
      requests.push({action:'patch-agent',body});
      Object.assign(agent, body);
    }
    return respond(agent);
  }
  if (dest === 'agents/desktop/access') {
    if (request.method() === 'POST') {
      requests.push({action:'add',body,key:request.headers()['idempotency-key']});
      if (access.some(r=>r.description===body.description))
        return route.fulfill({status:409,json:{error:'already exists'}});
      const row=behavior(body.description,body.status,'added');
      access.push(row);
      return respond(row);
    }
    requests.push({action:'read-access'});
    return respond({items:access});
  }
  if (dest === 'access-requests') return respond([
    ...(requests.some(r=>r.action==='approve-call') ? [] : [toolReview]),
    {...toolReview,id:'other-call',agent_id:'other',access_review:{...toolReview.access_review,name:'其他申请'}},
  ]);
  if (dest.startsWith('agents/desktop/access/')) {
    const [id,action] = dest.split('/').slice(-2);
    const entry = access.find(r=>r.id===id);
    requests.push({action,id,body,key:request.headers()['idempotency-key']});
    assert.ok(['deny','allow','ban','ask','remove'].includes(action));
    if (entry.kind==='behavior' && body.revision!==entry.revision)
      return route.fulfill({status:409,json:{error:'rule changed'}});
    assert.deepEqual(body,{...(entry.pending ? {request_id:entry.request_id} : {}),
      ...(entry.kind==='behavior' ? {revision:entry.revision} : {})});
    if (action==='remove') {
      assert.equal(entry.kind,'behavior');
      access.splice(access.indexOf(entry),1);
      return respond({});
    }
    if (entry.kind==='behavior') entry.revision++;
    entry.status = action === 'deny' ? 'ask' : action;
    entry.pending = false;
    delete entry.request_id;
    return respond(entry);
  }
  if (dest === 'tool-calls/call/approval') {
    requests.push({action:'approve-call',body,key:request.headers()['idempotency-key']});
    return respond({});
  }
  if (dest === 'settings/office') {
    if (request.method() === 'PATCH') {
      requests.push({action:'admit',body});
      settings.admitted_workspaces = body.admitted_workspaces;
    }
    return respond(settings);
  }
  if (dest === 'agents/desktop/capabilities') {
    const all = new URL(request.url()).searchParams.get('all') === 'true';
    const options = catalog().filter(p => p.admitted).map(p => ({...p,
      ref:p.workspace_ref, kind:'workspace', app:'workspace', whole:true, target:p.host + '/' + p.alias,
      actions:p.actions.map(name => ({id:p.alias + '-' + name,name}))})).concat(instances);
    return respond(options.filter(row => all || agent.allowed_selection.some(i=>i.ref === row.ref)));
  }
  if (dest.endsWith('/tools/preview')) errors.push('unexpected tool preview: ' + dest);
  if (dest === 'agents/desktop/tools') {
    assert.equal(request.method(), 'GET');
    assert.equal(new URL(request.url()).search, '');
    const active = agent.effective_default_selection ?? agent.default_selection;
    return respond(catalog().filter(p => active.some(item => item.ref === p.workspace_ref))
      .flatMap(p => ['read_file', 'list_files'].map(id => ({
        id, source:'oi', target:p.host + '/' + p.alias, binding:{workspace:p},
      }))));
  }
  if (dest === 'catalog/toolsets') return respond([{id:'loom.daily', source:'builtin', members:['read_note']}]);
  if (dest === 'catalog/tools') return respond([{id:'read_note', source:'builtin', description:'读取会话笔记'}]);
  if (dest === 'sessions' && request.method() === 'POST') {
    requests.push({action:'create_session',body});
    session = {...body,owner:'qa',revision:1};
    return respond(session);
  }
  if (dest === 'sessions') return respond(session ? [session] : []);
  if (dest.startsWith('sessions/') && request.method() === 'PATCH')
    errors.push('unexpected Session write: ' + dest);
  if (session && dest === 'sessions/' + session.id) return respond(session);
  return respond([]);
}

async function test(p) {
  const dialog = p.locator('#desk-dialog');
  const button = (text, area=p) => area.getByRole('button',{name:text,exact:true});
  const field = name => dialog.locator('[name="' + name + '"]');
  const card = p.locator('[data-workspace=beta]');
  const capture = async name => {
    if (process.env.LOOM_WORKBENCH_SCREENSHOTS)
      await p.screenshot({animations:'disabled',path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name + '.png')});
  };
  await p.route('**/*',serve);
  await p.goto(base + '/webui/#view=workspaces');
  await button('新建工作区').click();
  await field('name').fill('Loom OI');
  await field('alias').fill('oi');
  await field('directory').fill('oi');
  await dialog.getByLabel(/filesystem/).check();
  await dialog.getByLabel(/shell/).check();
  await assertFitsHorizontally(p, '#desk-dialog', '#desk-form');
  await assertCenteredRow(p, '#desk-dialog .desk-dialog-head', ['h2', 'button']);
  await capture('create-project');
  await button('创建',dialog).click();
  await dialog.getByText(/回执超时/).waitFor();
  await button('创建',dialog).click();
  await card.waitFor();
  await capture('projects');
  const writes = requests.filter(r => r.action === 'create_workspace');
  assert.equal(writes.length,2);
  assert.ok(writes[0].body._request_id);
  assert.deepEqual(writes[0].body,writes[1].body);
  assert.deepEqual(writes[1].body.apps,['filesystem','shell']);
  await button('接入工作区',card).click();
  await button('接入工作区',card).waitFor({state:'detached'});
  assert.deepEqual(requests.find(r=>r.action === 'admit').body, {
    expected_revision:'r3',admitted_workspaces:['alpha','beta'],
  });
  await button('编辑',card).click();
  await dialog.getByLabel(/skills/).check();
  await button('保存',dialog).click();
  await card.getByText(/skills/).waitFor();
  assert.deepEqual(requests.find(r => r.action === 'update_workspace').body.changes,
    {apps:['filesystem','shell','skills']});
  assert.equal(requests.find(r => r.action === 'update_workspace').body.revision,'r2');
  await button('停止',card).click();
  await button('停止工作区',dialog).click();
  await button('启动',card).click();
  await button('停止',card).waitFor();

  await p.locator('#desk-nav [data-section=agents]').click();
  await p.locator('button.desk-row').filter({hasText:'工作助手'}).click();
  const permission = key => dialog.locator('.cap-row[data-ref="' + key + '"] > .cap-line');
  const box = (key,col='allow') => permission(key).locator('input[data-col=' + col + ']');
  await button('基础能力').click();
  const basics = dialog.locator('#as-panel-basics');
  await basics.getByLabel('读取会话笔记').waitFor();
  assert.equal(await basics.locator('input:checked').count(),14);
  assert.equal(await basics.locator('input[value^="remote_agent."]').count(),7);
  assert.equal(await basics.getByLabel('交办任务').isChecked(),false);
  await basics.getByLabel('读取会话笔记').uncheck();
  assert.equal(requests.some(r=>r.action==='read-access'),false);
  await capture('basic-capabilities');
  await dialog.getByRole('tab',{name:'行为规则'}).click();
  const records = dialog.locator('#as-panel-access');
  await records.getByText('4 项待处理 · 1 条行为 · 5 个工具').waitFor();
  await records.getByText(/行为由模型.*工具由系统/).waitFor();
  const row = name => records.getByRole('article').filter({hasText:name});
  const control = (tool,action) => button(action,row(tool));
  const active = async (tool,action) =>
    row(tool).getByRole('button',{name:action,exact:true,pressed:true}).waitFor();
  await active('take','放行');
  await active('plugins.install','禁止');
  await active('remote_agent.apply','待询问');
  assert.ok(await row('remote_agent.apply').getByText(/仅影响对其他 Agent/).isVisible());
  assert.equal(await records.getByText('其他申请').count(),0);
  assert.equal(await records.getByText('other_permission').count(),0);
  await row('read_board').locator('summary').click();
  assert.ok(await records.getByText('来源 · WeChat').isVisible());
  assert.ok(await records.getByText('实例 · notes').isVisible());
  await capture('behavior-rules');
  const filter = records.getByLabel('筛选规则状态');
  const kind = records.getByLabel('筛选规则类型');
  await kind.selectOption('tool');
  assert.equal(await records.getByRole('article').count(),6);
  assert.equal(await button('删除',records).count(),0);
  await kind.selectOption('behavior');
  await filter.selectOption('pending');
  assert.equal(await records.getByRole('article').count(),1);
  await active('吃苹果','待询问');
  assert.equal(await control('吃苹果','删除').count(),0);
  const originalViewport = p.viewportSize();
  await p.setViewportSize({width:375,height:780});
  await assertFitsHorizontally(p,'#desk-form','.as-nav','.as-access','.as-grant','.as-states');
  await capture('behavior-rules-mobile');
  await p.setViewportSize({width:320,height:640});
  await assertFitsHorizontally(p,'#desk-form','.as-nav','.as-access','.as-grant','.as-states');
  await control('吃苹果','拒绝本次').click();
  await records.getByText('3 项待处理 · 1 条行为 · 5 个工具').waitFor();
  assert.equal(await row('吃苹果').count(),0);
  await kind.selectOption('');
  assert.equal(await records.getByRole('article').count(),3);
  await control('read_board','拒绝本次').click();
  await records.getByText('2 项待处理 · 1 条行为 · 5 个工具').waitFor();
  assert.equal(await row('read_board').count(),0);
  await filter.selectOption('ask');
  await active('read_board','待询问');
  assert.equal(await control('read_board','拒绝本次').count(),0);
  await filter.selectOption('');
  const search = records.getByRole('searchbox');
  await search.fill('windows');
  await search.press('Enter');
  assert.ok(await dialog.isVisible());
  assert.equal(await records.getByRole('article').count(),1);
  await control('read_board','放行').click();
  await active('read_board','放行');
  await search.fill('');
  await p.setViewportSize(originalViewport);
  await control('list_files','禁止').click();
  await active('list_files','禁止');
  assert.equal(await control('list_files','拒绝本次').count(),0);
  await control('list_files','待询问').click();
  await active('list_files','待询问');
  await control('remote_agent.apply','放行').click();
  await active('remote_agent.apply','放行');
  await control('read_file','放行').click();
  await records.getByText('0 项待处理 · 1 条行为 · 5 个工具').waitFor();
  await search.fill('苹果');
  await active('吃苹果','待询问');
  await control('吃苹果','禁止').click();
  await active('吃苹果','禁止');
  await button('添加行为',records).click();
  const text = records.getByLabel('行为描述');
  await text.fill('  ');
  await text.press('Enter');
  await records.getByText(/请填写 1 至 200 字/).waitFor();
  await text.fill('梨'.repeat(201));
  await button('添加并生效',records).click();
  assert.ok(!requests.some(r=>r.action==='add'));
  await text.fill('吃苹果');
  await text.press('Enter');
  await records.getByText(/该行为已存在/).waitFor();
  await active('吃苹果','禁止');
  assert.equal(await text.inputValue(),'吃苹果');
  await text.fill('  外出前关灯  ');
  await records.getByLabel('初始状态').selectOption('allow');
  await p.setViewportSize({width:320,height:640});
  await assertFitsHorizontally(p,'.as-add-behavior','.as-access-filters');
  await capture('add-behavior-mobile');
  await button('添加并生效',records).click();
  await active('外出前关灯','放行');
  // A newer choice in a different conversation must survive a stale edit.
  Object.assign(access.find(r=>r.id==='added'),{status:'ban',revision:2});
  await control('外出前关灯','待询问').click();
  await records.getByText(/规则已变更/).waitFor();
  await active('外出前关灯','禁止');
  await control('外出前关灯','删除').click();
  await control('外出前关灯','取消删除').click();
  assert.ok(!requests.some(r=>r.action==='remove'));
  await control('外出前关灯','删除').click();
  await control('外出前关灯','确认删除').click();
  await records.getByText('0 项待处理 · 1 条行为 · 5 个工具').waitFor();
  assert.equal(await row('外出前关灯').count(),0);
  await p.setViewportSize(originalViewport);
  const decisions = requests.filter(r=>['allow','ask','ban','deny','approve-call','add','remove'].includes(r.action));
  assert.deepEqual(decisions.map(r=>r.action),['deny','deny','allow','ban','ask','allow','approve-call','ban','add','add','ask','remove']);
  assert.deepEqual(decisions.map(r=>r.body),[{request_id:'r3',revision:1},{request_id:'r2'},{},{request_id:'r1'},{},{},
    {allow:true,arguments:toolReview.arguments},{revision:2},{description:'吃苹果',status:'ask'},
    {description:'外出前关灯',status:'allow'},{revision:1},{revision:2}]);
  assert.ok(decisions.every(r=>r.key));
  assert.equal(new Set(decisions.map(r=>r.key)).size,decisions.length);
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(requests.find(r=>r.action==='patch-agent').body,
    {expected_revision:1,basic_tools_disabled:['remote_agent.dispatch','read_note']});
  assert.equal(agent.capability_mode,'custom');
  assert.deepEqual(agent.tools,[{toolset:'other'}]);
  assert.deepEqual(agent.default_selection,[{ref:'alpha'}]);
  await button('能力模式').click();
  const mode = name => dialog.getByRole('radio',{name,exact:true});
  assert.ok(await mode('自定义').isChecked());
  await mode('标准能力').check();
  await dialog.getByText(/重置工具/).waitFor();
  await mode('全部能力').check();
  await dialog.getByText(/自动跟随账号/).waitFor();
  await dialog.getByText(/个本地工具/).waitFor();
  await capture('capability-mode');
  const desktop = p.viewportSize();
  await p.setViewportSize({width:375,height:780});
  await assertFitsHorizontally(p, '#desk-form', '#as-panel-mode', '.as-nav', '.as-mode-options');
  await capture('capability-mode-mobile');
  await p.setViewportSize(desktop);
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.equal(agent.capability_mode,'full');
  agent.effective_default_selection = [{ref:'beta'}];
  agent.allowed_selection.push({ref:'beta'});
  await button('外部能力').click();
  assert.ok(await box('beta','default').isChecked());
  assert.ok(await box('beta','default').isDisabled());
  assert.ok(!await box('alpha','default').isChecked());
  await button('切换到自定义', dialog).click();
  await dialog.locator('.cap-row[data-ref=alpha]').waitFor();
  assert.ok(await box('alpha','default').isChecked());
  await box('beta').uncheck();
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.equal(agent.capability_mode,'custom');
  delete agent.effective_default_selection;
  assert.deepEqual(agent.allowed_selection,[{ref:'alpha'}]);
  await button('外部能力').click();
  assert.ok(await box('alpha','default').isChecked());
  for (const key of ['beta','mac-a-docs','mac-a-search','mac-b-apps']) {
    await box(key).click();
    if (key !== 'mac-b-apps') await box(key,'default').click();
  }
  await button('按设备',dialog).click();
  assert.ok(await box('mac-a-docs','default').isChecked());
  assert.ok(!await box('mac-b-docs').isChecked());
  await dialog.locator('.cap-search').fill('read_file');
  const partial = dialog.locator('.cap-row[data-ref=mac-a-docs] [data-action=read_file] input[data-col=allow]');
  await partial.click();
  await partial.click();
  assert.ok(await box('mac-a-docs').evaluate(b => b.indeterminate));
  await dialog.locator('.cap-search').fill('');
  await capture('agent-workspaces');
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  const projectsSelected = [{ref:'alpha'},{ref:'beta'}];
  assert.deepEqual(agent.allowed_selection,[...projectsSelected,
    {ref:'mac-a-docs',actions:['docs-list_files','docs-read_file']},{ref:'mac-a-search'},{ref:'mac-b-apps'}]);
  assert.deepEqual(agent.default_selection,[...projectsSelected,
    {ref:'mac-a-docs',actions:['docs-list_files']},{ref:'mac-a-search'}]);
  assert.deepEqual(agent.grants.toolsets,['other']);
  assert.deepEqual(agent.tools.map(t=>t.toolset),['other']);

  // A disappearing Host retains its original reference. Its replacement
  // doesn't inherit the old grant, even if app and action names match.
  const original = instances.shift();
  instances.push(app('mac-c','docs'));
  await button('外部能力').click();
  assert.ok(await box('mac-a-docs').evaluate(b => b.indeterminate));
  assert.ok(!await box('mac-c-docs').isChecked());
  await box('mac-a-docs').click();
  assert.equal(await permission('mac-a-docs').count(),0);
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.default_selection,[...projectsSelected,{ref:'mac-a-search'}]);
  instances.unshift(original);
  await button('外部能力').click();
  await box('mac-a-docs').click();
  await box('mac-a-docs','default').click();
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.grants,{toolsets:['other']});
  assert.deepEqual(agent.default_selection,[...projectsSelected,{ref:'mac-a-search'},{ref:'mac-a-docs'}]);

  await button('与 Agent 对话').click();
  const targets = p.locator('#agent-workspaces');
  const create = async () => {
    const created = p.waitForResponse(r => r.url().endsWith('/api/sessions') && r.request().method() === 'POST');
    await p.locator('.agent-new-session').click();
    const response = await created;
    assert.ok(response.ok());
    assert.deepEqual(response.request().postDataJSON(), {id:session.id,agent_id:agent.id});
    assert.ok(!('selection' in await response.json()));
    await p.waitForURL(url => url.hash.includes(session.id));
    await p.locator('#prompt:enabled').waitFor();
    assert.equal(await p.locator('#workspace-select, #new-session-dialog').count(),0);
  };
  await targets.filter({hasText:'mac/one、mac/oi'}).waitFor();
  await create();
  assert.equal(await targets.innerText(),'Agent 工作区 · mac/one、mac/oi');
  assert.match(await targets.getAttribute('title'),/mac \/ Loom One.*mac \/ Loom OI/);
  for (const width of [320,390,1280]) {
    await p.setViewportSize({width,height:800});
    await assertFitsHorizontally(p, '#composer', '#agent-workspaces');
    await assertCenteredRow(p, '.composer-actions', ['#attach-image', '#goal-toggle', '#send']);
    await capture('chat-targets-' + width);
  }
  const first = session.id;
  await create();
  assert.notEqual(session.id, first);
  await p.locator('#session-list .session-button:not(.native-entry)').last().click();
  await p.waitForURL(url => url.hash.includes(first));
  await targets.filter({hasText:'mac/one、mac/oi'}).waitFor();

  // Change the Agent's scope in place, without switching the active Session.
  await p.setViewportSize({width:1280,height:940});
  const draft = '本会话的草稿';
  await p.locator('#prompt').fill(draft);
  await button('Agent 设置 · 工作助手').click();
  const tab = name => dialog.getByRole('tab',{name,exact:true});
  await tab('工具管理').click();
  await dialog.getByLabel('工具集 · loom.daily').check();
  await tab('外部能力').click();
  await box('beta').uncheck();
  await box('mac-a-search').uncheck();
  assert.ok(await box('mac-a-search','default').isDisabled());
  await dialog.locator('.cap-guide').first().scrollIntoViewIfNeeded();
  await capture('agent-scope');
  await button('保存', dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.default_selection,[{ref:'alpha'},{ref:'mac-a-docs'}]);
  assert.deepEqual(agent.allowed_selection,[{ref:'alpha'},{ref:'mac-b-apps'},{ref:'mac-a-docs'}]);
  assert.deepEqual(agent.grants.toolsets,['other']);
  assert.deepEqual(agent.tools.map(t=>t.toolset),['other','loom.daily']);
  assert.ok(p.url().includes(first));
  assert.equal(await p.locator('#prompt').inputValue(),draft);
  await targets.filter({hasText:/mac\/one$/}).waitFor();
  // Switching conversations always reads the updated Agent directory.
  await p.locator('#session-list .session-button:not(.native-entry)').first().click();
  await p.waitForURL(url => url.hash.includes(session.id));
  assert.equal(await targets.innerText(), 'Agent 工作区 · mac/one');
  // An unavailable project does not prevent creating or editing a Session.
  projects[0].status = 'stopped';
  await create();
  await targets.waitFor({state:'hidden'});
  await p.setViewportSize({width:390,height:800});
  await p.locator('#thread-avatar-button').click();
  await tab('外部能力').click();
  await dialog.locator('.cap-stale[data-ref=alpha]').waitFor();
  assert.ok(await box('alpha','default').isChecked());
  assert.match(await dialog.locator('.cap-guide').first().innerText(),/已有和新建的会话、事项/);
  assert.ok(await dialog.evaluate(d => d.scrollWidth <= d.clientWidth));
  await capture('agent-scope-mobile');
  await p.keyboard.press('Escape');
  await dialog.waitFor({state:'hidden'});
  projects[0].status = 'ready';
  await p.setViewportSize({width:1280,height:800});

  await p.goto(base + '/webui/#view=workspaces');
  await button('删除', card).click();
  await dialog.getByText(/文件会保留/).waitFor();
  await button('删除工作区',dialog).click();
  await card.waitFor({state:'detached'});
  assert.deepEqual(projects,[initial]);
  await testDeviceInvitation(p, capture);
  assert.deepEqual(errors,[]);
}

async function testDeviceInvitation(p, capture) {
  const original = structuredClone(session), previous = structuredClone(agent);
  const files = {...app('qa','docs'), whole:false, actions:[{id:'read',name:'read_file'}]};
  const inherited = [files, app('qa','search')];
  const defaults = [{ref:files.ref, actions:['read']}];
  const target = {id:'assistant', owner:'qa', name:'随行助手', revision:1, default_selection:defaults};
  const foreign = {id:'foreign',owner:'someone-else',name:'其他账号'};
  const patches = [];
  const host = 'host-0123456789abcdef0123456789ab6965';
  const remote = {...ref('project-win'), host, name:'云端开发', alias:'deskone', kind:'workspace', ref:'project-win', target:'win/deskone', actions:[{id:'read',name:'read_file'}], ready:true, whole:true};
  const command = 'Write-Output "test only"';
  const path = '**/api/oi/device-invitations';
  let mode = 'active', ready = true, polls = 0, agents = [];
  await p.route('**/api/agents', r => r.fulfill({json:agents}));
  await p.route('**/api/agents/assistant', r => {
    if (r.request().method() === 'PATCH') {
      const body = r.request().postDataJSON();
      patches.push(body);
      if (patches.length === 1) target.revision++; // Another operator edited this Agent.
      if (body.expected_revision !== target.revision)
        return r.fulfill({status:409,json:{error:'revision mismatch'}});
      if (body.allowed_selection) target.allowed_selection = body.allowed_selection;
      if (body.default_selection) target.default_selection = body.default_selection;
      target.revision++;
    }
    return r.fulfill({json:target});
  });
  await p.route('**/api/agents/assistant/capabilities', r => {
    const grant = target.allowed_selection?.find(item => item.ref === remote.ref);
    return r.fulfill({json:grant ? [...inherited, {...remote,whole:!grant.actions}] : inherited});
  });
  await p.route('**/api/workspace-managers', r => {
    const managers = [{...manager, projects:catalog()}];
    if (ready) managers.push({instance:'office',host,ready:false,instance_ref:null,actions:[],projects:[remote]});
    return r.fulfill({json:managers});
  });
  await p.route(path, r => {
    assert.equal(r.request().method(),'POST');
    assert.deepEqual(r.request().postDataJSON(),{});
    if (mode === 'offline') return r.fulfill({status:503, json:{error:'未配置设备接入服务'}});
    const expires_at = new Date(Date.now() + (mode === 'expired' ? -1000 : 60000)).toISOString();
    return r.fulfill({json:{command,host_id:host,instance_id:'office',expires_at}});
  });
  await p.route(path + '/' + host, r => {
    assert.equal(r.request().method(),'GET');
    if (!ready && ++polls === 1) return r.fulfill({status:503, json:{}});
    return r.fulfill({json:ready ? {state:'ready',workspace:remote} : {state:'waiting'}});
  });
  const add = p.locator('#device-add'), targetSelect = p.locator('#device-agent');
  await p.reload();
  await add.click();
  await p.locator('#device-status[data-state=ready]').waitFor();
  await p.locator('.device-join').getByRole('button',{name:'创建 Agent'}).waitFor();
  assert.equal(await targetSelect.count(),0);
  assert.deepEqual(patches,[]);
  agents = [agent, target, foreign];
  mode = 'offline';
  ready = false;
  await p.reload();
  await p.evaluate(() => Object.defineProperty(navigator, 'clipboard', {value:{
    writeText(value) { window.copied = value; },
  }}));
  await p.goto(base + '/webui/#agent=desktop&session=' + original.id);
  await p.locator('#prompt:enabled').waitFor();
  await p.goto(base + '/webui/#view=workspaces');
  await add.waitFor();
  assert.equal(await targetSelect.count(),0);
  await add.click();
  await p.locator('#device-status[data-state=error]').filter({hasText:'未配置设备接入服务'}).waitFor();
  mode = 'expired';
  await add.click();
  await p.locator('#device-status[data-state=expired]').waitFor();
  assert.equal(await p.locator('#device-command').count(), 0);
  mode = 'active';
  await add.click();
  await p.locator('#device-status[data-state=retrying]').waitFor();
  await p.locator('#device-status[data-state=waiting]').waitFor();
  assert.equal(await targetSelect.count(),0);
  await p.locator('.device-join').getByRole('button',{name:'关闭'}).click();
  assert.equal(await p.locator('#device-command').count(), 0);
  assert.ok(await add.isEnabled());
  await add.click();
  await p.locator('#device-status[data-state=waiting]').waitFor();
  assert.equal(await p.locator('#device-command').getAttribute('type'), 'password');
  await p.locator('#device-copy').click();
  await p.locator('#device-copy').filter({hasText:'已复制'}).waitFor();
  assert.equal(await p.evaluate(() => window.copied), command);
  assert.ok(!await p.evaluate(value =>
    [location.href,document.body.innerText,JSON.stringify(localStorage),JSON.stringify(sessionStorage)]
      .some(text => text.includes(value)), command));
  await capture('device-waiting');
  await p.setViewportSize({width:320,height:800});
  await assertFitsHorizontally(p, '#desk-panel', '#desk-content', '.device-join', '.device-command');
  await capture('device-waiting-mobile');
  await p.setViewportSize({width:1280,height:800});
  ready = true;
  const status = p.locator('#device-status[data-state=ready]');
  await status.filter({hasText:'云端开发（设备 · 6965）'}).waitFor();
  assert.ok((await status.getAttribute('title')).includes(host));
  const device = p.locator('.ws-host').filter({hasText:'设备 · 6965'});
  await device.locator('.oi-state.ready').filter({hasText:'已就绪'}).waitFor();
  assert.doesNotMatch(await device.innerText(), /离线|host-[\da-f]{32}/);
  assert.match(await device.innerText(), /仅执行/);
  assert.equal(await device.getByRole('button',{name:'新建工作区'}).count(),0);
  assert.equal(await p.locator('#device-command').count(), 0);
  assert.deepEqual(session, original);
  assert.deepEqual(agent, previous);
  assert.deepEqual(patches,[]);
  assert.deepEqual(await targetSelect.locator('option').evaluateAll(options => options.map(o => o.value)),[agent.id,target.id]);
  await targetSelect.selectOption(target.id);
  await p.setViewportSize({width:320,height:800});
  await assertFitsHorizontally(p,'#desk-panel','#desk-content','.device-join','.device-agent');
  await p.setViewportSize({width:1280,height:800});
  await capture('device-ready');
  const start = p.locator('#device-new-session');
  const create = async () => {
    const created = p.waitForResponse(r => r.url().endsWith('/api/sessions') && r.request().method() === 'POST');
    await start.click();
    const body = (await created).request().postDataJSON();
    assert.deepEqual(body,{id:session.id,agent_id:target.id});
    await p.waitForURL(url => url.hash.includes(body.id));
    await p.locator('#prompt:enabled').waitFor();
  };
  assert.match(await status.innerText(), /已有和新建的会话、事项/);
  await start.click();
  await p.locator('#device-status[data-state=error]').filter({hasText:'Agent 已在别处更新'}).waitFor();
  assert.deepEqual(session, original);
  await create();
  const allowed_selection = [...defaults,{ref:'qa-search'},{ref:remote.ref}];
  const default_selection = [...defaults,{ref:remote.ref}];
  assert.deepEqual(patches,[{expected_revision:1,allowed_selection,default_selection},
    {expected_revision:2,allowed_selection,default_selection}]);
  assert.deepEqual(target.default_selection,default_selection);
  assert.deepEqual(agent,previous);
  await capture('device-session');

  // Activating an existing partial grant must preserve the action limit.
  const partial = {ref:remote.ref, actions:['read']};
  target.allowed_selection = [...defaults, {ref:'qa-search'}, partial];
  target.default_selection = defaults;
  await p.goto(base + '/webui/#view=workspaces');
  await add.click();
  await status.waitFor();
  await targetSelect.selectOption(target.id);
  await create();
  assert.equal(patches.length,3);
  assert.deepEqual(patches.at(-1),{expected_revision:3,default_selection:[...defaults,partial]});
  assert.deepEqual(target.allowed_selection.at(-1),partial);
  // A full Agent can explicitly enable shared workspaces without persisting
  // unrelated dynamically granted projects.
  target.capability_mode = 'full';
  target.effective_default_selection = [...defaults, {ref:'qa-search'}];
  delete target.allowed_selection;
  target.default_selection = defaults;
  await p.goto(base + '/webui/#view=workspaces');
  await add.click();
  await status.waitFor();
  await targetSelect.selectOption(target.id);
  await create();
  assert.deepEqual(patches.at(-1),{expected_revision:4,default_selection});
  assert.equal(target.allowed_selection,undefined);
  console.log('PASS account device invitation without Agent, expiry, revision conflict and scoped Agent grants');
}
(async () => {
  const browser = await chromium.launch({executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const page = await browser.newPage({viewport:{width:1280,height:880}});
    page.setDefaultTimeout(5000);
    page.on('pageerror',e => errors.push(e.message));
    await test(page);
    console.log('PASS workspace lifecycle, idempotent retry, Agent policy, Host restrictions, shared Agent tools and workspace targets across Sessions');
  } finally { await browser.close(); }
})().catch(e=>{console.error(e,errors);process.exitCode=1;});
