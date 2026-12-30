'use strict';
// Exercise the bundled operator UI against a mutable OIC-shaped catalog.
// Same Playwright setup as workspace_browser.cjs. No live device or site credentials.
const assert = require('node:assert/strict');
const path = require('node:path');
const {chromium} = require(process.env.LOOM_PLAYWRIGHT_MODULE || 'playwright');
const {assertFitsHorizontally} = require('./browser_layout.cjs');
const assets = path.join(__dirname, '../src/catalog/bundled/webui');
const base = 'http://127.0.0.1:7360/webui/';
const agents = [{id:'desk',owner:'qa',name:'小风风'}, {id:'other',owner:'qa',name:'开发助手'}];
const originalGrants = {tools:['clock'],device_apps:{offline:{publisher:'test-lab',packages:['Clock']}}};
let agent = {...agents[0],revision:'r1',grants:originalGrants};
const patches = [];
const actions = ['search_packages','list_apps','list_instances','get_host','plan_install','install_app',
  'upgrade_app','uninstall_app','start_instance','stop_instance','remove_instance'];
const device = {host:'windows',channel:'windows',name:'Polaris-B Windows',online:true,managed:true,
  platform:'windows',arch:'amd64',actions};
const devices = [device,{...device,host:'desktop',channel:'desktop',name:'书房电脑',managed:false,
  actions:[],enable_command:'oic local approval'},
  {...device,host:'offline',channel:'offline',name:'笔记本',online:false,managed:false,actions:[]}];
const app = (name, version='2026.1223.1001', extra={}) => ({
  kind:'app',name,version,platform:'windows',arch:'amd64',publisher:'polaris-b',publisher_allowed:true,size_bytes:1048576,
  sha256:(version.endsWith('.9') ? 'a' : 'b').repeat(64),...extra,
});
const catalog = [
  app('workspace',undefined,{kind:'bundle'}),app('workspace'),app('browser'),app('shell'),
  app('code-mode','2026.1223.9'),app('registry'),app('filesystem'),app('computer-use'),
  app('skills'),app('sql-use'),app('loom-oi'),app('file-store'),app('loom-chat'),
  app('ignored',undefined,{arch:'arm64'}),app('disabled',undefined,{deprecated:true}),
  app('another',undefined,{platform:'linux'}),app('unknown',undefined,{publisher:'<b>markup</b>',publisher_allowed:false}),
  app('code-mode','2026.1223.10'),app('code-mode','2026.1223.11',{deprecated:true}),
];
const bundles = [], apps = [{name:'registry',version:'2026.1215.1',manageable:false}];
let instances = [], listed = devices, corruptPreview = false, admin = true, onRead;
const requests = [], errors = [];
let plan, busy = false, approval;
const nextRelease = {version:'2026.1223.1002',sha256:'c'.repeat(64)};
const updateCall = {id:'device-approval',agent_id:'desk',status:'awaiting_approval',tool_id:'device_apps',
  arguments:{operation:'rollback',plan_id:'p-123',restart:true},
  update_review:{operation:'rollback',host:'windows',app:'bundle:workspace',publisher:'polaris-b',needs_admin:true,
    requires_stop:['workspace-manager'],from:nextRelease,to:{version:'2026.1223.1001',sha256:'b'.repeat(64)}}};
