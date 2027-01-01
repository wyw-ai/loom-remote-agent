/* Rendering of the server's usage snapshots. Each scope is metered on the
   server, independently of the limited set of messages visible in the UI. */
window.LoomUsage = (() => {
  'use strict';
  const unknown = '—';
  const number = new Intl.NumberFormat('zh-CN', {maximumFractionDigits: 1});
  const short = new Intl.NumberFormat('en', {notation: 'compact', maximumFractionDigits: 1});
  const valid = value => Number.isFinite(value) && value >= 0;
  const count = value => valid(value) ? number.format(value) : unknown;
  const compact = value => valid(value) ? (value < 1000 ? String(value) : short.format(value)) : unknown;
  const percent = ratio => valid(ratio) ? number.format(ratio * 100) + '%' : unknown;
  const partial = row => row?.calls?.total > row?.calls?.reported;
  function duration(ms, precision) {
    if (!valid(ms)) return unknown;
    const seconds = ms / 1000;
    if (precision >= 1000 && seconds < 1) return '不足 1 秒';
    const prefix = precision >= 1000 ? '约 ' : '';
    if (ms < 1000) return count(ms) + ' 毫秒';
    if (seconds < 60) return prefix + count(seconds) + ' 秒';
    const minutes = Math.floor(seconds / 60);
    if (minutes < 60) return prefix + minutes + ' 分 ' + Math.floor(seconds % 60) + ' 秒';
    return prefix + Math.floor(minutes / 60) + ' 小时 ' + minutes % 60 + ' 分';
  }
  function bytes(value) {
    if (!valid(value)) return unknown;
    if (value < 1024) return count(value) + ' B';
    if (value < 1048576) return count(value / 1024) + ' KiB';
    return count(value / 1048576) + ' MiB';
  }
  const text = (name, value, cls) => {
    const node = document.createElement(name);
    node.textContent = value;
    if (cls) node.className = cls;
    return node;
  };
  function total(row, exact = false) {
    const value = row?.tokens?.total;
    if (!valid(value)) return unknown;
    return (partial(row) ? '≥ ' : '') + (exact ? count(value) : compact(value));
  }
  function runLabel(row) {
    const tokens = total(row);
    const elapsed = duration(row.elapsed_ms, row.elapsed_precision_ms);
    if (tokens === unknown) return elapsed;
    return tokens + ' token' + (elapsed === unknown ? '' : ' · ' + elapsed);
  }
  function renderRunBadge(badge, row) {
    badge.className = 'run-usage';
    badge.dataset.runId = row.run_id;
    const label = runLabel(row);
    if (badge.textContent !== label) badge.textContent = label;
    const tokens = total(row, true);
    badge.title = (tokens === unknown ? '暂无用量回执' : '本轮用量 ' + tokens + ' token') +
      ' · 从受理到结束或当前时刻的耗时';
    if (partial(row)) badge.title += ' · 部分模型调用尚未上报用量';
    return badge;
  }
  function runDetails(row, id) {
    const group = document.createElement('section');
    group.className = 'run-usage-details desk-group';
    group.dataset.runId = id;
    group.append(text('h3', '本轮用量'));
    if (!row) {group.append(text('p', '暂时无法读取运行统计。')); return group;}
    const showMillis = row.elapsed_precision_ms === 1 && row.elapsed_ms >= 1000;
    const elapsed = duration(row.elapsed_ms,row.elapsed_precision_ms) + (showMillis ? '（'+count(row.elapsed_ms)+' 毫秒）' : '');
    const fields = [['总消耗', total(row, true) + ' token'],
      ['输入 / 输出', count(row.tokens?.input) + ' / ' + count(row.tokens?.output) + ' token'],
      ['总耗时', elapsed]];
    if (row.calls) fields.push(['模型请求', count(row.calls.total) + ' 次']);
    if (row.cache) fields.push(['输入缓存命中率', cacheLabel(row)]);
    if (partial(row)) fields.push(['上报情况', count(row.calls.reported) + ' / ' + count(row.calls.total) + ' 次模型调用已上报用量']);
    const list = document.createElement('dl'); list.className='desk-facts';
    for (const [label,value] of fields) list.append(text('dt',label),text('dd',value));
    group.append(list);
    return group;
  }
  function contextUsage(ctx) {
    return valid(ctx?.used_bytes) && ctx.limit_bytes > 0 ? ctx.used_bytes / ctx.limit_bytes : null;
  }
  const stateNames = {
    empty:'尚无模型调用', compacted:'已压缩', compacting:'正在压缩', failed:'压缩失败', unavailable:'缺少采样',
  };
  function speedReading(speed) {
    const rate=value => count(value)+' tok/s';
    const full=speed?.output_tokens_per_second, decode=speed?.decode_tokens_per_second;
    if (valid(decode) && speed.decode_sampled_calls>0) {
      const detail='按 '+count(speed.decode_sampled_calls)+' 次调用加权，从首个推理、正文或工具参数片段到输出结束。';
      return {label:'生成速度',value:rate(decode),detail,full:valid(full)?'含首段等待的全程速度 '+rate(full):null};
    }
    if (valid(full)) {
      const measured=speed.sampled_calls>0 ? count(speed.sampled_calls)+' 次模型请求' : '模型请求';
      return {label:'全程速度',value:rate(full),detail:'含首段等待，按'+measured+'的输出 token 和总耗时计算。'};
    }
    return {label:'生成速度',value:unknown,detail:'等待模型回传输出用量及可测耗时。'};
  }
  function sessionFacts(s) {
    if (!s) return text('p','暂时无法读取会话用量。');
    const {context:c,cache}=s, ratio=contextUsage(c), speed=speedReading(s.speed);
    const entries=[
      ['Token 消耗',total(s,true)+' token','输入 '+count(s.tokens?.input)+' · 输出 '+count(s.tokens?.output)],
      [speed.label,speed.value,speed.detail],
      ['自动压缩',c?.state==='observed' && valid(ratio) ? (ratio>=1 ? '已达压缩阈值' : '未达压缩阈值') : (stateNames[c?.state] || unknown),
        '已压缩 '+count(c?.compactions)+' 次 · 输入 '+bytes(c?.used_bytes)+' / 阈值 '+bytes(c?.limit_bytes)],
      ['缓存命中率',cacheLabel(s),'命中 '+count(cache?.hit_tokens)+' · 未命中 '+count(cache?.miss_tokens)+' 输入 token'],
    ];
    const list=document.createElement('dl'); list.className='usage-rows';
    for(const [label,value,detail] of entries) {
      const dd=document.createElement('dd');
      dd.append(text('strong',value),text('small',detail));
      if(label===speed.label && speed.full) dd.append(text('small',speed.full));
      if(label==='Token 消耗' && s.suggestions?.calls?.total) {
        dd.append(text('small','含输入框推荐 '+total(s.suggestions,true)+' token · '+count(s.suggestions.calls.total)+' 次采样'));
      }
      if(label==='自动压缩' && valid(ratio)) {
        const meter=document.createElement('meter');
        meter.max=1;meter.value=Math.min(1,ratio);meter.setAttribute('aria-label','压缩阈值占用 '+percent(ratio));
        dd.append(meter);
        if(valid(c.before_bytes)) dd.append(text('small','压缩前 '+bytes(c.before_bytes)+' · 阈值占用 '+percent(ratio)));
      }
      list.append(text('dt',label),dd);
    }
    return list;
  }
  function createSessionMeter(host, refresh) {
    const state=host.querySelector('.usage-state'), rows=host.querySelector('.usage-body');
    const fields=Object.fromEntries(Array.from(host.querySelectorAll('[data-metric]'), n=>[n.dataset.metric,n]));
    let snapshot, signature, loadState;
    function render() {
      const s=snapshot, c=s?.context, speed=s?.speed, cache=s?.cache;
      const ratio=contextUsage(c);
      const rate=speedReading(speed);
      host.querySelector('[data-speed-label]').textContent=rate.label;
      const ctx=c?.state==='compacting' ? '进行中' : c?.state==='failed' ? '失败' : percent(ratio);
      for (const [key,value] of Object.entries({tokens:total(s),speed:rate.value,context:ctx,cache:percent(cache?.hit_rate)})) {
        if(fields[key].textContent!==value) fields[key].textContent=value;
      }
      const status=loadState==='error' ? (s ? '更新失败，显示上次读取的用量。' : '暂时无法读取会话用量。') :
        !s ? '正在读取用量…' : partial(s) ? '已上报用量的模型调用 '+count(s.calls.reported)+' / '+count(s.calls.total)+' 次。' : '';
      state.textContent=status;
      state.hidden=!status;
      host.dataset.state=loadState;
      if(s) rows.replaceChildren(sessionFacts(s));
      else rows.replaceChildren();
    }
    const clear=()=>{
      host.hidden=true;host.open=false;snapshot=undefined;signature=undefined;loadState='loading';render();
    };
    host.querySelector('#usage-refresh').addEventListener('click',refresh);
    document.addEventListener('pointerdown',event=>{if(host.open && !host.contains(event.target))host.open=false;});
    document.addEventListener('keydown',event=>{
      if(event.key==='Escape' && host.open){
        host.open=false;host.querySelector('summary').focus();event.preventDefault();
      }
    });
    return {clear, start(){clear();host.hidden=false;},
      update(s) {
        const next=JSON.stringify([s.tokens,s.calls,s.speed,s.cache,s.context,s.suggestions]);
        if(next===signature && loadState==='ready')return;
        signature=next;snapshot=s;loadState='ready';render();
      },
      failed(){loadState='error';render();},
    };
  }
  function triggerName(run) {
    const reason=({oi_event:'OI 事件',timer:'定时提醒',operation:'操作完成',transfer:'事项转交',chat:'聊天消息',
      review:'主事项回看',continuation:'事项续办'})[run.trigger_kind];
    if (run.trigger==='automatic') return reason?'自动唤醒 · '+reason:'自动唤醒';
    return run.trigger==='user'?'用户发起':reason || '其他触发';
  }
  const stateName = run => ({
    queued:'排队中',running:'处理中',waiting:'等待中',waiting_delivery:'等待交付',
    completed:'已完成',cancelled:'已取消',failed:'失败',
  }[run.status] || '');
  const stamp = run => valid(run.created_at) ? new Date(run.created_at*1000).toLocaleString('zh-CN',{
    month:'numeric',day:'numeric',hour:'2-digit',minute:'2-digit',hour12:false,
  }) : '';
  const summary = fields => fields.filter(Boolean).join(' · ');
  function cacheCoverage(row) {
    if (!row.calls?.total) return '尚无模型请求';
    if (!row.cache?.sampled_calls) return '缓存未上报';
    return count(row.cache.sampled_calls) + ' / ' + count(row.calls.total) + ' 次请求有缓存回执';
  }
  function cacheLabel(row) {
    const rate=percent(row.cache?.hit_rate);
    return summary([rate===unknown ? '' : rate, cacheCoverage(row)]);
  }
  function tokenPair(row) {
    return '输入 '+count(row.tokens?.input)+' · 输出 '+count(row.tokens?.output);
  }
  function automaticBreakdown(data) {
    const block=text('section','','work-auto-cost');
    const heading=text('div','','work-info-line');
    heading.append(text('h3','自动唤醒'),text('small',total(data.automatic,true)+' Token · 已计入总量'));
    block.append(heading);
    for (const [name,row] of [['主事项回看',data.review],['事项续办',data.continuation]]) {
      if (!row?.calls?.total) continue;
      const cost=text('div','','work-auto-line');
      cost.append(text('span',name),text('strong',total(row,true)+' Token'),
        text('small',summary([tokenPair(row),count(row.calls.total)+' 次请求',
          partial(row) && '已上报 '+count(row.calls.reported)+' 次'])),
        text('small','输入缓存 · '+cacheLabel(row)));
      if (row.cache?.sampled_calls) cost.append(text('small',
        '命中 '+count(row.cache.hit_tokens)+' · 未命中 '+count(row.cache.miss_tokens)));
      block.append(cost);
    }
    return block;
  }
  function workFacts(scope, data, select) {
    const box=text('section','','work-stats');
    const header=text('div','','work-cost');
    const figure=text('div','');
    const requests=count(data.calls.total)+' 次模型请求';
    const elapsed = duration(data.elapsed_ms,data.elapsed_precision_ms);
    figure.append(text('strong',total(data,true)),' Token',text('small',summary([requests,
      scope==='run' && triggerName(data),scope==='run' && elapsed!==unknown && elapsed])));
    const pair=text('dl','');
    for (const [label,key] of [['输入','input'],['输出','output']])
      pair.append(text('dt',label),text('dd',count(data.tokens[key])));
    header.append(figure,pair);
    box.append(header);
    if (partial(data)) box.append(text('small',
      '用量已上报 '+count(data.calls.reported)+' / '+count(data.calls.total)+' 次，仅统计收到的回执。','work-incomplete'));
    if (data.suggestions?.calls?.total)
      box.append(text('small','含输入框推荐 '+total(data.suggestions,true)+' Token'));
    const cache=text('div','','work-cache');
    const hasRate=valid(data.cache?.hit_rate);
    const heading=text('div','','work-info-line');
    const name=text('span','输入缓存命中率 ');
    if (hasRate) name.append(text('strong',percent(data.cache.hit_rate)));
    heading.append(name,text('small',cacheCoverage(data)));
    cache.append(heading);
    if (hasRate) {
      const bar=text('div','','work-cache-bar');
      const mark=text('div','');
      mark.style.width=Math.min(1,data.cache.hit_rate)*100+'%';
      bar.append(mark);
      const legend=text('small','','work-info-line');
      legend.append(text('span','命中 '+count(data.cache.hit_tokens)),text('span','未命中 '+count(data.cache.miss_tokens)));
      cache.append(bar,legend);
    }
    box.append(cache);
    const list=text('div','','work-stat-list');
    const title=text('div','','work-info-line');
    title.append(text('h3',({day:'按事项',matter:'办理记录',run:'模型调用'})[scope]));
    if (data.review?.calls?.total || data.continuation?.calls?.total) box.append(automaticBreakdown(data));
    else if (data.automatic) title.append(text('small','其中自动唤醒 '+total(data.automatic,true)+' Token'));
    else if (data.speed) {
      const rate=speedReading(data.speed);
      if (rate.value!==unknown) title.append(text('small',rate.label+' '+rate.value));
    }
    list.append(title);
    const entries=scope==='day'?data.matters:scope==='matter'?data.runs:data.model_calls;
    const activity=scope==='matter'?data.watch_activity:null;
    const filtered=activity && (activity.ignored || activity.collected || activity.woken);
    if (filtered) {
      const line=text('div','','work-filter-cost');
      line.append(text('span','规则过滤 · 未调用模型'),text('strong','0 Token'),
        text('small','已忽略 '+count(activity.ignored)+' · 已收集 '+count(activity.collected)+' · 已唤醒 '+count(activity.woken)));
      list.append(line);
    }
    function detailRow(row,i) {
      const details=text('details','');
      const head=text('summary','');
      const label=text('span','');
      const attempts=count(row.calls.total)+' 次模型请求';
      const time=duration(row.elapsed_ms,row.elapsed_precision_ms);
      let info,open;
      if (scope==='day') {
        label.textContent=row.title || (row.matter_id?'未命名事项':'未归类');
        info=summary([attempts,row.automatic && '自动唤醒 '+total(row.automatic)+' Token']);
        if (row.matter_id) open=['matter',row.matter_id,'整件事的用量'];
      } else if (scope==='matter') {
        label.textContent=summary([triggerName(row),stamp(row)]);
        info=summary([stateName(row),attempts,time!==unknown && time]);
        open=['run',row.run_id,'本次用量'];
      } else {
        const reason=row.reason==='compaction'?(row.mode==='background'?'后台压缩':'上下文压缩'):'';
        label.textContent=summary([String(i+1),reason,row.model || '模型调用']);
        info=summary([stateName(row),row.calls.total>1 && '含 '+count(row.calls.total-1)+' 次重试',time!==unknown && time]);
      }
      if (info) label.append(text('small',info));
      head.append(label,text('strong',total(row,true)));
      const body=text('div','','work-cost-detail');
      body.append(text('small',tokenPair(row)),text('small','输入缓存 · '+cacheLabel(row)));
      if (partial(row)) body.append(text('small','用量已上报 '+count(row.calls.reported)+' / '+count(row.calls.total)+' 次'));
      if (open) {
        const link=text('button',open[2]+' ›','desk-link');
        link.type='button';
        link.addEventListener('click',()=>select(open[0],open[1]));
        body.append(link);
      }
      details.append(head,body);
      return details;
    }
    // An old Matter can have many more Runs than the feed. Keep its server
    // totals intact and materialize details in small batches, newest first.
    if (entries?.length) {
      let index=0;
      const more=text('button','查看更多','desk-link');
      more.type='button';
      function appendBatch() {
        more.remove();
        const end=Math.min(entries.length,index+25);
        for (;index<end;index++) {
          const n=scope==='matter'?entries.length-1-index:index;
          list.append(detailRow(entries[n],n));
        }
        if (index<entries.length) list.append(more);
      }
      more.addEventListener('click',appendBatch);
      appendBatch();
    }
    if (entries?.length || filtered) box.append(list);
    return box;
  }
  return {createSessionMeter,renderRunBadge,runLabel,runDetails,sessionFacts,workFacts,total};
})();
