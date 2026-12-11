// All panels edit the same Agent revision. Panels that need a catalog load
// it on first visit and retain their controls until the dialog closes.
'use strict';
window.LoomAgentSettings = function({agent, actor, client, node, read, initial = 'profile', time, access}) {
  const element = node('div', 'agent-settings');
  const navigation = node('div', 'as-nav');
  navigation.setAttribute('role', 'tablist');
  navigation.setAttribute('aria-label', 'Agent 设置');
  const content = node('div', 'as-content');
  element.append(navigation, content);
  const tabs = new Map();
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
    fields.append(top, portraits, field('描述', description), node('small', 'as-id', 'Agent ID · ' + agent.id));
    box.append(card, fields);
    return {element:box, apply(patch) {
      if (name.value !== originalName) patch.name = name.value.trim();
      if (description.value !== originalDescription) patch.description = description.value;
      if (preview.dataset.portrait !== original)
        patch.webui = {...agent.webui, avatar:{...agent.webui?.avatar, preset:preview.dataset.portrait}};
    }};
  }

  function prompt() {
    const box = node('div', 'as-prompt');
    const text = input('system_prompt', agent.system_prompt ?? '', 'textarea');
    const original = text.value;
    let inherited = agent.system_prompt == null;
    text.setAttribute('aria-label', '系统提示词');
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
        text.value ? '自定义 · ' + Array.from(text.value).length + ' 字' : '已留空，不使用基础提示词';
      text.placeholder = inherited ? '输入内容即可自定义系统提示词。' : '留空将不使用基础提示词。';
    };
    text.addEventListener('input', () => { inherited = false; update(); });
    update();
    const actions = node('div', 'as-prompt-actions');
    actions.append(blank, reset);
    bar.append(status, actions);
    box.append(bar, text, node('small', '', '保存后从下一次运行生效。'));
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
          const show = () => { preview.textContent = versions[select.selectedIndex].content || '（空提示词）'; };
          select.addEventListener('change', show);
          show();
          const restore = button('载入编辑框', () => {
            text.value = versions[select.selectedIndex].content;
            inherited = false;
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
      if (inherited !== (agent.system_prompt == null) || text.value !== original)
        patch.system_prompt = inherited ? null : text.value;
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
    const limit = String(agent.max_rounds ?? '');
    const rounds = input('max_rounds', limit);
    rounds.inputMode = 'numeric';
    rounds.placeholder = '不额外限制';
    box.append(field('默认模型', route), field('备用模型', fallbacks, '主模型不可用时，按填写顺序尝试。'),
      field('每次运行的轮数上限', rounds, '留空不额外限制，仍受宿主和目标设置约束。'));
    return {element:box, apply(patch) {
      if (route.value !== current || fallbacks.value !== fallbackIds) {
        patch.model = {...(typeof agent.model === 'object' ? agent.model : {}),
          default:route.value || null, fallbacks:fallbacks.value.split(/[,，]/).map(v => v.trim()).filter(Boolean)};
      }
      const value = rounds.value.trim();
      if (value !== limit) {
        if (value && (!/^[1-9]\d*$/.test(value) || !Number.isSafeInteger(Number(value))))
          throw Error('运行轮数上限请填写正整数，或留空。');
        patch.max_rounds = value ? Number(value) : null;
      }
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
    if (t.loaded) return;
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
  tab('prompt', '系统提示词', '提示词', 'M5 4h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-9l-6 3v-3a2 2 0 0 1-1-2V6a2 2 0 0 1 2-2M8 9h8m-8 4h5', prompt);
  tab('model', '模型与运行', '模型', 'M12 2 3 7v10l9 5 9-5V7zM3 7l9 5 9-5M12 12v10', model);
  tab('tools', '工具管理', '工具', 'M4 6h7m5 0h4M4 18h3m5 0h8M16 6a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0M12 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0',
    () => window.LoomAgentTools({agent, admin:actor.admin, read, goToWorkspaces:() => show('workspaces')}));
  tab('workspaces', '工作区与服务', '工作区', 'M3 7V5a1 1 0 0 1 1-1h6l2 3h8a1 1 0 0 1 1 1v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7zM3 10h18',
    () => access(agent, read));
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
    // Apply Service membership first. Individual bindings then amend the same list.
    for (const id of ['profile', 'prompt', 'model', 'workspaces', 'tools']) {
      try { tabs.get(id).control?.apply(patch); }
      catch (error) { show(id); throw error; }
    }
    return patch;
  }};
};
