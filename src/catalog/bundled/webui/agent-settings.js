// All panels edit the same Agent revision. Panels that need a catalog load
// it on first visit and retain their controls until the dialog closes.
'use strict';
// Quick creation, management and settings must send the same numeric value.
window.LoomRoundLimit = {
  label: '每次运行的推理轮数上限',
  hint: '默认 -1 表示不限轮数。填写正整数可设置上限，留空恢复默认。宿主或目标另设的上限仍生效。',
  read(raw) {
    const text = raw.trim();
    if (!text || text === '-1') return -1;
    if (!/^[1-9]\d*$/.test(text) || !Number.isSafeInteger(Number(text)))
      throw Error('运行轮数上限请填写正整数，或填 -1 表示不限轮数。');
    return Number(text);
  },
};

window.LoomWorkModes = {
  matter: '事项模式 · 按事项跟进',
  session: '会话模式 · 按会话对话',
};

window.LoomCapabilityModes = {
  standard: ['标准能力', '可直接使用基础工具和自己接入的应用。管理其他 Agent 或使用其他应用时，可按需申请。'],
  full: ['全部能力', '管理当前 RA 和其他 Agent，自动跟随账号已有和新增的授权。明确禁止的工具保持禁用。'],
  custom: ['自定义', '保留基础能力，按需选择额外工具、应用和工作区。'],
};

