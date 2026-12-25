'use strict';
// Only use the current room's mapped actors. A name is for display, never a route.
window.createChatAgentActions = function({client, node, button, popup, member, label,
  signal, configure, notify, group, candidates}) {
  function icon(path) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg','svg');
    svg.setAttribute('viewBox','0 0 24 24');
    svg.setAttribute('aria-hidden','true');
    const stroke = document.createElementNS(svg.namespaceURI,'path');
    stroke.setAttribute('d',path);
    svg.append(stroke);
    return svg;
  }
  let opening = false;
  async function settings(agent) {
    if (opening || signal.aborted || !client.canChat(agent.agent_id)) return;
    opening=true;
    try {
      await configure(agent.agent_id, {
        signal, fromChat:true,
        canOpen:()=>!document.querySelector('dialog[open]') && client.canChat(agent.agent_id),
        onSaved:confirmation=>notify(confirmation || '已保存 '+label(agent.actor)+' 的设置'),
      });
    } catch (e) {
      if (!signal.aborted) notify('无法打开设置。'+e.message,true);
    } finally { opening=false; }
  }
  function choose() {
    const agents=candidates();
    if (!agents.length || opening) return;
    if (!group) return settings(agents[0]);
    const {dialog}=popup('选择要设置的 Agent');
    dialog.classList.add('lc-agent-picker');
    const list=node('div','lc-options');
    const field=node('input','lc-search');
    field.type='search';
    field.autocomplete='off';
    field.placeholder='搜索群里的 Agent';
    field.setAttribute('aria-label',field.placeholder);
    field.autofocus=true;
    if (agents.length>5) dialog.append(field);
    function render() {
      const term=field.value.trim().toLowerCase();
      list.replaceChildren();
      for (const agent of agents) {
        if (!(label(agent.actor)+' '+agent.agent_id).toLowerCase().includes(term)) continue;
        const open = button('',()=>{
          dialog.close();
          settings(agent);
        },'lc-item');
        open.append(member(agent.actor,agent.agent_id),icon('m9 6 6 6-6 6'));
        list.append(open);
      }
      if (!list.childElementCount) list.append(node('p','lc-note','没有匹配的成员'));
    }
    field.oninput=render;
    render();
    dialog.append(list);
    dialog.showModal();
  }
  function header() {
    const b=button('',choose,'lc-action');
    b.title='Agent 设置';
    b.setAttribute('aria-label',b.title);
    b.setAttribute('aria-haspopup','dialog');
    b.append(icon('M3 7h3m5 0h10M3 17h10m5 0h3M11 7a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0M18 17a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0'),
      node('span','',b.title));
    return b;
  }
  return {settings,header};
};