async function serve(route) {
  const request = route.request(), url = new URL(request.url());
  if (url.origin !== 'http://127.0.0.1:7360') return route.abort();
  if (url.pathname.startsWith('/webui/')) {
    const file = url.pathname.slice('/webui/'.length) || 'index.html';
    if (!/^(?:fonts\/)?[\w-][\w.-]*$/.test(file)) return route.fulfill({status:404});
    return route.fulfill({path:path.join(assets,file)});
  }
  const dest = url.pathname.slice('/api/'.length);
  const body = request.postDataJSON();
  const send = json => route.fulfill({json});
  if (dest === 'webui/session') return send({session:'qa'});
  if (dest === 'identity') return send({owner:'qa',admin});
  if (dest === 'openapi.json') return send({paths:{}});
  if (dest === 'agents') return send([agent,agents[1]]);
  if (dest === 'tool-calls/device-approval') return send({...updateCall,status:approval ? 'accepted' : 'awaiting_approval'});
  if (dest === 'tool-calls/device-approval/approval') {approval = body; return send({});}
  if (dest === 'agents/desk') {
    if (request.method() === 'PATCH') {
      if (body.expected_revision !== agent.revision)
        return route.fulfill({status:409,json:{error:'revision changed'}});
      patches.push(body);
      agent = {...agent,grants:body.grants,revision:'r' + (patches.length + 1)};
    }
    return send(agent);
  }
  if (dest === 'agents/desk/device-apps' || dest === 'agents/other/device-apps') return send({items:listed});
  if (!dest.includes('/device-apps/')) return send([]);
  const action = dest.split('/').pop();
  requests.push({action,body,dest,method:request.method()});
  if (onRead && action === 'search_packages') await onRead();
  if (action === 'get_host') return send(device);
  if (action === 'search_packages') return send(body.cursor ?
    {items:catalog.slice(10)} : {items:catalog.slice(0,10),next_cursor:'page2'});
  if (action === 'list_apps') {
    if (body.check_updates) {
      Object.assign(bundles[0].update,{status:'available',checked_at:'2026-12-25T11:30:00Z',latest:nextRelease});
    }
    return send({apps,bundles});
  }
  if (action === 'list_instances') return send({instances:instances.map(i=>({
    ...i,agent_available:i.published && i.ready && dest.startsWith('agents/desk/'),
  }))});
  if (action === 'plan_install') {
    const [kind,publisher,name] = body.source.split('/');
    plan = {...body,version:body.version,plan_id:'p-' + requests.length,name,publisher,kind,
      packages:[{name,version:body.version,actions:['run']}],
      instances:body.instance ? [{name,package:name,exports:{instance_ref:'tool-local',actions:['run']}}] : []};
    return send({...plan,sha256:corruptPreview ? 'c'.repeat(64) : body.sha256});
  }
  if (action === 'install_app') {
    const pkg = {name:plan.name,version:plan.version,sha256:plan.sha256,manageable:true,
      registry:{publisher:plan.publisher,kind:plan.kind,package:plan.name}};
    if (plan.kind === 'bundle') {
      const packages = ['workspace','filesystem'];
      bundles.push({...pkg,name:'bundle:' + plan.name,packages});
      for (const name of packages) apps.push({...pkg,name,version:'2026.1215.1',registry:{...pkg.registry,kind:'bundle'}});
      instances.push({name:'workspace-manager',instance_id:'workspace-manager',package:'workspace',
        bundle:'workspace',ready:true,autostart:true,manageable:true});
    } else apps.push(pkg);
    if (plan.instance) instances.push({name:pkg.name,instance_id:pkg.name,package:pkg.name,
      ready:true,autostart:true,manageable:true,published:plan.grant});
    return send({installed:true,refresh:body.grant ? 'ready' : 'synced'});
  }
  if (action === 'upgrade_app') {
    const pkg = [...apps,...bundles].find(row=>row.name === body.name);
    if (body.policy) {
      pkg.update.policy = body.policy;
      return send({name:pkg.name,update:pkg.update});
    }
    const requires_stop = [pkg.packages ? 'workspace-manager' : pkg.name];
    if (!body.dry_run) {
      if (pkg.update) {
        const rollback = body.sha256 === pkg.update.previous?.sha256;
        pkg.update = {...pkg.update,status:rollback ? 'unchecked' : 'current',
          reason:rollback ? 'rollback_held' : undefined,latest:rollback ? null : pkg.update.latest,
          previous:{version:pkg.version,sha256:pkg.sha256}};
      }
      Object.assign(pkg,{version:body.version,sha256:body.sha256});
    }
    return send({...body,packages:[{...pkg,version:body.version}],requires_stop,
      recovery:pkg.update?.reason==='rollback_held' && !body.dry_run ? {status:'pending',pending:['worker-1']} : undefined,
      busy:busy ? requires_stop : [],restarted:!body.dry_run ? requires_stop : []});
  }
  if (action === 'uninstall_app') {
    const list = body.name.startsWith('bundle:') ? bundles : apps;
    const [removed] = list.splice(list.findIndex(row=>row.name===body.name),1);
    return send({uninstalled:body.name,retained_packages:removed.packages});
  }
  if (action === 'remove_instance') instances = [];
  if (action === 'start_instance' || action === 'stop_instance')
    instances[0].ready = instances[0].autostart = action === 'start_instance';
  return send(action === 'start_instance' && dest.startsWith('agents/other/') ? {refresh:'available'} : {});
}

