'use strict';
// Exercise the bundled WebUI against an isolated, mutable two-project OI catalog.
// Run with node tests/workspace_browser.cjs. Uses the same Playwright env as workbench_e2e.py.
const assert = require('node:assert/strict');
const path = require('node:path');
const { chromium } = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const assets = path.join(__dirname, '../src/catalog/bundled/webui');
const base = 'http://127.0.0.1:7360';
const actions = ['list_workspaces','get_workspace','list_available_apps','create_workspace',
  'update_workspace','start_workspace','stop_workspace','delete_workspace'];
const services = ['docs','search','manager'].map(service => ({id:'office.' + service,
  instance:'office',service,kind:service === 'manager' ? 'manager' : 'ordinary',source:'oi',ready:true,
  hosts:['mac-a','mac-b']}));
const ref = workspace_ref => ({instance:'office',workspace_ref});
const initial = {workspace_id:'alpha',name:'Loom One',environment:'code',directory:'one',
  apps:['filesystem'],alias:'one',status:'ready',revision:'r1'};
const agent = {owner:'qa',name:'工作助手',id:'desktop',revision:1,
  grants:{toolsets:['other'],service_hosts:{'other.hidden':['offline']}},
  tools:[{toolset:'other'}],default_workspace:ref('old-alpha'),default_services:[]};
const settings = {auto_workspaces:false,revision:'r3',admitted_workspaces:['alpha']};
const manager = {instance:'office',service:'manager',host:'mac',ready:true,actions};
let projects = [initial], session, lastPreview;
const requests = [], errors = [];
function catalog() {
  return projects.filter(p => p.status === 'ready').map(p => ({
    ...ref(p.workspace_id), ...p, host:'mac', ready:true,service:'project-' + p.alias,
    legacy_workspace_ref:p.workspace_id === 'alpha' ? 'old-alpha' : undefined,
    admitted:settings.admitted_workspaces.includes(p.workspace_id),
    actions:['read_file'],sessions:session ? [session] : [],
  }));
}
async function serve(route) {
  const request = route.request(), pathname = new URL(request.url()).pathname;
  if (pathname.startsWith('/webui/')) {
    const file = pathname === '/webui/' ? 'index.html' : path.basename(pathname);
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
    if (request.method() === 'PATCH') Object.assign(agent, body);
    return respond(agent);
  }
  if (dest === 'settings/office') {
    if (request.method() === 'PATCH') {
      requests.push({action:'admit',body});
      settings.admitted_workspaces = body.admitted_workspaces;
    }
    return respond(settings);
  }
  if (dest === 'agents/desktop/workspaces') return respond(catalog().filter(p => p.admitted));
  if (dest === 'agents/desktop/oi-services') return respond(services.filter(s => agent.grants.toolsets.includes(s.id)));
  if (dest === 'agents/desktop/tools/preview') {lastPreview = body;return respond([]);}
  if (dest === 'catalog/toolsets') return respond(services);
  if (dest === 'sessions' && request.method() === 'POST') {
    session = {...body,owner:'qa'};
    return respond(session);
  }
  if (dest === 'sessions') return respond(session ? [session] : []);
  if (session && dest === 'sessions/' + session.id) {
    if (request.method() === 'PATCH') {
      requests.push({action:'patch_session',body});
      Object.assign(session,body);
    }
    return respond(session);
  }
  return respond([]);
}

