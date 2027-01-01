/* Chat contributes groups, non-owner DMs and contact inspection to the RA inbox. */
window.createLoomChat = function createLoomChat(client, node, open, configure, access) {
  'use strict';
  const el = id => document.getElementById(id);
  const drafts = new Map();
  const same = (a, b) => a?.issuer === b?.issuer && a?.subject === b?.subject;
  const key = actor => JSON.stringify([actor.issuer, actor.subject]);
  const textOf = m => typeof m.content === 'string' ? m.content :
    typeof m.content?.text === 'string' ? m.content.text : JSON.stringify(m.content);
  const panel = (tag, cls, ...items) => {
    const box = node(tag, cls);
    box.append(...items.filter(Boolean));
    return box;
  };
  const muted = text => node('small', 'lc-note', text);
  // Compare neighbours in the same conversation, not the wall clock or the
  // time we fetched a page. Long gaps count full days, dates use local time.
  const pause = 15 * 60 * 1000, day = 24 * 60 * 60 * 1000;
  const clock = new Intl.DateTimeFormat('zh-CN',{hour:'2-digit',minute:'2-digit',hourCycle:'h23'});
  const weekday = new Intl.DateTimeFormat('zh-CN',{weekday:'short'});
  const precise = new Intl.DateTimeFormat('zh-CN',{dateStyle:'full',timeStyle:'medium',hourCycle:'h23'});
  function messageTime(value) {
    const date = new Date(value);
    if (!value || !Number.isFinite(date.getTime())) return null;
    const time = node('time','',clock.format(date));
    time.dateTime = date.toISOString();
    time.title = precise.format(date);
    time.setAttribute('aria-label',time.title);
    return time;
  }
  function stampOf(value, previous = null) {
    const date = new Date(value);
    const sameDay = previous && date.toDateString() === new Date(previous).toDateString();
    const gap = previous ? date - new Date(previous) : 0;
    if (sameDay && gap < pause) return null;
    const stamp = messageTime(value);
    if (!stamp) return null;
    stamp.className = 'lc-stamp';
    if (!sameDay) {
      const year = date.getFullYear() === new Date().getFullYear() ? '' : date.getFullYear()+'年';
      stamp.prepend(year+(date.getMonth()+1)+'月'+date.getDate()+'日 '+weekday.format(date)+' ');
    }
    if (gap >= day) {
      const elapsed = '相隔 '+Math.floor(gap/day)+' 天';
      stamp.append(' · '+elapsed);
      stamp.setAttribute('aria-label',stamp.title+'，'+elapsed);
    }
    return stamp;
  }
  const errorBox = () => {
    const box = node('div', 'lc-error');
    box.setAttribute('role','alert');
    return box;
  };
  function button(label, onclick, cls = 'desk-button') {
    const b = node('button',cls,label);
    b.type = 'button';
    b.onclick = onclick;
    return b;
  }
  const show = (id, replace = false) => open('inbox', id, {root:true,replace});
  const rail = window.createChatRail(client,node,{show,drafts,dialog});
  let overlay;
  function select(active, id) {
    overlay?.abort();
    document.body.classList.toggle('in-inbox', active);
    document.body.classList.toggle('in-room', active && !!id);
    rail.select(active,id);
  }
  async function dialog(mode,peer) {
    overlay?.abort();
    overlay=new AbortController();
    const signal=AbortSignal.any([rail.signal(),overlay.signal]);
    try { await view('',false,{signal,mode,peer}); }
    catch(err) { if (!signal.aborted) el('chat-state').textContent=err.message; }
  }
  // Existing owner conversations are in RA. Their optional Chat contact
  // directory must not create a DM, open a second composer or select a room.
  let inspection;
  function nativePeers(agentId, rendered=false) {
    const data=rail.snapshot();
    const peer=data?.agents.find(a=>a.native_direct && a.agent_id===agentId);
    const identity=peer && JSON.stringify([data.site_id,data.me,agentId,peer.actor,data.can_inspect,
      data.agents.map(a=>[a.name,a.actor])]);
    if (identity && inspection?.identity===identity && !inspection.signal.aborted) {
      inspection.update?.(rendered);
      return;
    }
    inspection?.controller.abort();
    inspection=null;
    const root=el('native-peers');
    root.replaceChildren();
    el('native-contact').replaceChildren();
    for(const line of el('messages').querySelectorAll('.lc-contacts-sent')) line.remove();
    if (!peer) return;
    const controller=new AbortController();
    const signal=AbortSignal.any([rail.signal(),controller.signal]);
    const state=inspection={identity,controller,signal};
    view(null,false,{signal,mode:'inspect',peer}).then(update=>{
      if(!signal.aborted && update) (state.update=update)();
    }).catch(()=>{if(inspection===state) inspection=null;});
  }

  async function view(id, refreshing, {signal,mode,peer}) {
    const read = (action, args = {}) => {
      signal.throwIfAborted();
      return client.request('chat', {signal,body:{action,arguments:args}});
    };
    const data = mode==='inspect' ? rail.snapshot() : await rail.refresh(!!mode || !!id);
    signal.throwIfAborted();
    if (!data?.enabled) throw new Error('无法读取聊天列表，请重试。');
    const {agents, me} = data;
    let {nameOf:titleFor,agentFor,label,avatar,others,title,faces}=rail.personDirectory(data);
    function member(actor, detail) {
      return panel('div','lc-profile',avatar(actor),panel('div','lc-copy',
        node('strong','',label(actor)),detail && muted(detail)));
    }
    const count = s => s.members.length + ' 人';
    function task(b, error, action) {
      return async () => {
        if (b.disabled || signal.aborted) return;
        b.disabled = true;
        error.textContent = '';
        try { await action(); }
        catch (e) { if (!signal.aborted) error.textContent = e.message; }
        finally { b.disabled = false; }
      };
    }
    function popup(text) {
      const dialog = node('dialog','lc-dialog');
      dialog.setAttribute('aria-label',text);
      const close = button('×',() => dialog.close(),'icon-button');
      close.setAttribute('aria-label','关闭');
      const error = errorBox();
      dialog.append(panel('div','dialog-heading',node('h2','',text),close),error);
      const dispose = () => dialog.close();
      signal.addEventListener('abort',dispose,{once:true});
      dialog.onclose = () => {signal.removeEventListener('abort',dispose); dialog.remove();};
      document.body.append(dialog);
      return {dialog,error};
    }

    const policies = {
      default:'默认 · 私聊、@ 或回复',
      active:'积极参与',
      silent:'仅收件',
      paused:'暂停唤醒',
      external:'交给外部接管',
    };
    function policyRow(a, scope) {
      const choice = node('select');
      choice.setAttribute('aria-label',label(a.actor) + ' 的唤醒策略');
      if (scope && ['paused','external'].includes(a.policy))
        return muted('全局策略「'+policies[a.policy]+'」生效中，请先在唤醒策略中调整。');
      if (scope) choice.add(new Option('跟随全局 · ' + (a.policy==='default'?'默认':policies[a.policy]),'inherit'));
      for (const [value,name] of Object.entries(policies)) choice.add(new Option(name,value));
      let saved = choice.value = scope ? a.scopes?.[scope] || 'inherit' : a.policy;
      const notice = node('small','lc-note');
      notice.setAttribute('role','status');
      const autonomous = node('input');
      autonomous.type = 'checkbox';
      autonomous.checked = !!a.self_manage;
      const expected = node('input');
      expected.type = 'checkbox';
      expected.checked = a.expected_replies === true;
      expected.setAttribute('aria-label', label(a.actor) + ' 的精确短答唤醒');
      choice.onchange = autonomous.onchange = expected.onchange = async () => {
        choice.disabled = autonomous.disabled = expected.disabled = true;
        notice.textContent = '正在保存…';
        try {
          await read('set_policy',{agent_id:a.agent_id,policy:choice.value,
            ...(scope ? {scope_id:scope} : {self_manage:autonomous.checked,expected_replies:expected.checked})});
          if (scope && choice.value === 'inherit') delete a.scopes?.[scope];
          else if (scope) (a.scopes ||= {})[scope] = choice.value;
          else { a.policy = choice.value; a.self_manage = autonomous.checked; a.expected_replies = expected.checked; }
          saved = choice.value;
          notice.className = 'lc-note';
          notice.textContent = '已保存';
        } catch (err) {
          choice.value = saved;
          autonomous.checked = !!a.self_manage;
          expected.checked = a.expected_replies === true;
          notice.className = 'lc-error';
          notice.textContent = err.message;
        } finally { choice.disabled = autonomous.disabled = expected.disabled = false; }
      };
      return panel('div','lc-policy',choice,!scope && panel('label','lc-auto',
        autonomous,muted('允许此 Agent 自行调整各聊天的参与方式')),
        !scope && panel('label','lc-auto',expected,
          muted('精确短答唤醒 · 仅当被提问者的回复与 Agent 发问时声明的短答完全一致，才可在群里免 @ 唤醒。')),notice);
    }
    function policiesDialog() {
      const {dialog} = popup('Agent 唤醒策略');
      dialog.append(muted('设置每个 Agent 的默认策略。单个聊天可在成员设置中另行选择。'));
      for (const a of agents) dialog.append(panel('div','lc-card',member(a.actor),policyRow(a)));
      dialog.showModal();
    }
    function membersDialog(s) {
      const group = s.kind === 'group';
      const {dialog,error} = popup(group ? '群成员与唤醒策略' : '私聊设置');
      dialog.append(muted('这里的唤醒策略只应用于当前聊天。'));
      function command(text, action, args, question, cls) {
        const b = button(text,null,cls);
        if (action === 'invite_member') args.idempotency_key = client.uid();
        b.onclick = task(b,error,async () => {
          if (question && !window.confirm(question)) return;
          await read(action,{scope_id:s.scope_id,...args});
          if (signal.aborted) return;
          if (action === 'leave_group') drafts.delete(s.scope_id);
          await show(action === 'leave_group' ? undefined : s.scope_id,true);
        });
        return b;
      }
      for (const {actor,permissions,revision} of s.members) {
        const tools = node('div','desk-controls');
        const a = agentFor(actor);
        if (a && client.canChat(a.agent_id)) {
          const settings=button('设置',()=>{
            dialog.close();
            actions.settings(a);
          },'desk-link');
          settings.setAttribute('aria-label','设置 '+label(actor));
          tools.append(settings);
        }
        if (group && !same(actor,me)) {
          tools.append(button('私聊',()=>{dialog.close();rail.direct(actor);},'desk-link'));
          if (s.permissions.includes('manage') && permissions?.includes('read')) {
            const muted = !permissions.includes('send');
            const rights = muted ? [...permissions,'send'] : permissions.filter(p => p!=='send');
            tools.append(command(muted?'取消禁言':'禁言','set_member_permissions',
              {actor,permissions:rights,expected_revision:revision},null,'desk-link'));
          }
          if (s.permissions.includes('remove')) tools.append(command('移除','remove_member',
            {actor},'将「'+label(actor)+'」移出群聊？','desk-link lc-danger'));
        }
        const row = panel('div','lc-line',member(actor,permissions && !permissions.includes('send') ? '已禁言' : ''),tools);
        dialog.append(panel('div','lc-card',row,a && policyRow(a,s.scope_id)));
      }
      if (group && s.permissions.includes('invite')) {
        const invitees = agents.filter(a => !s.members.some(m => same(a.actor,m.actor)));
        if (invitees.length) dialog.append(node('h3','section-label','邀请入群'));
        for (const {actor} of invitees) {
          dialog.append(panel('div','lc-line',member(actor),command('邀请','invite_member',{actor})));
        }
      }
      if (group) dialog.append(command('退出群聊','leave_group',{},'确认退出「'+title(s)+'」？','desk-link lc-danger'));
      dialog.showModal();
    }

    function startGroup() {
      const {dialog}=popup('新建群聊');
      dialog.classList.add('lc-builder');
      const form = node('form','lc-new');
      const input = node('input');
      input.placeholder = '例如 Loom 开发组';
      input.maxLength = 200;
      input.id = 'chat-group-title';
      const query = node('input');
      query.type = 'search';
      query.placeholder = '搜索 Agent';
      query.setAttribute('aria-label','搜索群成员');
      const roster = node('fieldset','lc-roster');
      const legend = node('legend','', '选择成员');
      roster.append(legend);
      const selected = new Map();
      const create = node('button','desk-button primary','创建群聊');
      create.type = 'submit';
      let busy = false, receipt;
      const preview = node('span','lc-group-preview');
      const fallback = () => Array.from(selected.values()).map(label).join('、').slice(0,200);
      function update() {
        create.disabled = busy || !selected.size;
        legend.textContent = selected.size ? '已选 '+selected.size+' 位成员' : '选择成员';
        input.placeholder = fallback() || '群名称（可选）';
        preview.replaceChildren(faces({members:[...selected.values()].map(actor=>({actor}))}));
      }
      query.oninput = () => {
        const term = query.value.trim().toLowerCase();
        for (const item of roster.querySelectorAll('label')) item.hidden = !item.textContent.toLowerCase().includes(term);
        roster.classList.toggle('lc-no-match', !roster.querySelector('label:not([hidden])'));
      };
      for (const a of agents) {
        const check = node('input');
        check.type = 'checkbox';
        check.setAttribute('aria-label',label(a.actor));
        check.onchange = () => {
          if (check.checked) selected.set(a.agent_id,a.actor);
          else selected.delete(a.agent_id);
          update();
        };
        roster.append(panel('label','lc-pick',member(a.actor),check));
        if (same(a.actor,peer)) {check.checked=true;selected.set(a.agent_id,a.actor);}
      }
      if (!agents.length) roster.append(noAgents());
      input.oninput = update;
      update();
      const error = errorBox();
      input.setAttribute('aria-label','群名称');
      form.append(panel('label','lc-field',preview,input),query,roster,
        error,panel('div','dialog-actions',muted('你会自动加入群聊'),button('取消',() => dialog.close()), create));
      form.onsubmit = async event => {
        event.preventDefault();
        if (create.disabled) return;
        busy = roster.disabled = input.disabled = true;
        error.textContent = '';
        update();
        try {
          const args = {title:input.value.trim() || fallback(),members:[...selected.values()]};
          const signature = JSON.stringify(args);
          if (receipt?.signature !== signature) receipt = {signature,key:client.uid()};
          const group = await read('create_group',{...args,idempotency_key:receipt.key});
          if (!signal.aborted) { dialog.close(); await show(group.scope_id); }
        } catch (e) {
          if (!signal.aborted) error.textContent = e.message;
        } finally {
          busy = roster.disabled = input.disabled = false;
          update();
        }
      };
      dialog.append(form);
      dialog.showModal();
      input.focus();
    }
    function noAgents() {
      return panel('div','lc-line',muted('还没有可用的 Agent。'),button('新建 Agent',() => {overlay?.abort();client.createPerson();}));
    }
    const colors = ['#087969','#9b4786','#435bac','#9f5431','#7062b9','#26738c'];
    const palette = new Map(agents.map((a,i)=>[key(a.actor),colors[i%colors.length]]));
    function renderBubble(m,{messages,lines},actions) {
      const mine = same(m.author,me);
      const box = node('div','lc-bubble');
      const quote = messages.get(m.reply_to_message_id);
      if (quote) {
        const jump = button(label(quote.author)+' · '+textOf(quote).slice(0,130),()=>{
          const line = lines.get(quote.message_id);
          line?.scrollIntoView({block:'center'});
          line?.focus({preventScroll:true});
        },'lc-quote');
        box.append(jump);
      }
      else if (m.reply_to_message_id) box.append(node('div','lc-quote','回复了一条较早的消息'));
      const mentions = new Map((m.mentions||[]).map(a=>['@'+label(a),a]));
      const text = textOf(m);
      for (const token of mentions.keys()) {
        if (!text.includes(token)) box.append(node('span','lc-mentions',token+' '));
      }
      let start=0;
      for (const match of text.matchAll(/@[^\s@，。！？、：；,;!?]+/gu)) {
        if (!mentions.has(match[0])) continue;
        box.append(text.slice(start,match.index),node('span','lc-mentions',match[0]));
        start=match.index+match[0].length;
      }
      box.append(text.slice(start));
      const time = messageTime(m.created_at);
      const tools = panel('div','lc-byline',node('strong','',label(m.author)),time);
      if (actions?.reply) {
        tools.append(button('回复',actions.reply,'desk-link'));
        if (!mine && actions.mention) tools.append(button('@',actions.mention,'desk-link'));
      }
      let face;
      if (actions?.direct && !mine && agentFor(m.author)) {
        face=button('',()=>rail.direct(m.author),'lc-to-dm');
        face.title='私聊 '+label(m.author);
        face.setAttribute('aria-label',face.title);
        face.append(avatar(m.author));
      } else if (!mine) face=avatar(m.author);
      const line = panel('article','lc-line-msg'+(mine?' lc-self':''),face,panel('div','lc-txt',tools,box));
      line.style.setProperty('--lc-author',palette.get(key(m.author))||'var(--secondary)');
      line.tabIndex=-1;
      line.dataset.mid=m.message_id;
      lines.set(m.message_id,line);
      return line;
    }
    function contacts(address,directPeer,root,feed,onClose) {
      // Only a human viewer can follow a receipt or an existing Agent pair.
      // Opening a dialog never changes the current room.
      const inspectors = new Set();
      const contactLines=new Map();
      function receipts(entries,anchors) {
        const byPosition=new Map();
        for (const e of entries) {
          const source=address.agent_id ? e.source_message_id : e.source_position;
          if (!byPosition.has(source)) byPosition.set(source,[]);
          byPosition.get(source).push(e);
        }
        let changed=false;
        for (const [position,anchor] of anchors) {
          const data=byPosition.get(position)||[];
          const old=contactLines.get(position);
          const signature=data.map(e=>e.id).join(',');
          if (signature===(old?.signature||'') && (!old || old.box.isConnected)) continue;
          changed=true;
          old?.box.remove();
          if (old) for (const viewer of inspectors) {
            if (old.signature.split(',').includes(viewer.dataset.rootContact) &&
                !data.some(e=>e.id===viewer.dataset.rootContact)) viewer.close();
          }
          if (!data.length) {contactLines.delete(position);continue;}
          const box=panel('div','lc-contacts-sent',contactRows(data));
          contactLines.set(position,{box,signature});
          anchor?.after(box);
        }
        return changed;
      }
      function contactRows(entries, route={path:[]}) {
        const out=document.createDocumentFragment();
        let previous, row, peers;
        for (const e of entries) {
          if (!previous || !same(previous.from,e.from) ||
              Date.parse(e.created_at)-Date.parse(previous.created_at)>60000) {
            row=panel('div','lc-contact',messageTime(e.created_at),node('span','lc-contact-source',label(e.from)),'已发消息给');
            out.append(row);
            peers=new Map();
          }
          previous=e;
          const seen=peers.get(key(e.to));
          if (seen) {
            seen.count++;
            seen.text.textContent=label(e.to)+' · '+seen.count+' 条';
            seen.target.setAttribute('aria-label',seen.target.title+'，共 '+seen.count+' 条');
            continue;
          }
          if (peers.size) row.append(node('span','','、'));
          const target=button('',()=>inspect(e,{...route,path:[...route.path,e.id]}),'lc-contact-peer');
          const text=node('span','',label(e.to));
          target.append(avatar(e.to),text);
          target.title='查看 '+label(e.from)+' 和 '+label(e.to)+' 的单聊 · '+messageTime(e.created_at).title;
          target.setAttribute('aria-label',target.title);
          target.setAttribute('aria-haspopup','dialog');
          peers.set(key(e.to),{target,text,count:1});
          row.append(target);
        }
        return out;
      }
      function inspect(entry, route) {
        const {path,peer_scope}=route;
        const latest=path.length===0;
        const {dialog:viewer,error}=popup(label(entry.from)+' 和 '+label(entry.to)+' 的单聊');
        viewer.classList.add('lc-inspector');
        const aborter=new AbortController();
        const watching=AbortSignal.any([signal,aborter.signal]);
        const person=a=>panel('span','lc-watch-person',avatar(a),node('strong','',label(a)));
        const title=panel('div','lc-watch-pair',person(entry.from),node('span','lc-watch-arrow','⇄'),person(entry.to));
        const stage=node('div','lc-feed lc-watch-feed');
        stage.setAttribute('role','region');
        stage.tabIndex=0;
        stage.setAttribute('aria-label','单聊记录，只读');
        const back=button(latest?'最新消息':'回到联络处',()=>latest?load():center(),'lc-watch-back');
        const close=button('关闭聊天',()=>viewer.close(),'lc-watch-close');
        const footer=panel('div','lc-watch-tools',muted('只读'),back,close);
        const earlier=button('查看更早的消息',()=>load('earlier'),'lc-history');
        const later=button('查看更多消息',()=>load('later'),'lc-history');
        const header=panel('div','lc-watch-head',title);
        viewer.replaceChildren(header,stage,error,footer);
        const log={messages:new Map(),lines:new Map()}, links=new Map();
        let anchor, first, last, pending=false, hasLater=false;
        function center() {
          if (latest) {stage.scrollTop=stage.scrollHeight;return;}
          const selected=stage.querySelector('.lc-at-contact');
          if (!selected) return;
          stage.scrollTop+=selected.getBoundingClientRect().top-stage.getBoundingClientRect().top
            - Math.max(12,(stage.clientHeight-selected.offsetHeight)/2);
        }
        function render(direction, more) {
          const keep=direction==='earlier'?stage.querySelector('article'):null;
          const top=keep?.getBoundingClientRect().top;
          const scroll=stage.scrollTop;
          const list=[...log.messages.values()].sort((a,b)=>a.position-b.position);
          first=list[0].position;
          last=list.at(-1).position;
          const body=document.createDocumentFragment();
          if (first>1) body.append(earlier);
          let previous;
          for (const m of list) {
            const stamp=stampOf(m.created_at,previous);
            if (stamp) body.append(stamp);
            previous=m.created_at;
            const line=renderBubble(m,log);
            if (!latest && m.position===anchor) {
              line.classList.add('lc-at-contact');
              line.querySelector('.lc-byline').append(node('small','lc-watch-here','联络时刻'));
            }
            body.append(line);
            if (links.has(m.position) && path.length+Number(!!peer_scope)<6)
              body.append(contactRows(links.get(m.position),route));
          }
          if (direction!=='earlier') hasLater=more;
          later.textContent=hasLater?'查看更多消息':'刷新消息';
          if (!latest || hasLater) body.append(later);
          stage.replaceChildren(body);
          if (!direction) center();
          else if (keep) {
            const line=log.lines.get(keep.dataset.mid);
            stage.scrollTop=scroll+line.getBoundingClientRect().top-top;
          } else stage.scrollTop=scroll;
          back.disabled=false;
        }
        async function load(direction) {
          if (pending || watching.aborted) return;
          pending=earlier.disabled=later.disabled=true;
          stage.setAttribute('aria-busy','true');
          error.textContent='';
          try {
            let cursor=direction==='earlier'?Math.max(0,first-41):direction==='later'?last:undefined;
            const stop=direction==='earlier'?first-1:undefined;
            let page;
            do {
              const args={...address,...route,after:cursor,limit:stop?stop-cursor:41};
              page=await client.request('chat',{signal:watching,body:{action:'inspect_contact',arguments:args}});
              if (watching.aborted || !viewer.open) return;
              if (!same(entry.from,page.from) || !same(entry.to,page.to)) throw Error('联系人已变化');
              anchor=page.anchor_position;
              if (!direction) {log.messages.clear();log.lines.clear();links.clear();}
              for (const m of page.messages) log.messages.set(m.message_id,m);
              for (const e of page.contacts||[]) {
                if (!links.has(e.source_position)) links.set(e.source_position,[]);
                const group=links.get(e.source_position);
                if (!group.some(x=>x.id===e.id)) group.push(e);
              }
              const next=page.messages.at(-1)?.position;
              if (!stop || !page.has_more || !(next>cursor)) break;
              cursor=next;
            } while (cursor<stop);
            if (!log.messages.size) throw Error('暂无记录');
            render(direction,page.has_more);
          } catch {
            if (watching.aborted) return;
            log.messages.clear();log.lines.clear();links.clear();
            for (const child of inspectors) if(child!==viewer && (latest ?
              child.dataset.peerScope===peer_scope : child.dataset.parentPath?.split('/').includes(entry.id))) child.close();
            back.disabled=true;
            stage.replaceChildren(muted('暂时无法查看这段单聊，请确认查看权限或稍后重试。'),
              button('重试',()=>load(),'lc-history'));
          } finally {
            pending=earlier.disabled=later.disabled=false;
            stage.removeAttribute('aria-busy');
          }
        }
        inspectors.add(viewer);
        if (peer_scope) viewer.dataset.peerScope=peer_scope;
        else viewer.dataset.rootContact=path[0];
        viewer.dataset.parentPath=path.slice(0,-1).join('/');
        viewer.addEventListener('close',()=>{
          aborter.abort();
          inspectors.delete(viewer);
          if (!inspectors.size && !signal.aborted) onClose?.();
        },{once:true});
        back.disabled=true;
        stage.append(muted(latest?'正在读取最新消息…':'正在定位联络时的消息…'));
        viewer.showModal();
        load();
      }
      // One directory for the current Agent, independent of how far the
      // human has paged back. No message bodies until a person is selected.
      function peerDirectory() {
        const toggle=button('',event=>{
          if (event.detail && hovered) {hovered=false;return;}
          expand(list.inert);
        },'lc-peers-toggle');
        const list=node('div','lc-peer-list');
        list.id='chat-peer-list';
        list.setAttribute('role','group');
        list.setAttribute('aria-label','最近联络的 Agent');
        toggle.setAttribute('aria-controls',list.id);
        const currentAgent=node('span','lc-peer-current');
        const bar=panel('div','lc-peers',currentAgent,node('span','lc-watch-arrow','⇄'),
          panel('div','lc-peer-hub',toggle,list));
        let hovered=false, signature, next=0, fetching=false, queued=false, leave;
        function expand(open) {
          clearTimeout(leave);
          if (!open) hovered=false;
          if (open && list.inert) list.scrollTop=0;
          list.inert=!open;
          toggle.setAttribute('aria-expanded',String(open));
        }
        expand(false);
        bar.onpointerenter=e=>{
          if (e.pointerType!=='mouse') return;
          clearTimeout(leave);
          if (list.inert) {hovered=true;expand(true);}
        };
        bar.onpointerleave=e=>{
          if (e.pointerType==='mouse' && (hovered || !list.contains(document.activeElement)))
            leave=setTimeout(()=>expand(false),55);
        };
        bar.onfocusout=e=>{if (!bar.contains(e.relatedTarget)) expand(false);};
        document.addEventListener('pointerdown',e=>{if(!bar.contains(e.target)) expand(false);},{signal});
        document.addEventListener('keydown',e=>{
          if (e.key==='Escape' && !list.inert) {
            e.preventDefault();
            const focused=bar.contains(document.activeElement);
            expand(false);
            if (focused) toggle.focus({preventScroll:true});
          }
        },{signal});
        bar.onkeydown=e=>{
          if (e.key!=='ArrowDown' && e.key!=='ArrowUp') return;
          e.preventDefault();
          expand(true);
          const items=[...list.children];
          const current=items.indexOf(document.activeElement);
          const index=e.key==='ArrowDown'?current+1:current<=0?items.length-1:current-1;
          items[index%items.length]?.focus();
        };
        function paint(entries) {
          const people=rail.personDirectory(rail.snapshot());
          const peers=entries.filter(e=>same(e.from,directPeer) && people.agentFor(e.to));
          const live=new Set(peers.map(e=>e.id));
          for (const v of inspectors) if (v.dataset.peerScope && !live.has(v.dataset.peerScope)) v.close();
          const portraits=new Map(client.listAgents().map(a=>[a.id,a.webui?.avatar?.preset]));
          const describe=actor=>[people.label(actor),portraits.get(people.agentFor(actor)?.agent_id)];
          const current=JSON.stringify([describe(directPeer),peers.map(p=>[p.id,describe(p.to)])]);
          if (current===signature) return;
          signature=current;
          if (!peers.length) {expand(false);bar.remove();return;}
          const stack=node('span','lc-peer-stack');
          for (const e of peers.slice(0,4)) stack.append(people.avatar(e.to));
          if (peers.length>4) stack.append(node('small','','+'+(peers.length-4)));
          const name=actor=>node('span','lc-peer-name',people.label(actor));
          toggle.setAttribute('aria-label','查看'+people.label(directPeer)+'与 '+peers.length+' 位 Agent 的单聊');
          currentAgent.replaceChildren(people.avatar(directPeer),name(directPeer));
          toggle.replaceChildren(stack);
          if (peers.length===1) toggle.append(name(peers[0].to));
          const focused=document.activeElement?.dataset.peer;
          list.replaceChildren(...peers.map((e,i)=>{
            const option=button('',()=>{
              expand(false);
              toggle.focus({preventScroll:true});
              inspect(e,{peer_scope:e.id,path:[]});
            },'lc-peer-option');
            option.dataset.peer=e.id;
            option.style.setProperty('--peer-index',Math.min(i,4));
            option.setAttribute('aria-haspopup','dialog');
            option.append(people.avatar(e.to),name(e.to));
            return option;
          }));
          if (!bar.parentElement) {
            const pinned=feed && feed.scrollHeight-feed.clientHeight-feed.scrollTop<60 && !inspectors.size;
            root.prepend(bar);
            if (pinned) feed.scrollTop=feed.scrollHeight;
          }
          if (focused) [...list.children].find(b=>b.dataset.peer===focused)?.focus({preventScroll:true});
        }
        // Piggyback on the visible room refresh. A new receipt invalidates
        // the list immediately, unrelated incoming DMs need no extra timer.
        return async function update(force=false) {
          if (signal.aborted || (!force && Date.now()<next)) return;
          if (fetching) {queued=true;return;}
          fetching=true;
          next=Date.now()+20000;
          try {
            // A native input can have several private handoffs and no visible reply.
            // Fetch only receipt metadata, never peer messages, until the user opens it.
            const timeline=el('messages');
            const inputs=address.agent_id ? Array.from(timeline.querySelectorAll('.message-user[data-message-id]')) : [];
            const first=force?0:Math.max(0,inputs.length-100);
            for(let i=first;i<inputs.length || i===0;i+=100) {
              const anchors=new Map(inputs.slice(i,i+100).map(row=>[row.dataset.messageId,row]));
              const args=anchors.size ? {...address,source_message_ids:[...anchors.keys()]} : address;
              const result=await read('contact_peers',args);
              if(signal.aborted || !rail.snapshot()) return;
              paint(result.peers);
              if(anchors.size && Array.from(anchors.values()).every(node=>node.isConnected)) {
                const scroll=el('conversation-scroll');
                const follow=scroll.scrollHeight-scroll.clientHeight-scroll.scrollTop<48;
                if(receipts(result.contacts || [],anchors) && follow) scroll.scrollTop=scroll.scrollHeight;
              }
            }
          } catch {
            if (!signal.aborted) {
              expand(false);bar.remove();signature=undefined;
              if(address.agent_id){
                for(const {box} of contactLines.values()) box.remove();
                contactLines.clear();
              }
              for (const v of inspectors) if (address.agent_id || v.dataset.peerScope) v.close();
            }
          } finally {
            fetching=false;
            if (queued) {queued=false;update(true);}
          }
        };
      }
      return {inspectors,receipts,contactLines,
        updatePeers:data.can_inspect && directPeer && agentFor(directPeer) ? peerDirectory() : null};
    }
    function delegate(directPeer,chName,prompt,blocked,sync) {
      const peers = agents.filter(a=>!same(a.actor,directPeer));
      if (peers.length && agentFor(directPeer)) {
        const access = button('',()=>{
          if (blocked()) return;
          const {dialog}=popup('请'+chName+'联系其他 Agent');
          dialog.append(muted('选好联系人后，补充要说的内容再发送。同一账号下的管理员可从联络记录只读查看双方的单聊。'));
          for (const {actor} of peers) {
            const b=button('',()=>{
              const prefix='请你私聊「'+label(actor)+'」，';
              if (!prompt.value.startsWith(prefix)) prompt.value=prefix+prompt.value;
              dialog.close();
              sync();
              prompt.focus();
              prompt.setSelectionRange(prompt.value.length,prompt.value.length);
            },'lc-item');
            b.append(avatar(actor),node('strong','',label(actor)));
            dialog.append(b);
          }
          dialog.showModal();
        },'lc-access');
        access.classList.add('lc-delegate');
        access.append(node('span','','请 TA 联络'));
        access.title='请 TA 联系其他 Agent';
        access.setAttribute('aria-label',access.title);
        return access;
      }
    }
    if (mode==='inspect') {
      const input=el('prompt');
      const requestContact=delegate(peer.actor,peer.name,input,()=>input.disabled,
        ()=>input.dispatchEvent(new Event('input')));
      if(requestContact) el('native-contact').append(requestContact);
      return contacts({agent_id:peer.agent_id},peer.actor,el('native-peers')).updatePeers;
    }
    if (mode==='rules') return policiesDialog();
    if (mode==='group') return startGroup();
    if (!id) {
      const root = node('section','lc-directory');
      const people = node('div','lc-contacts');
      root.append(node('h2','','开始聊天'),muted('选择一位 Agent 私聊，或邀请多位成员一起讨论。'));
      for (const {actor} of agents) {
        const b = button('',()=>rail.direct(actor),'lc-item');
        b.append(avatar(actor),node('strong','',label(actor)));
        people.append(b);
      }
      if (agents.length) root.append(people,button('新建群聊',rail.newGroup,'desk-button primary'));
      else root.append(noAgents());
      return [root];
    }

    const room = data.scopes.find(s=>s.scope_id===id) || await read('get_scope',{scope_id:id});
    signal.throwIfAborted();
    const group = room.kind === 'group';
    const root = node('section','lc-room');
    let chName = title(room);
    const directPeer = !group && others(room)[0];
    const archived=!group && (room.native_agent_id || rail.nativeAgent(directPeer));
    const heading = button('',() => membersDialog(room),'lc-title');
    function paintHeading() {
      heading.replaceChildren(faces(room),node('strong','',chName));
      if (group) heading.append(muted(count(room)));
    }
    paintHeading();
    const settings = button('',() => membersDialog(room),'icon-button lc-more');
    settings.append(node('span','','•••'));
    settings.title=group?'群成员与设置':'私聊设置';
    settings.setAttribute('aria-label',settings.title);
    el('chat-heading').replaceChildren(heading,settings);
    if (!group) {
      const create = button('',()=>dialog('group',directPeer),'icon-button lc-expand');
      create.title='邀请其他 Agent 建群';
      create.setAttribute('aria-label',create.title);
      create.append(el('chat-new-group').querySelector('svg').cloneNode(true));
      settings.before(create);
    }
    rail.opened(id);
    rail.paint();
    // A room's audience can change on another tab. Rebuild controls from
    // authoritative membership, without reloading on ordinary messages.
    const roster = s => JSON.stringify([s.title,s.permissions,s.members,s.native_agent_id,!!(!group && rail.nativeAgent(directPeer))]);
    const membership=roster(room);
    const peopleKey = () => {
      const people=new Map(rail.snapshot()?.agents.map(a=>[key(a.actor),a]));
      const agents=new Map(client.listAgents().map(a=>[a.id,a]));
      return JSON.stringify(others(room).map(actor=>{
        const person=people.get(key(actor));
        const agent=person && agents.get(person.agent_id);
        return [person?.agent_id,person?.name,agent?.webui?.avatar?.preset];
      }));
    };
    let lastPeople = peopleKey();
    rail.watch(latest=>{
      if (signal.aborted) return;
      if (!latest) show(undefined,true);
      else if (roster(latest)!==membership || rail.snapshot().can_inspect!==data.can_inspect) show(id,true);
      else {
        const nextPeople=peopleKey();
        if (lastPeople===nextPeople) return;
        lastPeople=nextPeople;
        ({nameOf:titleFor,agentFor,label,avatar,others,title,faces}=rail.personDirectory(rail.snapshot()));
        chName=title(room);
        paintHeading();
        syncSettings();
        feed.setAttribute('aria-label',chName+' 聊天记录');
        if (!group) prompt.placeholder='给 '+chName+' 发消息';
        if (empty.isConnected) welcome();
        for (const [key,message] of messages) {
          const old=lines.get(key);
          if (old && !same(message.author,me)) old.replaceWith(bubble(message));
        }
        tags();
      }
    });
    const feed = node('div','lc-feed');
    feed.setAttribute('role','log');
    feed.setAttribute('aria-label',chName + ' 聊天记录');
    feed.tabIndex = 0;
    const empty = node('div','lc-welcome');
    const messages = new Map();
    const notice = errorBox();
    const form = node('form','lc-composer');
    const composeError = errorBox();
    const receipt = node('div','lc-receipt');
    receipt.setAttribute('role','status');
    const prompt = node('textarea');
    prompt.id = 'chat-message';
    prompt.setAttribute('aria-label','聊天消息');
    prompt.rows = 1;
    prompt.placeholder = group ? '发消息，@ 提及成员' : '给 '+chName+' 发消息';
    const send = node('button','lc-send','↑');
    send.setAttribute('aria-label','发送');
    send.title = 'Enter 发送 · Shift + Enter 换行';
    send.type = 'submit';
    const draft = drafts.get(id) || {body:'',mentions:[],reply:null};
    drafts.set(id,draft);
    prompt.value = draft.body;
    const chips = node('div','lc-chips');
    const picker = node('div','compose-picker');
    picker.hidden = true;
    let busy = false;
    const capable = !archived && room.permissions.includes('send');
    function sync() {
      draft.body = prompt.value;
      send.disabled = busy || !capable || !prompt.value.trim();
      prompt.style.height = 'auto';
      prompt.style.height = Math.min(152,prompt.scrollHeight) + 'px';
    }
    function tags() {
      chips.replaceChildren();
      function chip(text,remove) {
        const b = button(text+' ×',() => {
          if (!busy) {remove();tags();prompt.focus();}
        },'desk-link lc-chip');
        b.title = '取消 ' + text;
        chips.append(b);
      }
      if (draft.reply) chip('回复 '+label(draft.reply.author)+' · '+textOf(draft.reply).slice(0,50),() => draft.reply=null);
      for (const actor of draft.mentions) chip('@'+label(actor),() => {
        draft.mentions=draft.mentions.filter(a => !same(actor,a));
      });
    }
    function mention(actor) {
      if (busy || !capable) return;
      if (!draft.mentions.some(a => same(a,actor))) draft.mentions.push(actor);
      picker.hidden = true;
      tags();
      prompt.focus();
    }
    let pick = 0;
    function suggest(forced = false) {
      picker.replaceChildren();
      picker.hidden = true;
      if (!group || busy || !capable || prompt.selectionStart !== prompt.selectionEnd) return;
      const pos = prompt.selectionStart;
      const word = /(?:^|\s)@([^\s@]*)$/.exec(prompt.value.slice(0,pos));
      if (!word && !forced) return;
      const query = word?.[1].toLowerCase() || '';
      const choices = others(room).filter(a => label(a).toLowerCase().includes(query) && !draft.mentions.some(t => same(t,a)));
      for (const actor of choices) {
        const b = button('',() => {
          if (word) prompt.setRangeText('',pos-word[1].length-1,pos,'end');
          mention(actor);
          sync();
        },'quick-item');
        b.append(member(actor));
        b.onpointerdown = e => e.preventDefault();
        picker.append(b);
      }
      if (!choices.length) return;
      pick = 0;
      picker.children[0].setAttribute('aria-selected','true');
      picker.hidden = false;
    }
    const at = button('@',() => {
      prompt.focus();
      if (picker.hidden) suggest(true);
      else picker.hidden = true;
    },'lc-access');
    at.title='@ 提及';
    at.setAttribute('aria-label',at.title);
    at.onpointerdown = e => e.preventDefault();
    prompt.oninput = event => {sync(); if (!event.isComposing) suggest();};
    prompt.oncompositionend = () => suggest();
    prompt.onblur = () => {picker.hidden = true;};
    prompt.onclick = () => suggest();
    prompt.onkeydown = event => {
      if (event.isComposing) return;
      if (!picker.hidden) {
        if (event.key === 'Escape') {picker.hidden = true; return;}
        if (['ArrowUp','ArrowDown'].includes(event.key)) {
          event.preventDefault();
          const list = picker.children;
          list[pick].removeAttribute('aria-selected');
          pick = (pick + list.length + (event.key==='ArrowUp'?-1:1))%list.length;
          list[pick].setAttribute('aria-selected','true');
          list[pick].scrollIntoView({block:'nearest'});
          return;
        }
        if (event.key === 'Enter' || event.key === 'Tab') {
          event.preventDefault();
          picker.children[pick].click();
          return;
        }
      }
      if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault();
        form.requestSubmit();
      }
    };
    function allMentions() {
      const selected = new Map(draft.mentions.map(a => [key(a),a]));
      // Pasted mentions must identify one member. Two equal display names
      // require the picker, which carries the complete actor reference.
      const members = others(room);
      const names = members.map(a => agentFor(a) ? titleFor(agentFor(a)) : a.subject);
      for (const token of prompt.value.matchAll(/(?:^|\s)@([^\s@，。！？、：；,;!?]+)/gu)) {
        const indexes = names.map((s,i) => s===token[1]?i:-1).filter(i => i>=0);
        if (indexes.length > 1) throw new Error('有同名成员，请用「@ 提及」选择具体成员。');
        if (indexes.length) {
          const actor = members[indexes[0]];
          selected.set(key(actor),actor);
        }
      }
      return [...selected.values()];
    }

    const lines = new Map();
    const older = node('button','lc-history','查看更早的消息');
    older.type='button';
    const reading=draft.reading;
    let before=reading && !reading.following ? reading.before : Math.max(0,Number(room.last_position || 0)-50);
    if (before>0) feed.append(older);
    function bubble(m) {
      return renderBubble(m,{messages,lines},{
        direct:group, mention:group && (()=>mention(m.author)),
        reply:capable && (()=>{if (!busy) {draft.reply=m;tags();prompt.focus();}}),
      });
    }
    const {inspectors,receipts,contactLines,updatePeers}=contacts({scope_id:id},directPeer,root,feed,track);
    function syncContacts(page,low,high) {
      if(!page.contacts) return false;
      const anchors=new Map();
      for(const m of messages.values()){
        if(m.position>=low && m.position<=high) anchors.set(m.position,lines.get(m.message_id));
      }
      return receipts(page.contacts,anchors);
    }
    function historyPage(after,limit,low) {
      const args={scope_id:id,after,limit};
      if (data.can_inspect) args.activity_from=low;
      return read('read_history',args);
    }
    function welcome() {
      empty.replaceChildren(faces(room),node('strong','',chName),
        muted(group?'选一位成员开启讨论。默认情况下，Agent 被提及或收到回复时才会参与。':'发一条消息，开始与 '+chName+' 的对话。'));
      if (group && capable) {
        const bar = node('div','desk-controls');
        for (const actor of others(room)) {
          const b = button('@'+label(actor),() => mention(actor));
          b.prepend(avatar(actor));
          bar.append(b);
        }
        empty.append(bar);
      }
      feed.append(empty);
    }
    const candidates=()=>others(room).map(agentFor).filter(a=>a && client.canChat(a.agent_id));
    function notify(text,failed) {
      if (signal.aborted) return;
      if (failed) { composeError.textContent=text; return; }
      clearTimeout(receiptTimer);
      receipt.textContent=text;
      receiptTimer=setTimeout(()=>receipt.replaceChildren(),3600);
    }
    // These are private controls for the administrator, never Chat messages.
    const approvals=node('aside','lc-requests');
    approvals.setAttribute('aria-label','当前聊天的授权申请');
    approvals.setAttribute('aria-live','polite');
    let checking=false, revision=0;
    const cards=new Map();
    function approvalCard(call, agent) {
      const info=access.summary(call.access_review);
      const error=errorBox();
      const approve=button('放行',()=>decide(true),'desk-button primary');
      const reject=button('拒绝本次',()=>decide(false));
      const reason=node('input','');
      reason.maxLength=240;
      reason.placeholder='只写操作边界，请勿填写凭据';
      reason.setAttribute('aria-label','拒绝理由');
      reason.oninput=()=>{ approve.disabled=!!reason.value.trim(); };
      const note=panel('details','lc-denial',node('summary','','给 Agent 的拒绝理由（可选）'),reason);
      const row=panel('article','lc-request',
        panel('div','lc-request-body',
          panel('div','lc-request-title',avatar(agent.actor),node('strong','',label(agent.actor)+' 申请使用 '+info.resource)),
          node('div','',[info.host, info.actions].filter(Boolean).join(' · ')),
          call.access_review.reason && muted('申请原因 · '+call.access_review.reason),
          node('small','lc-request-effect',info.effect),note,error),
        panel('div','lc-request-controls',reject,approve));
      async function decide(allow) {
        if (signal.aborted || !row.isConnected || reject.disabled || (allow && approve.disabled) || !access.available() ||
            !candidates().some(a=>a.agent_id===call.agent_id)) return;
        approve.disabled=reject.disabled=reason.disabled=true;
        error.replaceChildren();
        try {
          await client.request('tool-calls/'+encodeURIComponent(call.id)+'/approval',{
            method:'POST',signal,body:{allow,arguments:call.arguments,
              ...(!allow && reason.value.trim() ? {reason:reason.value.trim()} : {})},key:'approval-'+client.uid(),
          });
          if (signal.aborted || !row.isConnected) return;
          revision++; // Discard any older list still in flight.
          cards.delete(call.id);
          row.remove();
          notify(allow ? '已为此 Agent 放行' : '已拒绝本次申请');
          refresh();
        } catch (err) {
          if (!signal.aborted) error.textContent='审批未确认。'+err.message;
          reject.disabled=reason.disabled=false;
          reason.oninput();
        }
      }
      return row;
    }
    async function syncApprovals() {
      if (checking || !access.available() || !candidates().length) return;
      checking=true;
      const started=revision;
      try {
        const list=await client.request('access-requests?chat_scope='+encodeURIComponent(id),{signal});
        if (signal.aborted || !approvals.isConnected || started!==revision) return;
        const members=new Map(candidates().map(a=>[a.agent_id,a]));
        const current=new Set();
        const follow=nearEnd();
        let changed=false;
        for (const call of list) {
          const agent=members.get(call.agent_id);
          if (!agent || call.chat_scope!==id || !call.id || !call.arguments ||
              call.access_review?.actions?.length!==1) continue;
          current.add(call.id);
          const signature=JSON.stringify(call);
          const old=cards.get(call.id);
          if (old?.signature===signature) continue;
          const row=approvalCard(call,agent);
          if (old) old.row.replaceWith(row);
          else approvals.append(row);
          changed=true;
          cards.set(call.id,{row,signature});
        }
        for (const [key,{row}] of cards) {
          if (current.has(key)) continue;
          row.remove();
          cards.delete(key);
          changed=true;
        }
        if (changed && follow) feed.scrollTop=feed.scrollHeight;
      } catch (err) {
        if (err.status===403) { cards.clear(); approvals.replaceChildren(); }
        // A temporary failure must not block chat. The next history sync retries.
      } finally { checking=false; }
    }
    // Only use the current room's mapped actors. A display name never selects an Agent.
    function chatAgentActions() {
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
    }
    const actions=chatAgentActions();
    const agentSettings=actions.header();
    function syncSettings() {
      if (candidates().length) heading.after(agentSettings);
      else agentSettings.remove();
    }
    syncSettings();
    if (capable) {
      tags();sync();
      let access = group && at;
      if (!group) access=delegate(directPeer,chName,prompt,()=>busy,sync);
      form.append(picker,chips,panel('div','lc-tools',access,prompt,send));
    } else if (archived) {
      form.append(muted('这里保留了之前的聊天记录。'));
      if (archived===rail.nativeAgent(directPeer)) form.append(
        button('回到单聊',()=>client.showChat({agentId:archived,direct:true}),'desk-link'));
    } else form.append(muted('你在此聊天中没有发送权限。'));
    const jump = button('↓  最新消息',()=>{feed.scrollTop=feed.scrollHeight;track();},'lc-latest');
    jump.hidden=true;
    root.append(approvals,feed,notice,composeError,receipt,form);
    form.prepend(jump);

    let after = before, pending = false, timer, again = false, lastStamp=null, loaded=false, seen=0;
    const nearEnd=()=>feed.scrollHeight-feed.clientHeight-feed.scrollTop<60;
    function track() {
      if (signal.aborted || document.hidden || inspectors.size) return;
      if (!loaded || !feed.clientHeight) return;
      jump.hidden=nearEnd();
      draft.reading={before,top:feed.scrollTop,following:jump.hidden};
      if (jump.hidden && seen < after) rail.seen(id,seen=after);
    }
    feed.onscroll=track;
    older.onclick=task(older,notice,async()=>{
      const start=Math.max(0,before-50);
      const page=await historyPage(start,before-start,start+1);
      while (page.has_more && page.messages.length && page.messages.at(-1).position<before) {
        const pos=page.messages.at(-1).position;
        const next=await historyPage(pos,before-pos,pos+1);
        if (!(next.messages.at(-1)?.position>pos)) break;
        page.messages.push(...next.messages);
        page.contacts?.push(...(next.contacts||[]));
        page.has_more=next.has_more;
      }
      if (signal.aborted) return;
      const anchor=feed.querySelector('article');
      const top=anchor?.getBoundingClientRect().top;
      const fragment=document.createDocumentFragment();
      let prev=null;
      for (const msg of page.messages) {
        if (msg.scope_id!==id || msg.position>before || messages.has(msg.message_id)) continue;
        const stamp=stampOf(msg.created_at,prev);
        if (stamp) fragment.append(stamp);
        prev=msg.created_at;
        messages.set(msg.message_id,msg);
        fragment.append(bubble(msg));
      }
      // The old first row now has a predecessor. Re-evaluate its divider so
      // crossing a page edge never looks like a break in the conversation.
      if (prev && anchor) {
        const prior=anchor.previousElementSibling;
        if (prior?.matches('.lc-stamp')) prior.remove();
        const stamp=stampOf(anchor.querySelector('.lc-byline time')?.dateTime,prev);
        if (stamp) fragment.append(stamp);
      }
      older.after(fragment);
      syncContacts(page,start+1,before);
      before=start;
      if (!before) older.remove();
      if (anchor) feed.scrollTop+=anchor.getBoundingClientRect().top-top;
    });
    async function refresh() {
      if (signal.aborted || document.hidden) return;
      if (pending) {again=true;return;}
      pending = true;
      clearTimeout(timer);
      try {
        const low=Math.max(before+1,after-99);
        const page = await historyPage(after,100,low);
        if (signal.aborted) return;
        const follow = !loaded || (nearEnd() && !inspectors.size);
        notice.textContent = '';
        if (page.messages.length) {
          empty.remove();
          for (const msg of page.messages) {
            if (msg.position<=after || msg.scope_id!==id) continue;
            const stamp=stampOf(msg.created_at,lastStamp);
            if (stamp) feed.append(stamp);
            lastStamp=msg.created_at;
            const line=bubble(msg);
            if (loaded && follow) line.classList.add('lc-arrived');
            feed.append(line);
            messages.set(msg.message_id,msg);
            after = msg.position;
          }
          const latest=page.messages.at(-1);
          if (latest.scope_id===id) rail.received(id,latest);
          if (follow) feed.scrollTop = feed.scrollHeight;
          if (page.has_more) again=true;
        } else if (!messages.size && !empty.isConnected) welcome();
        const changed=syncContacts(page,low,after);
        if (changed && follow) feed.scrollTop=feed.scrollHeight;
        updatePeers?.(changed);
        if(!loaded && !page.has_more && reading && !reading.following) feed.scrollTop=reading.top;
        loaded=!page.has_more;
        if (loaded) syncApprovals();
        track();
      } catch (err) {
        if (!signal.aborted) {
          // A denied Chat RPC and a disconnected gateway may both surface
          // as 502. Only a fresh, authoritative membership view can tell.
          let denied = [403,404].includes(err.status);
          if (!denied && err.status === 502) {
            try {
              const current = await client.request('chat',{signal});
              denied = !current.enabled || !current.scopes.some(s=>s.scope_id===id);
            } catch { /* transient transport failure, retry below */ }
          }
          if (signal.aborted) return;
          if (denied) {
            if (el('chat-heading').contains(heading)) el('chat-heading').replaceChildren();
            for (const viewer of inspectors) viewer.close();
            approvals.remove();feed.replaceChildren();form.remove();messages.clear();lines.clear();contactLines.clear();drafts.delete(id);rail.refresh(true);
            notice.textContent = '已失去聊天访问权限。';
            return;
          }
          notice.textContent = '同步暂时中断，稍后自动重试。'+err.message;
        }
      } finally {
        pending = false;
        if (!signal.aborted && form.parentElement) timer = setTimeout(refresh,again?40:2200);
        again = false;
      }
    }
    let receiptTimer;
    signal.addEventListener('abort',()=>{
      clearTimeout(timer);
      clearTimeout(receiptTimer);
    },{once:true});
    document.addEventListener('visibilitychange',refresh,{signal});
    form.onsubmit = async e => {
      e.preventDefault();
      if (send.disabled || busy || !capable) return;
      busy = prompt.disabled = at.disabled = true;
      composeError.textContent = '';
      clearTimeout(receiptTimer);
      receipt.textContent='发送中…';
      picker.hidden = true;
      sync();
      try {
        const args = {scope_id:id,content:prompt.value.trim()};
        if (draft.reply) args.reply_to = draft.reply.message_id;
        const mentions = group ? allMentions() : [];
        if (mentions.length) args.mentions = mentions;
        const signature = JSON.stringify(args);
        if (draft.receipt?.signature !== signature) draft.receipt = {signature,key:client.uid()};
        await read('send_message',{...args,idempotency_key:draft.receipt.key});
        if (signal.aborted) return;
        // Only the human's own send has been acknowledged. Never infer delivery
        // or completion inside a different, private Agent conversation.
        if (group) {
          receipt.textContent = mentions.length || draft.reply
            ? '已发到群聊' : '已发到群聊 · @ 成员可邀请回复';
        } else {
          receipt.replaceChildren(node('span','','已发送给'),avatar(directPeer),node('strong','',chName));
        }
        receiptTimer=setTimeout(()=>receipt.replaceChildren(),3200);
        draft.body = prompt.value = '';
        draft.reply = draft.receipt = null;
        draft.mentions = [];
        rail.paint();
        tags();
        feed.scrollTop = feed.scrollHeight;
        refresh();
      } catch (err) {
        if (!signal.aborted) {
          receipt.replaceChildren();
          composeError.textContent = err.message;
        }
      } finally {
        busy = prompt.disabled = at.disabled = false;
        sync();
        if (!signal.aborted) prompt.focus();
      }
    };
    requestAnimationFrame(() => {
      if (!signal.aborted) {sync();refresh();}
    });
    return [root];
  }
  return {...rail,select,view,nativePeers};
};