window.LoomAgentSettings = function({agent, actor, client, node, read, initial = 'profile', time, access,
  request, signal, accessSummary}) {
  const element = node('div', 'agent-settings');
  const navigation = node('div', 'as-nav');
  navigation.setAttribute('role', 'tablist');
  navigation.setAttribute('aria-label', 'Agent 设置');
  const content = node('div', 'as-content');
  element.append(navigation, content);
  const tabs = new Map();
  const modes = window.LoomCapabilityModes;
  let mode = agent.capability_mode;
  const selectable = value => actor.admin || (mode !== 'full' && value !== 'full');
  function changeMode(value) {
    if (mode === value || !selectable(value)) return;
    mode = value;
    for (const tab of tabs.values()) tab.control?.sync?.();
  }
  const leaf = node('span', 'as-leaf');
  leaf.setAttribute('aria-hidden', 'true');
  const button = (text, action, cls = 'desk-link') => {
    const control = node('button', cls, text);
    control.type = 'button';
    control.addEventListener('click', action);
    return control;
  };
  function input(name, value = '', tag = 'input') {
    const field = node(tag);
    field.name = name;
    field.value = value;
    return field;
  }
  function field(title, control, hint) {
    const label = node('label', 'as-field');
    label.append(node('span', '', title), control);
    if (hint) label.append(node('small', '', hint));
    return label;
  }
  function option(parent, name, title, checked, hint, value = '') {
    const row = node('label', 'agent-tool-option');
    const copy = node('span', 'agent-tool-copy');
    const control = input(name, value);
    control.type = 'checkbox';
    control.checked = checked;
    control.setAttribute('aria-label', title);
    copy.append(node('strong', '', title), node('small', '', hint));
    row.append(control, copy);
    parent.append(row);
    return control;
  }

  function profile() {
    const box = node('div', 'appearance-layout');
    const card = node('figure', 'appearance-card');
    const fields = node('div', 'appearance-fields');
    const preview = client.agentAvatar(agent);
    const original = preview.dataset.portrait;
    const name = input('name', agent.name || '');
    const originalName = name.value;
    name.placeholder = agent.id;
    name.autocomplete = 'off';
    const top = node('div', 'appearance-identity');
    top.append(preview, field('名称', name));
    const description = input('description', agent.description || '', 'textarea');
    description.rows = 3;
    description.placeholder = '这个 Agent 擅长做什么？';
    const portraits = node('div', 'appearance-picker');
    client.avatarOptions(card, portraits, preview, original);
    const originalDescription = description.value;
    const workMode = input('work_mode', '', 'select');
    for (const [value, label] of Object.entries(window.LoomWorkModes)) workMode.add(new Option(label, value));
    const initialWorkMode = agent.work_mode || 'session';
    workMode.value = initialWorkMode;
    fields.append(top, portraits,
      field('工作模式', workMode, '事项模式默认打开单聊。会话模式可选择独立会话。切换保留历史和进行中的任务。'),
      field('描述', description), node('small', 'as-id', 'Agent ID · ' + agent.id));
    box.append(card, fields);
    return {element:box, apply(patch) {
      if (name.value !== originalName) patch.name = name.value.trim();
      if (workMode.value !== initialWorkMode) patch.work_mode = workMode.value;
      if (description.value !== originalDescription) patch.description = description.value;
      if (preview.dataset.portrait !== original)
        patch.webui = {...agent.webui, avatar:{...agent.webui?.avatar, preset:preview.dataset.portrait}};
    }};
  }

  function prompt() {
    const box = node('div', 'as-prompt');
    // Only legacy definitions store owner text in system_prompt. New definitions
    // expose the composed text there for compatibility.
    const instructions = agent.instructions || {owner:agent.system_prompt};
    const text = input('system_prompt', instructions.owner ?? '', 'textarea');
    const self = input('self_prompt', instructions.self ?? '', 'textarea');
    const originalSelf = self.value;
    const original = text.value;
    let inherited = instructions.owner == null;
    text.setAttribute('aria-label', '所有者指令');
    self.setAttribute('aria-label', 'Agent 自写指令');
    self.placeholder = '记录这个 Agent 自己总结的工作方法。';
    const bar = node('div', 'as-prompt-bar');
    const status = node('span');
    function clear(useDefault) {
      inherited = useDefault;
      text.value = '';
      update();
    }
    const blank = button('留空', () => clear(false));
    const reset = button('恢复默认', () => clear(true));
    const update = () => {
      reset.disabled = inherited;
      blank.disabled = !inherited && !text.value;
      status.textContent = inherited ? '使用宿主默认提示词' :
        text.value ? '自定义 · ' + Array.from(text.value).length + ' 字' : '所有者指令已留空';
      text.placeholder = inherited ? '输入内容即可自定义所有者指令。' : '留空将不使用所有者指令。';
    };
    text.addEventListener('input', () => { inherited = false; update(); });
    update();
    const actions = node('div', 'as-prompt-actions');
    actions.append(blank, reset);
    bar.append(status, actions);
    const refresh = option(box, 'refresh_instructions', '同步到进行中的运行', true,
      '保留历史消息，下次调用模型时追加新指令。取消勾选后，仅对新运行生效。');
    box.append(node('h4', '', '所有者指令'), bar, text, node('small', '', 'Agent 无权自行修改此部分。'),
      node('h4', '', 'Agent 自写指令'), self,
      node('small', '', '可在「自我管理」中允许 Agent 维护这部分内容。'));
    if (actor.owner === agent.owner) {
      const history = node('details', 'as-history');
      history.append(node('summary', '', '查看提示词历史'));
      const body = node('div', 'as-history-body');
      history.append(body);
      let loading = false;
      async function loadHistory() {
        if (!history.open || loading) return;
        loading = true;
        body.textContent = '正在读取历史…';
        try {
          const events = await read('events?type=agent.system_prompt_updated&agent_id=' + encodeURIComponent(agent.id));
          const versions = events.filter(e => e.agent_id === agent.id && e.type === 'agent.system_prompt_updated' &&
            typeof e.content === 'string').reverse();
          if (!versions.length) { body.textContent = '还没有提示词记录。'; return; }
          const select = node('select');
          select.setAttribute('aria-label', '提示词版本');
          versions.forEach((e, i) => select.add(new Option(time(e.created_at) + (i ? ' · ' + i + ' 次修改前' : ' · 最近一次'), String(i))));
          const preview = node('pre');
          const show = () => {
            const version = versions[select.selectedIndex];
            preview.textContent = version.instructions ?
              '所有者指令\n' + (version.instructions.owner ?? '（宿主默认）') +
                '\n\nAgent 自写指令\n' + (version.instructions.self || '（空）') :
              version.content || '（空提示词）';
          };
          select.addEventListener('change', show);
          show();
          const restore = button('载入编辑框', () => {
            const version = versions[select.selectedIndex];
            const parts = version.instructions || {owner:version.content};
            text.value = parts.owner ?? '';
            self.value = parts.self ?? '';
            inherited = parts.owner == null;
            update();
            history.open = false;
            text.focus();
          }, 'desk-button');
          body.replaceChildren(select, restore, preview);
        } catch (error) {
          loading = false;
          body.replaceChildren(node('span', '', error.message), button('重试', loadHistory));
        }
      }
      history.addEventListener('toggle', loadHistory);
      box.append(history);
    }
    return {element:box, apply(patch) {
      const changes = {};
      if (inherited !== (instructions.owner == null) || text.value !== original)
        changes.owner = inherited ? null : text.value;
      if (self.value !== originalSelf) changes.self = self.value;
      if (!Object.keys(changes).length) return;
      patch.instructions = changes;
      if (refresh.checked) patch.refresh_context = {scopes:['instructions']};
    }};
  }

  function capabilityMode() {
    const box = node('div', 'as-modes');
    const group = node('div', 'as-mode-options');
    group.setAttribute('role', 'radiogroup');
    group.setAttribute('aria-label', '能力模式');
    const controls = [];
    for (const [id, [name, hint]] of Object.entries(modes)) {
      const label = node('label', 'as-mode-option');
      const radio = input('capability_mode', id);
      radio.type = 'radio';
      radio.disabled = !selectable(id);
      radio.setAttribute('aria-label', name);
      radio.setAttribute('aria-describedby', 'as-mode-' + id);
      radio.addEventListener('change', () => { if (radio.checked) changeMode(id); });
      const copy = node('span', 'agent-tool-copy');
      const heading = node('strong', '', name);
      if (id === agent.capability_mode) heading.append(node('span', 'as-mode-badge', '已保存'));
      if (id === 'full' && !actor.admin) heading.append(node('span', 'as-mode-badge', '仅管理员可更改'));
      const detail = node('small', '', hint);
      detail.id = 'as-mode-' + id;
      copy.append(heading, detail);
      label.append(radio, copy);
      controls.push(radio);
      group.append(label);
    }
    const notice = node('p', 'as-mode-notice');
    notice.setAttribute('role', 'status');
    const shortcuts = node('div', 'as-mode-shortcuts');
    shortcuts.append(button('选择工具', () => show('tools'), 'desk-button'),
      button('选择应用和工作区', () => show('workspaces'), 'desk-button'));
    const scope = node('div', 'as-mode-scope');
    scope.append(node('h4', '', '已生效的能力'));
    const summary = node('small', '', '正在核对已保存的配置…');
    scope.append(summary);
    const path = 'agents/' + encodeURIComponent(agent.id);
    Promise.allSettled([read(path + '/tools'), read(path + '/capabilities')]).then(([tools, apps]) => {
      const counts = [];
      if (tools.status === 'fulfilled') {
        counts.push(tools.value.filter(t => t.source !== 'oi').length + ' 个本地工具');
      } else counts.push('工具目录暂不可用');
      if (apps.status === 'fulfilled') {
        const ready = apps.value.filter(row => row.ready);
        const projects = ready.filter(row => row.kind === 'workspace').length;
        counts.push((ready.length - projects) + ' 个应用实例可选', projects + ' 个工作区可选');
        if (ready.length < apps.value.length) counts.push((apps.value.length - ready.length) + ' 项暂不可用');
      } else counts.push('外部能力目录暂不可用');
      summary.textContent = counts.join(' · ');
    });
    scope.append(button('自我管理', () => show('self')));
    const sync = () => {
      controls.forEach(control => { control.checked = control.value === mode; });
      shortcuts.hidden = mode !== 'custom';
      notice.hidden = mode === agent.capability_mode;
      notice.textContent = mode === 'standard' ?
        '保存后会重置工具、额外授权、应用选择和自我管理设置，重新应用站点默认值。' :
        mode === 'full' ? '保存后将开放管理能力，保留原有选择。' :
        '保存后按自定义范围装配能力。';
    };
    box.append(node('small', '', '已有和新建的会话、事项都使用此 Agent 的当前权限。更改从下次运行起生效。'), group, notice, shortcuts, scope);
    sync();
    return {element:box, sync};
  }

  // Inherited tools have a separate deny list. Editing them never resets an
  // Agent's mode, its explicit tool bindings, or its external capabilities.
  function basics() {
    const groups = [
      ['日常与记录', [
        ['read_note', '读取会话笔记'], ['write_note', '写入会话笔记'],
        ['search_notes', '查找会话笔记'], ['sessions.history', '查看会话历史'],
        ['events.search', '查询事件'], ['ask_user', '向用户提问'],
        ['set_wakeup', '定时唤醒'], ['oi.docs', '查阅 OI 和应用文档'],
      ]],
      ['能力与协作', [
        ['remote_agent.inspect', '查看信息与发现能力'], ['remote_agent.access', '接入和申请工具'],
        ['remote_agent.preview', '预览变更'], ['remote_agent.apply', '应用已核对的变更'],
        ['remote_agent.dispatch', '交办任务'], ['remote_agent.track', '跟踪任务'],
        ['remote_agent.control', '控制运行'],
      ]],
    ];
    const box = node('div', 'as-basics');
    const summary = node('strong');
    summary.setAttribute('role', 'status');
    const note = actor.admin ? '取消勾选后，单独绑定也无法启用该项。保存时保留原有模式、工具绑定和应用选择。' :
      '管理员可以调整继承范围。';
    box.append(summary, node('small', '', '实际可用范围仍受站点限制。' + note));
    const initial = new Set(agent.basic_tools_disabled || []);
    const disabled = new Set(initial);
    const controls = [];
    function count() {
      summary.textContent = '默认继承 ' + controls.filter(c => c.checked).length + ' / ' + controls.length + ' 项';
    }
    for (const [title, items] of groups) {
      const section = node('section', 'as-basic-group');
      section.append(node('h4', '', title));
      for (const [id, label] of items) {
        const control = option(section, 'basic_tool', label, !initial.has(id), id, id);
        control.disabled = !actor.admin;
        control.addEventListener('change', () => {
          if (control.checked) disabled.delete(id);
          else disabled.add(id);
          count();
        });
        controls.push(control);
      }
      box.append(section);
    }
    count();
    return {element:box, apply(patch) {
      if (actor.admin && controls.some(c => disabled.has(c.value) !== initial.has(c.value)))
        patch.basic_tools_disabled = [...disabled];
    }};
  }

  function behaviorRules() {
    const box = node('div', 'as-access');
    const list = node('div', 'as-grants');
    const bar = node('div', 'as-access-bar');
    const summary = node('strong');
    const notice = node('small');
    notice.setAttribute('role', 'status');
    const path = 'agents/' + encodeURIComponent(agent.id) + '/access';
    const states = new Map([['allow','放行'], ['ask','待询问'], ['ban','禁止']]);
    const localNames = new Map([
      ['remote_agent.inspect','查看其他 Agent 的信息'], ['remote_agent.preview','预览管理变更'],
      ['remote_agent.apply','应用管理变更'], ['remote_agent.dispatch','交办任务'],
      ['remote_agent.track','跟踪任务'], ['remote_agent.control','控制运行'],
      ['harness.inspect','查看宿主配置'], ['harness.docs','查阅宿主文档'],
      ['plugins.get','查看插件'], ['plugins.install','安装插件'], ['plugins.set_enabled','启用或停用插件'],
      ['settings.get','查看设置'], ['settings.update','修改设置'],
    ]);
    const refresh = button('刷新', () => load(), 'desk-button');
    const add = button('添加行为', () => toggleComposer(composer.hidden), 'desk-button primary');
    add.setAttribute('aria-controls','as-add-behavior');
    add.setAttribute('aria-expanded','false');
    const composer = node('div','as-add-behavior');
    composer.id = 'as-add-behavior';
    composer.hidden = true;
    const description = input('behavior_description');
    description.placeholder = '例如吃苹果';
    description.autocomplete = 'off';
    description.addEventListener('keydown', e => {
      if (e.key !== 'Enter' || e.isComposing) return;
      e.preventDefault();
      create();
    });
    const initialState = input('behavior_status', '', 'select');
    for (const [state,label] of states) initialState.add(new Option(label, state));
    initialState.value = 'ask';
    const composeError = node('small','as-behavior-error');
    composeError.setAttribute('role','alert');
    description.addEventListener('input', () => { composeError.textContent = ''; });
    const composeActions = node('div','as-add-actions');
    composeActions.append(button('收起', () => toggleComposer(false)),
      button('添加并生效', create, 'desk-button primary'));
    composer.append(field('行为描述', description), field('初始状态', initialState),
      node('small', '', '最多 200 字。行为由模型判断，不会改变工具的可用范围。'), composeError, composeActions);
    function toggleComposer(open) {
      composer.hidden = !open;
      add.setAttribute('aria-expanded',String(open));
      composeError.textContent = '';
      if (open) composer.scrollIntoView({block:'nearest'});
      (open ? description : add).focus();
    }
    const search = input('filter_rules');
    search.type = 'search';
    search.placeholder = '搜索行为、工具、应用或主机';
    search.setAttribute('aria-label', search.placeholder);
    search.addEventListener('keydown', e => { if (e.key === 'Enter') e.preventDefault(); });
    const kind = input('filter_kind', '', 'select');
    kind.setAttribute('aria-label', '筛选规则类型');
    kind.add(new Option('全部类型', ''));
    kind.add(new Option('行为', 'behavior'));
    kind.add(new Option('工具', 'tool'));
    const filter = input('filter_access', '', 'select');
    filter.setAttribute('aria-label', '筛选规则状态');
    filter.add(new Option('全部状态', ''));
    filter.add(new Option('待处理申请', 'pending'));
    for (const [state,label] of states) filter.add(new Option(label, state));
    const filters = node('div','as-access-filters');
    filters.append(search,kind,filter,notice);
    const identity = node('details','as-actor');
    identity.hidden = true;
    const reference = node('code');
    const copy = button('复制身份', async () => {
      try {
        await navigator.clipboard.writeText(reference.textContent);
        notice.textContent = '已复制 Agent 身份。';
      } catch { notice.textContent = '请选中身份文本后复制。'; }
    },'desk-button');
    identity.append(node('summary','','Agent 身份'), node('small','','同一 Agent 在各个会话和事项中使用这个身份。人物关系与信任不会改变授权。'), reference, copy);
    bar.append(summary, refresh, add);
    box.append(bar, node('small', '', '行为由模型理解并遵循，工具由系统在调用时检查。更改立即生效，适用于此 Agent 的所有会话和事项。'),
      identity, composer, filters, list);
    let busy = false, entries = [];
    function setBusy(value) {
      busy = add.disabled = refresh.disabled = composer.inert = list.inert = value;
    }

    async function create() {
      if (busy || signal.aborted) return;
      const text = description.value.trim();
      if (!text || [...text].length > 200 || /[\p{Cc}\u2028\u2029]/u.test(text)) {
        composeError.textContent = '请填写 1 至 200 字的单行行为描述。';
        description.focus();
        return;
      }
      setBusy(true);
      let message;
      try {
        await request(path, {method:'POST', key:'behavior-' + client.uid(), body:{description:text,status:initialState.value}});
        message = '已添加行为 · ' + text;
        description.value = '';
        initialState.value = 'ask';
        composer.hidden = true;
        add.setAttribute('aria-expanded','false');
      } catch (e) {
        if (e.status !== 409) {
          composeError.textContent = '添加失败。' + e.message;
          return;
        }
        message = '该行为已存在，请直接修改下方规则。';
      } finally { setBusy(false); }
      search.value = text;
      kind.value = 'behavior';
      filter.value = '';
      await load(message);
      if (box.isConnected && !box.closest('[hidden]')) (list.querySelector('article') || search).focus();
    }

    const describe = (record,call) => {
      const info = accessSummary(record);
      const behavior = record.kind === 'behavior';
      const local = !behavior && ['admin','builtin'].includes(record.ref) && localNames.get(info.actions);
      const query = [local,info.actions,info.resource,info.host,record.description,record.ref,record.reason,record.origin]
        .filter(Boolean).join(' ').toLowerCase();
      return {record,call,info,local,query,behavior};
    };
    function item({record, call, info, local, behavior}) {
      const row = node('article', 'as-grant');
      row.dataset.kind = record.kind;
      row.tabIndex = -1;
      const heading = node('div', 'as-grant-copy');
      const title = node('strong', '', behavior ? record.description : local || info.actions);
      const target = behavior ? '' : [info.resource,info.host].filter(Boolean).join(' · ');
      title.prepend(node('span', 'as-kind', behavior ? '行为' : '工具'));
      if (record.pending) title.prepend(node('span', 'as-pending', call ? '运行待批' : '待处理'));
      heading.append(title, node('small', '', local ? [target,info.actions].join(' · ') : target));
      if (record.ref === 'admin')
        heading.append(node('small', '', '仅影响对其他 Agent 的管理。'));
      if (record.pending && record.reason)
        heading.append(node('span','as-grant-reason',record.reason));
      const details = node('details');
      details.append(node('summary', '', '查看详情'));
      for (const [key,value] of [['实例',!behavior && record.ref], ['来源',record.origin], ['会话',record.session_id],
        ['更新时间',record.updated_at && time(record.updated_at)]])
        if (value) details.append(node('small', '', key + ' · ' + value));
      if (details.childElementCount > 1) heading.append(details);
      const controls = node('div','as-grant-controls');
      controls.setAttribute('role','group');
      controls.setAttribute('aria-label', [target,info.actions].filter(Boolean).join(' · '));
      row.append(heading,controls);

      async function submit(operation) {
        if (busy || !row.isConnected || signal.aborted) return;
        setBusy(true);
        notice.textContent = '正在更新…';
        const url = call ? 'tool-calls/' + encodeURIComponent(call.id) + '/approval' :
          path + '/' + encodeURIComponent(record.id) + '/' + operation;
        const body = call ? {allow:operation === 'allow', arguments:call.arguments} : {
          ...(record.pending && record.request_id ? {request_id:record.request_id} : {}),
          ...(record.revision != null ? {revision:record.revision} : {}),
        };
        let message;
        try {
          await request(url, {method:'POST', body, key:'approval-' + client.uid()});
          message = info.actions + (operation === 'remove' ? ' 已删除。' :
            operation === 'deny' ? ' 已拒绝本次申请，仍可再次申请。' :
            ' 已设为' + states.get(operation) + '。');
        } catch (e) {
          message = e.status === 409 ? '规则已变更，请核对后重新操作。' : '未确认操作结果。' + e.message;
        }
        busy = false;
        await load(message);
        if (!signal.aborted && box.isConnected && !box.closest('[hidden]')) {
          const current = entries.find(entry => entry.record.id === record.id && entry.call === call);
          const index = visible().indexOf(current);
          (list.children[index] || refresh).focus({preventScroll:true});
        }
      }

      if (call) {
        // This approval resumes the paused Run with the exact arguments that opened it.
        controls.append(button('拒绝本次', () => submit('deny'), 'desk-button'),
          button('放行', () => submit('allow'), 'desk-button primary'));
      } else {
        const options = node('div', 'as-states');
        for (const [state,label] of states) {
          const action = button(label, () => submit(state), 'as-state');
          action.dataset.state = state;
          action.disabled = record.status === state;
          action.setAttribute('aria-pressed', String(action.disabled));
          options.append(action);
        }
        controls.append(options);
        if (record.pending) controls.append(button('拒绝本次', () => submit('deny')));
        if (behavior && !record.pending) {
          const remove = button('删除', () => {
            const cancel = button('取消删除', () => {
              confirm.replaceWith(remove);
              remove.focus();
            });
            const confirm = node('div', 'as-add-actions');
            confirm.append(cancel, button('确认删除', () => submit('remove')));
            remove.replaceWith(confirm);
            cancel.focus();
          });
          controls.append(remove);
        }
      }
      return row;
    }

    function visible() {
      const query = search.value.trim().toLowerCase();
      return entries.filter(({record,query:terms}) => {
        if (kind.value && kind.value !== record.kind) return false;
        if (filter.value === 'pending' ? !record.pending : filter.value && filter.value !== record.status)
          return false;
        return terms.includes(query);
      });
    }
    function render() {
      const results = visible();
      list.replaceChildren(...results.map(item));
      if (!results.length) list.append(node('p', 'agent-tools-empty',
        entries.length ? '没有符合条件的规则。' : '还没有规则。可以先添加一条行为。'));
    }
    search.addEventListener('input', render);
    kind.addEventListener('change', render);
    filter.addEventListener('change', render);

    async function load(message = '') {
      if (busy || signal.aborted) return;
      setBusy(true);
      notice.textContent = message;
      summary.textContent = '正在读取行为规则…';
      try {
        const [records,calls] = await Promise.all([
          request(path), request('access-requests?agent_id=' + encodeURIComponent(agent.id)),
        ]);
        if (signal.aborted) return;
        identity.hidden = !(records.actor?.issuer && records.actor?.subject);
        reference.textContent = identity.hidden ? '' : JSON.stringify(records.actor);
        entries = [];
        for (const call of calls) {
          if (call.agent_id !== agent.id || !call.id || call.access_review?.actions?.length !== 1 || !call.arguments) continue;
          const record = {...call.access_review,kind:'tool',status:'ask',pending:true,id:call.id,session_id:call.session_id};
          entries.push(describe(record,call));
        }
        for (const record of records.items) {
          if (!record.id || (record.agent_id && record.agent_id !== agent.id) ||
              !['tool','behavior'].includes(record.kind) || !states.has(record.status) || record.actions?.length !== 1) continue;
          entries.push(describe(record));
        }
        entries.sort((a,b) => Number(!!b.call) - Number(!!a.call) ||
          Number(!!b.record.pending) - Number(!!a.record.pending) ||
          Number(b.behavior) - Number(a.behavior) ||
          a.info.resource.localeCompare(b.info.resource,'zh') || a.info.actions.localeCompare(b.info.actions,'zh'));
        summary.textContent = entries.filter(e => e.record.pending).length + ' 项待处理 · ' +
          entries.filter(e => e.behavior).length + ' 条行为 · ' +
          entries.filter(e => !e.call && !e.behavior).length + ' 个工具';
        render();
      } catch (e) {
        if (!signal.aborted) {
          entries = [];
          summary.textContent = '读取失败';
          list.replaceChildren();
          notice.textContent = message + '无法核对行为规则，请刷新。' + e.message;
        }
      } finally { setBusy(false); }
    }
    load();
    return {element:box, reopen:load};
  }

  // Mode changes and edits share the same draft. Never send old selections
  // when choosing a preset, or silently narrow a fully managed Agent.
  function scopedEditor(control, property) {
    const box = node('div');
    const bar = node('div', 'as-mode-bar');
    const hint = node('small');
    const customize = button('切换到自定义', () => changeMode('custom'));
    bar.append(hint, customize);
    box.append(bar, control.element);
    const beforeEdit = () => { if (mode === 'standard') changeMode('custom'); };
    control.element.addEventListener('change', e => {
      if (e.target.type === 'checkbox') beforeEdit();
    }, true);
    control.element.addEventListener('input', e => {
      if (e.target.name === 'extra' && e.target.value.trim()) beforeEdit();
    });
    const sync = () => {
      const protectedMode = mode === 'full' || (mode === 'standard' && mode !== agent.capability_mode);
      bar.hidden = mode === 'custom';
      const review = mode === 'full' && agent.capability_mode === 'full';
      control.element.hidden = protectedMode && !review;
      control.review(review);
      customize.hidden = !selectable('custom') || !protectedMode;
      hint.textContent = mode === 'full' ? '全部能力自动跟随账号授权。' :
        protectedMode ? '保存后按站点默认值重新装配。' : '当前使用标准能力，手动调整' + property + '后将切换到自定义。';
    };
    sync();
    return {element:box, sync, apply(patch) { if (mode === 'custom') control.apply(patch); }};
  }

  function selfManagement() {
    const box = node('div', 'as-self');
    const policy = agent.self_management || {};
    const defaults = [
      ['instructions.self', '自写指令', '记录工作方法，可通过 refresh_context 刷新当前运行的指令。'],
      ['description', '描述', '更新自己的用途说明。'],
      ['tools', '工具和工具集', '只能选用已获授权的工具。'],
      ['default_selection', '默认能力', '更改从下次运行起生效，适用于已有和新建的会话、事项。'],
      ['extensions', 'Agent 级插件配置', '仅限插件允许此 Agent 修改的配置。'],
    ];
    const extra = [
      ['name', '名称'], ['avatar', '头像'], ['model', '模型'], ['inference', '推理参数'],
      ['matter.routing', '事项路由', agent.matter?.main_id
        ? '仅允许指定的主 Matter 预览、修改和还原本 Agent 的接待规则。'
        : '需由所有者指定主 Matter 后才能生效。其他会话无权改写接待规则。'],
    ];
    const useDefaults = !policy.fields || (!policy.enabled && !policy.fields.length);
    const original = new Set(useDefaults ? defaults.map(([id]) => id) : policy.fields);
    const enabled = option(box, 'self_management.enabled', '允许 Agent 修改自己的配置', policy.enabled === true,
      '关闭后仍可查看自己。所有者指令、授权范围和本页设置始终由你控制。');
    const choices = [];
    const fieldsBox = node('div');
    for (const [title, fields] of [['可修改的内容', defaults], ['额外开放', extra]]) {
      const group = node('div', 'agent-tools-group');
      group.append(node('h4', '', title));
      for (const [id, name, hint] of fields)
        choices.push(option(group, 'self_management.' + id, name, original.has(id), hint, id));
      fieldsBox.append(group);
    }
    const guidance = node('small', 'as-id');
    const sync = () => {
      const fixed = mode === 'full' || (mode === 'standard' && mode !== agent.capability_mode);
      enabled.closest('label').hidden = fixed;
      fieldsBox.hidden = fixed || !enabled.checked;
      guidance.hidden = !fixed;
      guidance.textContent = mode === 'full' ?
        '全部能力允许维护自己的工作方式、资料、模型和已获准的工具。所有者指令和授权范围始终由你控制。' :
        '恢复标准能力后，Agent 只能维护自写指令。';
      if (mode === 'full' && agent.effective_self_management?.fields) {
        const allowed = new Set(agent.effective_self_management.fields);
        guidance.textContent = '当前可自行维护' + [...defaults, ...extra].filter(([id]) => allowed.has(id))
          .map(([, label]) => label).join('、') + '。所有者指令和授权范围始终由你控制。';
      }
    };
    enabled.addEventListener('change', sync);
    sync();
    box.append(guidance, fieldsBox, node('small', 'as-id', '当前修订 · ' + agent.revision));
    return {element:box, sync, apply(patch) {
      if (mode === 'full' || (mode === 'standard' && mode !== agent.capability_mode)) return;
      const fields = choices.filter(item => item.checked).map(item => item.value);
      if (enabled.checked === (policy.enabled === true) &&
          choices.every(item => item.checked === original.has(item.value))) return;
      if (enabled.checked && !fields.length) throw Error('请至少选择一个可修改的字段，或关闭自我修改。');
      patch.self_management = {enabled:enabled.checked, fields};
    }};
  }

  async function model() {
    const models = await read('models');
    const box = node('div', 'as-model');
    const current = (typeof agent.model === 'string' ? agent.model : agent.model?.default) || '';
    const route = input('model', '', 'select');
    route.add(new Option('继承宿主默认模型', ''));
    for (const m of models) route.add(new Option(m.id === m.model || !m.model ? m.id : m.id + ' · ' + m.model, m.id));
    if (current && !models.some(m => m.id === current)) route.add(new Option(current + '（未列出）', current));
    route.value = current;
    const fallbackIds = agent.model?.fallbacks?.join(', ') || '';
    const fallbacks = input('fallbacks', fallbackIds);
    fallbacks.placeholder = '可选，多个模型 ID 用逗号分隔';
    const limit = agent.max_rounds ?? -1;
    const rounds = input('max_rounds', limit);
    rounds.inputMode = 'numeric';
    rounds.placeholder = '-1';
    box.append(field('默认模型', route), field('备用模型', fallbacks, '主模型不可用时，按填写顺序尝试。'),
      field(window.LoomRoundLimit.label, rounds, window.LoomRoundLimit.hint));
    return {element:box, apply(patch) {
      if (route.value !== current || fallbacks.value !== fallbackIds) {
        patch.model = {...(typeof agent.model === 'object' ? agent.model : {}),
          default:route.value || null, fallbacks:fallbacks.value.split(/[,，]/).map(v => v.trim()).filter(Boolean)};
      }
      const value = window.LoomRoundLimit.read(rounds.value);
      if (value !== limit) patch.max_rounds = value;
    }};
  }

  function tab(id, label, shortLabel, iconPath, build) {
    const link = button('', () => show(id), 'as-tab');
    link.setAttribute('aria-label', label);
    link.append(node('span', 'as-full', label), node('span', 'as-short', shortLabel));
    const icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    icon.setAttribute('viewBox', '0 0 24 24');
    icon.setAttribute('aria-hidden', 'true');
    const path = document.createElementNS(icon.namespaceURI, 'path');
    path.setAttribute('d', iconPath);
    icon.append(path);
    link.prepend(icon);
    link.id = 'as-tab-' + id;
    link.setAttribute('role', 'tab');
    const panel = node('section', 'as-panel');
    panel.id = 'as-panel-' + id;
    panel.setAttribute('role', 'tabpanel');
    panel.setAttribute('aria-labelledby', link.id);
    link.setAttribute('aria-controls', panel.id);
    const body = node('div', 'as-panel-body');
    panel.append(node('h3', '', label), body);
    navigation.append(link);
    content.append(panel);
    tabs.set(id, {link, panel, body, build});
  }
  function show(id) {
    // UI Moments · Leaf Tabs. Only the highlight flips. Labels and focus stay put.
    const t = tabs.get(id);
    const move = leaf.isConnected && leaf.parentElement !== t.link &&
      matchMedia('(prefers-reduced-motion: no-preference)').matches;
    const from = move && leaf.getBoundingClientRect();
    leaf.getAnimations?.().forEach(animation => animation.cancel());
    for (const [key, t] of tabs) {
      t.link.setAttribute('aria-selected', String(key === id));
      t.link.tabIndex = key === id ? 0 : -1;
      t.panel.hidden = key !== id;
    }
    t.link.append(leaf);
    if (from) {
      const to = leaf.getBoundingClientRect();
      const dx = from.left - to.left, dy = from.top - to.top;
      const axis = Math.abs(dx) > Math.abs(dy) ? 'Y' : 'X';
      const turn = (axis === 'Y' ? dx : -dy) < 0 ? -180 : 180;
      leaf.animate?.([
        {transform:`translate(${dx}px,${dy}px) rotate${axis}(0deg)`},
        {transform:`translate(${dx / 2}px,${dy / 2}px) rotate${axis}(${turn / 2}deg) scale(1.04)`, offset:.5},
        {transform:`translate(0,0) rotate${axis}(${turn}deg)`},
      ], {duration:280, easing:'cubic-bezier(.45,.05,.25,1)'});
    }
    if (t.loaded) return t.control?.reopen?.();
    t.loaded = true;
    const ready = control => {
      t.control = control;
      t.body.replaceChildren(control.element);
    };
    const result = t.build();
    if (!result.then) return ready(result);
    t.body.textContent = '正在加载…';
    result.then(ready).catch(error => {
      t.loaded = false;
      t.body.replaceChildren(node('p', '', error.message), button('重新加载', () => show(id)));
    });
  }
  tab('profile', '基本信息', '资料', 'M16 8a4 4 0 1 1-8 0 4 4 0 0 1 8 0M4 21v-2c0-6 16-6 16 0v2', profile);
  tab('prompt', '系统提示词', '指令', 'M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-9l-6 3v-3a2 2 0 0 1-1-2V6a2 2 0 0 1 2-2M8 9h8m-8 4h5', prompt);
  tab('model', '模型与运行', '模型', 'M12 2 3 7v10l9 5 9-5V7zM3 7l9 5 9-5M12 12v10', model);
  tab('mode', '能力模式', '能力', 'M12 2l3 7 7 3-7 3-3 7-3-7-7-3 7-3z', capabilityMode);
  tab('basics', '基础能力', '基础', 'M4 7h16M4 12h16M4 17h16M9 5v4m6 1v4m-8 1v4', basics);
  tab('self', '自我管理', '自管', 'M12 3 4 6v5c0 5 4 8 8 10 4-2 8-5 8-10V6zM8.5 12l2.5 2.5 5-5', selfManagement);
  tab('tools', '工具管理', '工具', 'M4 6h7m5 0h4M4 18h3m5 0h8M16 6a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0M12 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0',
    async () => scopedEditor(await window.LoomAgentTools({agent, admin:actor.admin, read, goToWorkspaces:() => show('workspaces')}), '工具'));
  tab('workspaces', '外部能力', '应用', 'M3 7V5a1 1 0 0 1 1-1h6l2 3h8a1 1 0 0 1 1 1v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7zM3 10h18',
    async () => scopedEditor(await access(agent, read), '允许或默认范围'));
  if (actor.admin && actor.owner === agent.owner)
    tab('access', '行为规则', '规则', 'M5 4h14v16H5zM8 8h8M8 12h8M8 16h4', behaviorRules);
  navigation.addEventListener('keydown', e => {
    const keys = [...tabs.keys()];
    const i = keys.findIndex(key => tabs.get(key).link === e.target);
    const index = {ArrowUp:i-1, ArrowLeft:i-1, ArrowDown:i+1, ArrowRight:i+1, Home:0, End:keys.length-1}[e.key];
    if (index == null || i < 0) return;
    e.preventDefault();
    const key = keys[(index + keys.length) % keys.length];
    show(key);
    tabs.get(key).link.focus();
  });
  show(initial);
  return {element, read() {
    const patch = {};
    if (mode !== agent.capability_mode) patch.capability_mode = mode;
    for (const id of ['profile', 'prompt', 'self', 'model', 'basics', 'workspaces', 'tools']) {
      try { tabs.get(id).control?.apply(patch); }
      catch (error) { show(id); throw error; }
    }
    return patch;
  }};
};