async function test(p) {
  const dialog = p.locator('#desk-dialog');
  const button = (text, area=p) => area.getByRole('button',{name:text,exact:true});
  const field = name => dialog.locator('[name="' + name + '"]');
  const card = p.locator('[data-workspace=beta]');
  const capture = async name => {
    if (process.env.LOOM_WORKBENCH_SCREENSHOTS)
      await p.screenshot({path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name + '.png')});
  };
  await p.route('**/*',serve);
  await p.goto(base + '/webui/#view=workspaces');
  await button('新建工作区').click();
  await field('name').fill('Loom OI');
  await field('alias').fill('oi');
  await field('directory').fill('oi');
  await dialog.getByLabel(/filesystem/).check();
  await dialog.getByLabel(/shell/).check();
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
  await button('工作区与服务').click();
  await field('workspace_policy').selectOption('selected');
  const permission = text => dialog.locator('.ws-permission').filter({hasText:text});
  assert.ok(await permission('mac / Loom One').getByLabel('默认').isChecked());
  assert.equal(await permission('old-alpha').count(),0);
  for (const text of ['mac / Loom One','mac / Loom OI','docs','search','manager']) {
    const row = permission(text);
    await row.getByLabel('允许').check();
    if (text !== 'manager') await row.getByLabel('默认').check();
    else assert.equal(await row.getByLabel('默认').count(),0);
  }
  const scope = service => dialog.locator('.ws-host-filter[data-service="office.' + service + '"]');
  assert.equal(await scope('manager').count(),0);
  const docs = scope('docs');
  await docs.locator('summary').click();
  await docs.getByLabel(/所有主机/).uncheck();
  await docs.getByLabel('mac-b').uncheck();
  await capture('agent-workspaces');
  await button('保存', dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.allowed_workspaces,[ref('alpha'),ref('beta')]);
  assert.deepEqual(agent.default_workspaces,agent.allowed_workspaces);
  assert.deepEqual(agent.default_services,['office.docs','office.search']);
  assert.deepEqual(agent.grants.toolsets,['other','office.docs','office.search','office.manager']);
  assert.deepEqual(agent.tools.map(t=>t.toolset),agent.grants.toolsets);
  assert.deepEqual(agent.grants.service_hosts,{'other.hidden':['offline'],'office.docs':['mac-a']});

  // Disappearing Hosts retain their grants. A new Host never inherits a
  // previous allowlist. Explicit [] and removing the restriction differ.
  services[0].hosts = ['mac-b','mac-c'];
  await button('工作区与服务').click();
  await docs.locator('summary').click();
  assert.ok(await docs.getByLabel('mac-a（未列出）').isChecked());
  assert.ok(!await docs.getByLabel('mac-c').isChecked());
  await docs.getByLabel('mac-a（未列出）').uncheck();
  assert.ok(await permission('docs').getByLabel('默认').isDisabled());
  await button('保存',dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.grants.service_hosts,{'other.hidden':['offline'],'office.docs':[]});
  assert.deepEqual(agent.default_services,['office.search']);
  await button('工作区与服务').click();
  await docs.locator('summary').click();
  await docs.getByLabel(/所有主机/).check();
  await permission('docs').getByLabel('默认').check();
  await button('保存', dialog).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(agent.grants.service_hosts,{'other.hidden':['offline']});
  assert.deepEqual(agent.grants.toolsets,['other','office.docs','office.search','office.manager']);

  await button('与 Agent 对话').click();
  await p.locator('.agent-new-session').click();
  const choices = p.locator('#new-session-dialog');
  await p.locator('#new-session-create:enabled').waitFor();
  assert.equal(await choices.locator('input:checked').count(),4);
  assert.ok(!await choices.getByLabel(/manager/).isChecked());
  await button('全部清空', choices).click();
  assert.equal(await choices.locator('input:checked').count(),0);
  await button('恢复 Agent 默认', choices).click();
  await choices.getByLabel(/manager/).check();
  await p.setViewportSize({width:390,height:800});
  await capture('session-resources');
  assert.ok(await choices.evaluate(d => d.scrollWidth <= d.clientWidth));
  const created = p.waitForResponse(r => r.url().endsWith('/api/sessions') && r.request().method() === 'POST');
  await button('创建',choices).click();
  await created;
  await p.waitForURL(url => url.hash.includes(session.id));
  await p.locator('#prompt:enabled').waitFor();
  assert.deepEqual(session.workspaces,agent.allowed_workspaces);
  assert.deepEqual(session.services,['office.docs','office.search','office.manager']);
  // A temporarily offline, already selected workspace doesn't prevent the
  // user from revoking management independently of the workspace selection.
  projects[1].status = 'stopped';
  await p.locator('#sidebar-toggle').click();
  await p.locator('#workspace-select').click();
  await choices.locator('.ws-unavailable input:checked').waitFor();
  await choices.getByLabel(/manager/).uncheck();
  const changed = p.waitForResponse(r => r.url().endsWith('/sessions/' + session.id) && r.request().method() === 'PATCH');
  await button('保存',choices).click();
  await changed;
  assert.deepEqual(requests.find(r => r.action === 'patch_session').body,{services:agent.default_services});
  assert.deepEqual(session.workspaces,agent.allowed_workspaces);
  projects[1].status = 'ready';
  await p.locator('#sidebar-toggle').click();
  await p.locator('#workspace-select').click();
  await choices.getByLabel(/Loom One/).uncheck();
  await choices.getByLabel(/Loom OI/).uncheck();
  const preview = p.waitForResponse(r => r.url().endsWith('/tools/preview') && r.request().postDataJSON().session_id === session.id);
  await button('保存',choices).click();
  await preview;
  assert.deepEqual(requests.filter(r => r.action === 'patch_session').at(-1).body,{workspaces:[]});
  assert.deepEqual(session.workspaces,[]);
  assert.deepEqual(session.services,agent.default_services);
  assert.deepEqual(lastPreview,{session_id:session.id});

  await p.goto(base + '/webui/#view=workspaces');
  await button('删除', card).click();
  await dialog.getByText(/文件会保留/).waitFor();
  await button('删除工作区',dialog).click();
  await card.waitFor({state:'detached'});
  assert.deepEqual(projects,[initial]);
  assert.deepEqual(errors,[]);
}
(async () => {
  const browser = await chromium.launch({executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const page = await browser.newPage({viewport:{width:1280,height:880}});
    page.setDefaultTimeout(5000);
    page.on('pageerror',e => errors.push(e.message));
    await test(page);
    console.log('PASS workspace lifecycle, idempotent retry, Agent policy, Host restrictions, multi-select defaults and explicit Session changes');
  } finally { await browser.close(); }
})().catch(e=>{console.error(e,errors);process.exitCode=1;});