async function test(page) {
  const dialog = page.locator('#desk-dialog');
  const card = pkg => page.locator('article[data-package="' + pkg + '"]');
  const click = (scope,name) => scope.getByRole('button',{name,exact:true}).click();
  const navigate = name => page.locator('#desk-nav [data-section=' + name + ']').click();
  const submit = async name => {await click(dialog,name);await dialog.waitFor({state:'hidden'});};
  const screenshot = async name => {
    if (process.env.LOOM_WORKBENCH_SCREENSHOTS)
      await page.screenshot({animations:'disabled',path:path.join(process.env.LOOM_WORKBENCH_SCREENSHOTS,name + '.png')});
  };
  const target = page.locator('.da-panel').getByLabel('目标设备',{exact:true});
  const scope = page.locator('.da-panel').getByLabel('授权对象',{exact:true});
  const access = page.locator('.da-install');
  await page.route('**/*',serve);
  await page.goto(base + '#view=workspaces');
  await page.locator('#desk-panel:not([hidden])').waitFor();
  assert.deepEqual(requests,[]);
  await navigate('discover');
  await card('code-mode').waitFor();
  assert.equal(await access.count(),0);
  assert.deepEqual(await card('code-mode').locator('select option').evaluateAll(options=>options.map(o=>o.value)),['2026.1223.10','2026.1223.9']);
  assert.equal(await card('unknown').locator('b').count(),0);
  assert.match(await card('unknown').innerText(), /发布者未获本机授权/);
  assert.equal(await card('unknown').getByRole('button',{name:'安装'}).count(),0);
  for (const hidden of ['ignored','disabled','another']) assert.equal(await card(hidden).count(),0);
  await screenshot('discover');
  await page.setViewportSize({width:375,height:810});
  await assertFitsHorizontally(page,'#desk-panel','.da-panel','.da-grid','.da-toolbar','.da-filters');
  await screenshot('discover-mobile');
  await page.setViewportSize({width:1350,height:890});
  await target.selectOption('desktop');
  await page.getByText('在这台设备上允许应用管理').waitFor();
  assert.equal(await page.getByLabel('本机授权命令').inputValue(),'oic local approval');
  await target.selectOption('offline');
  await page.getByText('设备离线',{exact:true}).waitFor();
  await scope.selectOption('other');
  await page.getByText('设备离线',{exact:true}).waitFor();
  assert.equal(await target.inputValue(),'offline');
  assert.equal(await target.locator('option').count(),devices.length);
  await target.selectOption('windows');
  await card('code-mode').waitFor();
  listed = [];
  await scope.selectOption('desk');
  await page.getByText('还没有接入的设备').waitFor();
  listed = devices;
  // Changing the scope must invalidate in-flight reads even for a slow host.
  let resume;
  const delayed = new Promise(resolve => {resume = resolve;});
  const blocked = new Promise(resolve => {onRead = async () => {resolve(); await delayed;};});
  await scope.selectOption('other');
  await blocked;
  await scope.selectOption('desk');
  await target.selectOption('offline');
  await page.getByText('设备离线',{exact:true}).waitFor();
  onRead = null;
  resume();
  await target.selectOption('windows');
  await card('code-mode').waitFor();
  corruptPreview=true;
  await click(card('browser'),'安装');
  await dialog.getByText('计划与所选版本或摘要不一致',{exact:false}).waitFor();
  assert.ok(await dialog.getByRole('button',{name:'确认安装'}).isDisabled());
  await click(dialog,'取消');
  corruptPreview=false;
  const search = page.getByRole('searchbox');
  await search.fill('code-mode');
  assert.equal(await page.locator('article[data-package]').count(),1);
  await card('code-mode').locator('select').selectOption('2026.1223.9');
  await click(card('code-mode'),'安装');
  await dialog.getByLabel('安装后启动实例').check();
  await dialog.getByText('创建实例 · code-mode').waitFor();
  assert.equal(plan.grant,false);
  await dialog.getByLabel('同时授权「小风风」使用下列操作').check();
  await dialog.getByText('创建实例 · code-mode').waitFor();
  assert.equal(plan.grant,true);
  assert.equal('publish' in plan,false);
  await dialog.getByText('code-mode · 发布 1 个操作').waitFor();
  await screenshot('plan');
  await submit('确认安装');
  assert.deepEqual(requests.find(r=>r.action==='install_app').body,{plan_id:plan.plan_id,grant:true});
  await page.getByText(/「小风风」已获授权/).waitFor();
  assert.equal(plan.sha256,'a'.repeat(64));
  await navigate('devices');
  await card('code-mode').waitFor();
  await card('code-mode').locator('summary').click();
  await card('code-mode').getByText(/小风风 可用/).waitFor();
  await scope.selectOption('other');
  await card('code-mode').locator('summary').click();
  assert.equal(await target.inputValue(),'windows');
  assert.doesNotMatch(await card('code-mode').innerText(),/小风风 可用|开发助手 可用/);
  await click(card('code-mode'),'停止');
  await submit('确认停止实例');
  await card('code-mode').locator('summary').click();
  await click(card('code-mode'),'启动');
  await submit('确认启动实例');
  await page.getByText(/已发布到当前账号.*开发助手.*外部能力设置/).waitFor();
  await scope.selectOption('desk');
  assert.equal(await card('registry').locator('button').count(),0);
  await target.selectOption('desktop');
  await page.getByText('在这台设备上允许应用管理').waitFor();
  assert.equal(await access.count(),0);
  await target.selectOption('windows');
  await access.locator('summary').click();
  const enable = access.getByRole('checkbox',{name:'允许 Agent 安装应用'});
  const names = access.getByLabel('免确认应用包名');
  await enable.waitFor();
  assert.equal(await enable.isChecked(),false);
  assert.match(await access.innerText(),/小风风.*Polaris-B Windows.*查找和安装.*不能升级或卸载.*不会扩大本机授权/);
  await enable.check();
  assert.deepEqual(await access.locator('select option').evaluateAll(options=>options.map(o=>o.value)),['polaris-b']);
  await page.setViewportSize({width:375,height:810});
  await assertFitsHorizontally(page,'#desk-panel','.da-panel','.da-install','.da-install-fields');
  await screenshot('agent-install-mobile');
  await page.setViewportSize({width:1350,height:890});
  for (const bad of ['*','bundle:','bundle:bundle:base','polaris-b/browser','shell，browser']) {
    await names.fill(bad);
    await click(access,'保存授权');
    await access.getByText(/不支持通配符/).waitFor();
  }
  assert.deepEqual(patches,[]);
  const saveGrant = async (text,expected) => {
    const revision = agent.revision;
    await names.fill(text);
    await click(access,'保存授权');
    await access.getByText('已保存安装授权。').waitFor();
    assert.deepEqual(patches.at(-1),{expected_revision:revision,grants:{...originalGrants,
      device_apps:{...originalGrants.device_apps,windows:{publisher:'polaris-b',packages:expected}}}});
  };
  await saveGrant('',[]);
  await saveGrant(' browser, Test-App, browser, bundle:Test-App ',['browser','Test-App','bundle:Test-App']);
  await target.selectOption('offline');
  await access.locator('summary').click();
  assert.equal(await names.inputValue(),'Clock');
  assert.ok(await names.isDisabled());
  await enable.uncheck();
  await access.getByRole('button',{name:'撤销授权'}).waitFor();
  await target.selectOption('windows');
  await access.locator('summary').click();
  assert.equal(await names.inputValue(),'browser, Test-App, bundle:Test-App');
  await screenshot('agent-install');
  // Another administrator edited the Agent. A stale form must not overwrite it.
  agent = {...agent,revision:'r-other'};
  await enable.uncheck();
  await click(access,'撤销授权');
  await access.getByText(/HTTP 409/).waitFor();
  assert.equal(patches.length,2);
  await click(access,'重新读取授权');
  await access.locator('input[type=checkbox]:checked').waitFor();
  await enable.uncheck();
  await click(access,'撤销授权');
  await access.getByText('已撤销此设备的安装授权。').waitFor();
  assert.deepEqual(patches.at(-1),{expected_revision:'r-other',grants:originalGrants});
  assert.equal(await enable.isChecked(),false);
  await access.locator('summary').click();
  await click(card('code-mode'),'升级');
  await dialog.getByText(/升级会暂停/).waitFor();
  await submit('确认升级');
  assert.deepEqual(requests.filter(r=>r.action==='upgrade_app').map(r=>r.body),[
    {name:'code-mode',version:'2026.1223.10',sha256:'b'.repeat(64),dry_run:true},
    {name:'code-mode',version:'2026.1223.10',sha256:'b'.repeat(64),restart:true},
  ]);
  await click(card('code-mode'),'卸载');
  assert.ok(await dialog.getByRole('button',{name:'确认卸载'}).isDisabled());
  await click(dialog,'取消');
  for (const action of ['停止','启动','停止','移除']) {
    await card('code-mode').locator('summary').click();
    if (action === '移除') await screenshot('devices');
    await click(card('code-mode'),action);
    await submit('确认' + action + '实例');
  }
  await click(card('code-mode'),'卸载');
  await submit('确认卸载');
  assert.equal(await card('code-mode').count(),0);
  await navigate('discover');
  await click(card('bundle:workspace'),'安装');
  await dialog.locator('input[name=root]').fill('E:/Work');
  await click(dialog,'预览安装');
  await submit('确认安装');
  assert.equal(plan.source,'bundle/polaris-b/workspace');
  assert.deepEqual(requests.filter(r=>r.action==='install_app').at(-1).body,{plan_id:plan.plan_id});
  assert.equal(plan.inputs.root,'E:/Work');
  assert.equal(plan.inputs.read_only,true);
  const wsRelease = {version:plan.version,sha256:plan.sha256};
  Object.assign(bundles[0],wsRelease,{update:{policy:'manual',status:'unchecked'}});
  catalog.push(app('workspace',nextRelease.version,{kind:'bundle',sha256:'d'.repeat(64)}));
  await navigate('devices');
  const ws = card('bundle:workspace');
  await ws.getByText('尚未检查').waitFor();
  assert.equal(await ws.getByRole('button',{name:'升级'}).count(),0);
  assert.equal(requests.filter(r=>r.action==='list_apps' && r.body.check_updates).length,0);
  await click(page.locator('.da-check'),'检查更新');
  await ws.getByText('→ ' + nextRelease.version).waitFor();
  assert.deepEqual(requests.filter(r=>r.action==='list_apps').at(-1).body,{check_updates:true});
  assert.equal(await card('filesystem').getByRole('button',{name:'升级'}).count(),0);
  const delegate = page.locator('.da-delegate');
  await delegate.locator('summary').click();
  await delegate.getByRole('checkbox',{name:'委托 Agent 升级和回滚'}).check();
  await click(delegate,'保存授权');
  await delegate.getByText(/请选择至少一项/).waitFor();
  assert.equal(await delegate.getByRole('checkbox',{name:'filesystem'}).count(),0);
  await delegate.getByRole('checkbox',{name:'workspace · Bundle'}).check();
  await page.setViewportSize({width:375,height:810});
  await assertFitsHorizontally(page,'#desk-panel','.da-panel','.da-delegate','.da-update-info','.da-check');
  await screenshot('agent-update-mobile');
  await page.setViewportSize({width:1350,height:890});
  const revision = agent.revision;
  await click(delegate,'保存授权');
  await delegate.getByText('已保存更新委托。').waitFor();
  assert.deepEqual(patches.at(-1),{expected_revision:revision,grants:{...originalGrants,
    device_updates:{windows:{publisher:'polaris-b',packages:['bundle:workspace']}}}});
  await delegate.locator('summary').click();
  await screenshot('device-updates');
  await click(ws,'更新方式 · 手动检查');
  await dialog.locator('select[name=policy]').selectOption('idle');
  await submit('保存更新方式');
  await ws.getByText('更新方式 · 空闲时自动升级').waitFor();
  assert.deepEqual(requests.filter(r=>r.action==='upgrade_app').at(-1).body,{name:'bundle:workspace',policy:'idle'});
  busy = true;
  await click(ws,'升级');
  await dialog.getByText(/仍有任务正在使用/).waitFor();
  assert.ok(await dialog.getByRole('button',{name:'确认升级'}).isDisabled());
  busy = false;
  await click(dialog,'重新预览');
  await dialog.getByText(/升级会暂停并重启 workspace-manager/).waitFor();
  // Simulate an idle update landing during confirmation. No stale write.
  const callsBefore = requests.filter(r=>r.action==='upgrade_app').length;
  Object.assign(bundles[0],{version:'2026.1223.1003',sha256:'d'.repeat(64)});
  await click(dialog,'确认升级');
  await dialog.getByText(/安装版本或更新目标已变化/).waitFor();
  assert.ok(await dialog.getByRole('button',{name:'确认升级'}).isDisabled());
  assert.equal(requests.filter(r=>r.action==='upgrade_app').length,callsBefore);
  await click(dialog,'取消');
  Object.assign(bundles[0],wsRelease);
  await click(ws,'升级');
  await submit('确认升级');
  await page.getByText(/已重启 workspace-manager/).waitFor();
  await click(ws,'回滚到 ' + wsRelease.version);
  await dialog.getByText(/回滚会暂停并重启 workspace-manager/).waitFor();
  await screenshot('device-rollback');
  await submit('确认回滚');
  await page.getByText(/部分实例或发布尚未恢复.*worker-1/).waitFor();
  await ws.getByText('已回滚，暂停此版本的自动升级').waitFor();
  assert.equal(await ws.getByRole('button',{name:/回滚到/}).count(),0);
  assert.equal(bundles[0].version,wsRelease.version);
  assert.deepEqual(requests.filter(r=>r.action==='upgrade_app' && r.body.name==='bundle:workspace' && !r.body.policy).map(r=>r.body),[
    {name:'bundle:workspace',...nextRelease,dry_run:true},{name:'bundle:workspace',...nextRelease,dry_run:true},
    {name:'bundle:workspace',...nextRelease,dry_run:true},{name:'bundle:workspace',...nextRelease,restart:true},
    {name:'bundle:workspace',...wsRelease,dry_run:true},{name:'bundle:workspace',...wsRelease,restart:true},
  ]);
  device.online = false;
  await navigate('devices');
  await page.getByText('设备离线',{exact:true}).waitFor();
  await delegate.locator('summary').click();
  await delegate.getByRole('checkbox',{name:'委托 Agent 升级和回滚'}).uncheck();
  await click(delegate,'撤销授权');
  await delegate.getByText('已撤销此设备的更新委托。').waitFor();
  assert.deepEqual(agent.grants,{...originalGrants,device_updates:{}});
  device.online = true;
  await navigate('devices');
  for (const action of ['停止','移除']) {
    await click(ws,'卸载');
    assert.ok(await dialog.getByRole('button',{name:'确认卸载'}).isDisabled());
    await dialog.getByText('workspace-manager',{exact:true}).waitFor();
    await dialog.getByText(/查看实例/).waitFor();
    await click(dialog,'取消');
    await ws.locator('summary').click();
    await click(ws,action);
    await submit('确认' + action + '实例');
  }
  await click(ws,'卸载');
  await submit('确认卸载');
  await page.getByText(/保留 workspace、filesystem/).waitFor();
  assert.equal(await card('workspace').getByRole('button',{name:'升级'}).count(),0);
  await navigate('discover');
  await card('workspace').waitFor();
  assert.equal(await card('workspace').getByRole('button',{name:'升级'}).count(),0);
  await navigate('devices');
  await click(card('workspace'),'卸载');
  await submit('确认卸载');
  assert.equal(await card('workspace').count(),0);
  await navigate('discover');
  await click(card('browser'),'安装');
  await dialog.getByLabel('安装后启动实例').check();
  const consent = dialog.getByLabel('同时授权「小风风」使用下列操作');
  await consent.check();
  await consent.uncheck();
  await submit('确认安装');
  assert.equal(plan.grant,false);
  assert.deepEqual(requests.filter(r=>r.action==='install_app').at(-1).body,{plan_id:plan.plan_id});
  assert.ok(requests.every(r => r.method === 'POST' && (r.dest === 'agents/desk/device-apps/windows/' + r.action ||
    r.dest === 'agents/other/device-apps/windows/' + r.action)));
  assert.deepEqual(requests.filter(r=>r.dest.startsWith('agents/other/') && !['get_host','list_apps','list_instances','search_packages'].includes(r.action))
    .map(r=>r.action),['stop_instance','start_instance']);
  await page.goto(base + '#view=toolcall&id=device-approval');
  await click(page,'批准回滚');
  await dialog.getByText('workspace-manager',{exact:true}).waitFor();
  await dialog.getByText(nextRelease.sha256,{exact:true}).waitFor();
  await dialog.getByText(wsRelease.sha256,{exact:true}).waitFor();
  await submit('确认批准');
  assert.deepEqual(approval,{allow:true,arguments:updateCall.arguments});
  const before = requests.length;
  admin = false;
  await page.reload();
  await page.locator('#desk-nav [data-section=overview]').waitFor({state:'attached'});
  assert.equal(await page.locator('#desk-nav [data-section=devices], #desk-nav [data-section=discover]').count(),0);
  assert.equal(requests.length,before);
  assert.deepEqual(errors,[]);
}

(async () => {
  const browser = await chromium.launch({executablePath:process.env.LOOM_BROWSER_EXECUTABLE || undefined});
  try {
    const page = await browser.newPage({viewport:{width:1350,height:890}});
    page.on('pageerror',e=>errors.push(e.message));
    page.setDefaultTimeout(5000);
    await test(page);
    console.log('PASS device switch, scoped install/update grants and revocation, Registry filtering, policy, busy preview, upgrade, rollback, approvals, instances and uninstall');
  } finally { await browser.close(); }
})().catch(e=>{console.error(e,errors);process.exitCode=1;});
