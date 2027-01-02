# Remote Agent 管理契约

[目标与验收](../goals/agent-management.md) · [调用链](../architecture/oi-integration.md#ra-management) · [部署与迁移](../../../deploy/README.md) · [参数定义](../../../src/store/native/management/contract.rs)

<a id="actions"></a>

## 七个 Action

本机模型直接调用 `remote_agent_inspect`、`remote_agent_access`、`remote_agent_preview`、`remote_agent_apply`、`remote_agent_dispatch`、`remote_agent_control`、`remote_agent_track`。内部工具 ID 采用 `remote_agent.inspect` 等形式。外部调用选择已获授权的 `remote-agent` OIApp 实例，使用该实例实际发布的成员。RA 为外部实例使用 `oi_remote_agent_*` 模型工具名，避免与本机操作冲突。无需为本地管理配对 OIS。任何请求都不填调用者身份或认证信息。

| Action | 参数与用途 |
| --- | --- |
| `inspect` | `resource` 取 `agent`、`session`、`run`、`capability` 或 `runtime`。本机按事项工作的 Agent 还可查 `matter`。省略目标查列表，给 `target` 读对象。用 `view` 选择所需信息，`query`、`cursor`、`limit` 按需查询和翻页。 |
| `access` | 单独调用。用 `operation=acquire`、`ref` 和 `actions` 接入工具，若待询问则给出 `reason` 并保留 `request_id`。本机可提交可信用户的决定。对外委托只可申请。 |
| `preview` | `resource`、`operation`，按操作传 `target`、`desired` 或 `revision`。仅试算，解析真实模型、应用与可委托范围，返回缺项、候选或可提交的 `plan_ref`。 |
| `apply` | 只交 `plan_ref`。重新检查权限、计划与修订，返回保存结果。过期或冲突须重新预览。 |
| `dispatch` | 给 `target` 和 `content` 交办，可附 `occasion_key` 区分场合。或给 `session_id` 和 `content` 续办。同一请求只能选其中一种。受理后保留 `operation_id`。 |
| `control` | 对 `run_id` 执行 `stop` 或 `continue`，继续可给 `input`。用 `refresh_catalog` 和连接实例 ID `target` 刷新候选目录。 |
| `track` | 用 `operation_id` 或 `run_id` 核对结果。用 `view=runs` 或 `events` 查可见范围内的记录。本机直接调用可传 `wait=true`，等待时释放 worker，最多等 90 秒后返回当前状态。处理中继续查询原操作，避免重复交办。 |

<a id="work-mode"></a>

### 按事项工作

新建 Agent 默认 `work_mode=matter`，也可选 `session` 逐会话工作。原有定义缺少该字段时沿用 `session`。工作方式与 `capability_mode` 独立。管理其他 Agent 时，可在创建或更新的 `desired` 中传 `work_mode`。例如先预览 `{"resource":"agent","operation":"update","target":"<Agent ID>","desired":{"work_mode":"matter"}}`，核对后提交 `plan_ref`。切换从后续新工作生效，已有运行按接收时的工作方式继续，原会话、事项和回程仍保留。对外委托修改时，发布方须用 `fields` 明确允许 `work_mode`。

本机普通 Agent 在事项模式下通过以下四个现有动作处理自己的工作，无需申请管理权限。宿主的基础工具禁用项和内置工具上限仍有效。以下参数只用于当前 Agent 和当前场合，不传 `target` 或 `session_id`。外部 OIS 调用方不能代替接收方认领、改状态或取件。

| 调用 | 用法与回执 |
| --- | --- |
| `remote_agent_inspect({"resource":"matter","view":"list"})` | 查当前场合的事项摘要，用 `query`、`cursor`、`limit` 筛选和翻页。`view=get` 查当前事项，可给 `matter_id` 查同场合事项的状态和修订。只有当前事项附带自己的完整目标。主 Matter 回看时，查询概览内的其他事项只返回同一份可见摘要，标为 `summary_only=true`，保留原事项的会话与消息边界。 |
| `remote_agent_dispatch({"operation":"start_matter","title":"发布核对","goal":"核对上线结果","evidence_refs":[]})` | 在接待中认领可延续的新任务。闲聊直接回复。需要分开办理时加 `placement=separate`，只写该事项应收到的目标。可在 `initial_model` 中指定获准的 `model` 和 `fallbacks`。 |
| `remote_agent_dispatch({"operation":"forward_to_matter","matter_id":"<事项 ID>","instruction":"补查新版的上线结果"})` | 把本次要求交给同场合已有事项，只投递给它的指令。多条输入时认领或转交须给本轮真实 `event_id`。拆分时 `retain_reply=true` 表示计划自己汇总。核对 `coordinating_matter_id` 和 `coordinating_here`，分清双方的工作，避免重复联系。 |
| `remote_agent_track({"matter_id":"<事项 ID>","event_id":"<事件 ID>"})` | 查该输入是否仍在排队或已由事项接收。此处不传 `wait`。查办理进展另用 `inspect`，收件和 Run 结束均不代表事项完成。 |
| `remote_agent_inspect({"resource":"matter","view":"inbox","filter":"marked"})` | 只查本会话可领取的待办摘要。按需用 `filter=all`、`seqs`、`limit` 选择。要领取时调 `remote_agent_control({"operation":"pull_messages","snapshot":"<快照>","seqs":[1]})`，输入在本批工具结果之后送达。须独立处理的来信保留给各自的 Run。 |
| `remote_agent_control({"operation":"set_matter_status","status":"waiting_user"})` | 设置当前已认领事项的状态。可选 `active`、`waiting_user`、`waiting_event`、`completed` 或 `paused`。指定 `matter_id` 时同时传 `expected_revision`。实际交付后再标完成，恢复办理时设为 `active`。 |
| `remote_agent_control({"operation":"set_matter_model","matter_id":"<事项 ID>","expected_revision":2,"model":null})` | 设置该事项获准的模型和可选 `fallbacks`，传 `null` 恢复继承，从下一 Run 生效。修订冲突先重读。 |

按[接待与接续规则](matter-routing.md)确定归属。普通 Agent 在事项中查询会话、运行和事件时只能访问当前场合，其他场合的私有记录不会随列表或转交带入。独立会话不能借这些操作打开其他私有接待会话。明确授予的管理权限按各动作分别核验。

**接待、分工与发言。** 认领、转交、安排下一步和更新事项状态不发送消息。Agent 可选择现有授权的渠道和对象。[本人单聊](messages.md#reply)使用内置工具 `send_direct_message`，群聊与其他 Chat 成员使用 `chat_send_message`。原始场合与分工信息帮助决定是否及如何联系，不改变工具授权。发言以对应渠道回执为准。无需给 remote-agent 增加第八个动作。

<a id="ingress"></a>

### 查清自己能收到什么

**事件订阅与自动唤醒。** 先查 `inspect(resource=agent, target=self, view=ingress)`，从当前事项用 `preview(resource=matter, operation=watch_event)` 预演，再 `apply(plan_ref)`。用 `inspect(resource=matter, view=watches)` 核实是否已监听。要查条件、样例与停止方式，可分别检索 `watch_event`、`expected_decisions` 和 `stop_watch`。

沿用七个 Action。本地 `remote_agent_inspect(resource=agent, target=self, view=ingress)` 列出当前 OI 连接可读的就绪事件、实例、结构、修订、样例和查询异常。支持 `query`、`cursor` 和 `limit`。结果不含凭据。即使一个应用没有可调用的 Action，它仍可能发布事件。连接 OIS 不代表已经开放对外交办。

| 想要的结果 | 最短路径 |
| --- | --- |
| 自己开发的 OIApp 将来叫醒当前事项 | 应用声明并发布通用 Event。RA 向已选实例订阅并绑定当前事项，不需要外部应用调用 RA 的权限。 |
| 另一个应用独立给我交办新任务 | 发现已获准调用的固定 `dispatch` 入口，按已发布签名传 `content` 和可选 `occasion_key`。后者帮助分组，无法指定原事项。未开放时说明缺项，不擅自发布入口。 |
| 等已有操作结果或到点继续 | 沿用[操作号](event-catalog.md#operation-follow-up)和[定时唤醒](contracts.md#wakeups)的可信关联，已有等待时不重复登记。 |

开发发布方时用 `oi.docs` 的 `app=oi, doc=publish-events` 读取[发布示例](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/documentation.md#event-discovery)。应用加载后重查目录。若 `can_bind_here=false`，在接待中先用 `dispatch(operation=start_matter, placement=current, title, goal, evidence_refs=[])` 认领。独立会话仍可跟进自己的操作。

在当前事项调用 `preview(resource=matter, operation=watch_event, desired={connection, instance_ref, event, purpose, once, code, samples, expected_decisions})`。前三项从同一条目录记录取得。`purpose` 只供续办时理解意图，全部条件都要写入 Lua，省略程序会对每条事件返回 `wake`。`once` 默认开启。用 1 至 16 条载荷预演，缺省取契约样例。每个条件单独给一个反例，尤其是满足其他条件的另一对象。预览按顺序返回 `decisions`，并提示取值没有变化的字段。可选的 `expected_decisions` 不符合时不会生成计划。

核对后 `apply(plan_ref)`。只有 `listening` 表示已接通，`connecting` 仍待确认，`fulfilled` 表示本次关注已触发收件。用 `control(operation=set_matter_status, status=waiting_event)` 记录等待并结束本轮。无需轮询。触发后继续原委托，按需要选择通知对象和工具。

`inspect(resource=matter, view=watches)` 查程序、状态、修订、最近判断和累计计数。更新条件沿用前述流程，在 desired 里增加 `watch_id` 与 `expected_revision`。更换来源或事件修订须先核对缺口，停止旧关注再新建。`control` 的 `pause_watch`、`resume_watch`、`stop_watch` 都带关注标识和修订。用 `track(matter_id, event_id=last_event_id)` 查收件结果。外部发送结果以原入口的回执为准。

`inspect(resource=matter, view=usage)` 汇总当前事项历次会话，`inspect(resource=agent, target=self, view=usage)` 只汇总当前 Session。见[计量口径](contracts.md#model-usage)。

[Lua 与收件规则](matter-routing.md#event-attention) · [工作台的同一份配置](../goals/webui.md#event-attention)

### 为自己的任务获取能力

查询当前可用操作时，调用 `remote_agent_inspect({"resource":"capability","view":"discover"})`，需要时传 `query`、`host` 或 `connection` 缩小范围。用返回的 `ref` 和动作 ID，不猜设备名或权限。`view=apps` 用于浏览配置，`view=access` 用于查申请与授权。

按 `allow`、`ask`、`ban` 三种状态判断能否使用和申请，`active` 表示当前是否已经加载。待询问时向用户说明要用哪件工具和用途。收到原会话中后续的明确回复后用 `request_id` 和 `operation=allow`、`deny` 或 `ban` 办理。未决申请不授予权限。用户直接要求禁止或解除禁止时，按 `ref` 和 `actions` 提交 `ban` 或 `unban`。模型理解用户的决定。服务器核验当前真实输入与申请的来源、会话和先后顺序，一条回复只能处理一项申请。详情见[行为规则与原会话答复](agent-access.md)。

### 交办结果核对

本机已获准的 Agent 跟踪自己交办且已完成的任务时，`delivery_evidence.receipts` 可返回接单方在答复中明确交付的文件和记录。RA 核对交办事件、运行与 OI 调用回执。生产应用用 `delivery.scope=app_exchange` 和 `delivery.verified=true` 确认文件后，回执可包含相对路径、字节数及 SHA-256。路径相对于该应用的交换目录，跨工作区使用需要显式传输。记录只返回已读回且当时为当前版本的引用和修订号。

回执只做有限核对，最多检查最近 48 次完成的 OI 调用，跳过超过 64 KiB 的结果，返回最多 8 项。缺失时无法据此确认交付，不能仅凭答复、程序返回值或其他运行推断成功。跟踪不会附带原调用参数、记录正文或隐含文件。

### 创建绘图助手并交办

用户说“给我建个绘图助手，让她画一张海报”，本机全量 Agent 可直接预览。以下请求依次传给 `remote_agent_preview`、`remote_agent_apply`、`remote_agent_dispatch`、`remote_agent_track`。替换尖括号为上一步的实际返回值。

```json
{"resource":"agent","operation":"create","desired":{"name":"绘图助手","instructions":{"owner":"按用户要求绘图，返回实际生成的图片或文件位置。"},"capabilities":["绘图"]}}
```

如果 `missing` 或 `choices` 非空，先查看 `remote_agent_inspect({"resource":"capability","view":"apps"})` 的可用应用。确认目标主机、模型和操作范围后用准确名称重新预览。需要确认时只问有歧义的部分。不能将能力描述当作已安装的应用，或自行拼接引用。需要模型时用 `view=models` 核对。已有同名助手先确认是否复用。

只有 `status=ready` 且变更符合用户要求才继续。检查实际匹配的应用、可用模型、目标与授权差异。已放行的管理工具直接执行，不因目标模式追加审批。普通绘图任务只需装配相应应用。

```json
{"plan_ref":"<preview.plan_ref>"}
```

```json
{"target":"<apply.id>","content":"画一张以海岛为主题的旅行海报，把成图发给我。"}
```

```json
{"operation_id":"<dispatch.operation_id>","wait":true}
```

`accepted` 只确认收件。检查 Run 终态与产物，只有实际拿到成图或可访问引用才报告完成。查本指南可调用 `remote_agent_inspect({"resource":"runtime","view":"docs","query":"绘图助手"})`。查询分页使用返回的游标。

<a id="self"></a>

## 本地能力与当前 Agent

[首次启动](../../../src/main.rs)由 API 进程在完成本机 OI 初始化尝试后识别可信管理员。只取非来源凭据的管理员所有者，设置 `LOOM_OI_LOCAL_OWNER` 时按该值筛选。嵌入宿主以 `LOOM_ALLOWED_BUILTINS_JSON` 为所有者限定内置工具时，保留宿主自己的初始化流程，不生成全量助手。其余场景仅当唯一确定归属且没有现存、退役或待修复的 Agent 时，创建全量 `assistant`（显示名 Loom）。数据库标记防止副本竞态、重启或人为删除后补建。已有实例不会因为名字、顺序或模板升为全量。

| 顶层 `capability_mode` | 默认行为 |
| --- | --- |
| `standard` 标准 | 普通新建 Agent 使用官方标准模板，含 `loom.daily`、`set_wakeup`，默认允许维护 `instructions.self`。按站点初始策略装配应用与可用的 Agent 独立工作区。可以列出同所有者的 Agent 简介、交办并跟踪自己的交办。其他 Agent 的配置、会话和运行不因此开放。 |
| `custom` 自定义 | 依据已保存的工具、授权、自改字段、允许与默认选择装配。显式提供自定义选择或非标准模板且未指定模式时按此模式创建。未指定自改策略时只读。 |
| `full` 全量 | 可管理同所有者的 Agent、会话、运行和目录，按约束管理插件。默认选择随该所有者实际获准的应用和独立工作区变化。管理实例、远端 RA、执行器及其他共享工作区不自动加入普通默认项。不能越过 OIS 授权、跨所有者读写或自动取得机器管理权。 |

三种模式都为新建和已有 Agent 提供以下基础工具。管理员通过 `basic_tools_disabled` 按内部工具 ID 逐项关闭，空数组表示没有额外禁用。例如 `["set_wakeup","remote_agent.dispatch"]` 仅关闭唤醒和交办。

- 日常工具含 `sessions.history`、`events.search`、`write_note`、`search_notes`、`read_note`、`ask_user`，各自按会话和所有者范围执行。
- `set_wakeup` 可安排后续唤醒。[OI 文档](documentation.md)使用 `oi.docs`，可读内容取决于当前可见的文档目录。
- 七个管理操作按 `remote_agent.*` 的各自完整 ID 控制。普通助手能使用的自身查询、交办和追踪与扩展管理权分开核验。扩展管理权限用 `ref=admin`。例如，为了管理其他助手可申请 `remote_agent.preview`，这不会同时放行 `remote_agent.apply`。
- 普通助手可依任务需要分别申请 `remote_agent.inspect`、`remote_agent.preview`、`remote_agent.apply`、`remote_agent.dispatch`、`remote_agent.control`、`remote_agent.track` 的管理能力。`access` 负责申请和办理决定，不能自行授权。
- `ref=builtin` 对应可单独申请的内置操作，包括 `harness.inspect`、`harness.docs`、`plugins.get`、`plugins.install`、`plugins.set_enabled`、`settings.get` 和 `settings.update`。以 `inspect` 的 `view=access` 返回结果为准。已放行的日常基础工具仍在「基础能力」中查看。

显式配置的内置工具上限对三者均有效。工具可见性不等于有权执行任意操作。管理其他 Agent 时同时核对当前配置、工具权限与 Run 快照，切换为全量后应新开 Run。初始全量之外，管理员可在设置中明确切换全量，具备对应管理工具授权的 Agent 也能通过预览、应用直接为其他 Agent 授予全量。自改和模板不能自行开启全量。

`inspect` 示例。查看自己用 `{"resource":"agent","target":"self"}`，查看历史加 `"view":"history"`，查看可用能力加 `"view":"capabilities"`。按需选择 `fields`。管理别的 Agent 时，`target` 优先用已核实的 ID，本机也可使用唯一名称。能力视图支持 `discover`、`access`、`apps`、`models`、`workspaces`、`tools`、`toolsets`。运行资源可查 `plugins` 与 `plugin`。

`preview` 操作。Agent 支持 `create`（省略目标）、`update`、`delete`、`restore`（给历史 `revision`）。会话支持 `create`（目标为 Agent）、`update`（目标为 Session）。运行资源支持 `install_plugin` 和 `update_plugin`。除恢复或删除外，用 `desired` 只提交需要改变的字段。对自身只能更新和恢复，受当前自改策略约束。

<a id="fields"></a>

### 自改字段与生效

自改自己时用 `remote_agent_preview({"resource":"agent","target":"self","operation":"update","desired":{"instructions":{"self":"发布后用 release_id 核对上线结果。"}}})`，再用 `remote_agent_apply({"plan_ref":"<返回值>"})`。先检查并保留需继续使用的自写内容。需要回放事项路由时另传 [routing_cases](matter-routing.md)。

标准 Agent 默认只可维护自写指令。所有者可用 `self_management` 明确指定字段，例如 `{"enabled":true,"fields":["description","instructions.self"]}`。显式空列表保持只读。全量的有效自改范围为 `name`、`avatar`、`description`、`instructions.self`、`model`、`inference`、`tools`、`default_selection` 和 `extensions`。事项路由另按主 Matter 的专属条件核验。ID、所有者、所有者指令、模式、授权与自改策略不可自行改写。

`instructions.owner` 为 `null` 时继承宿主默认，空字符串表示明确留空。`system_prompt` 组合所有者指令和自写指令。资料更新在重新读取时可见，模型、推理参数和插件配置从下一 Run 生效，工具、指令和 Skill 可在当前 Run 显式刷新。已登记的请求保留原始签名与修订。

默认指令要求在现有信息足够时直接回答，缺少必要信息或需要执行操作时才调用工具。工具由模型按任务选择，宿主不按问候语、语言或首轮位置拦截。查询自身配置、查看权限和预览上下文只服务于相关任务。[默认指令](../../../src/store/prompt.rs)与[环境摘要](oi-http-workspaces.md#environment)合计最多 500 个 UTF-8 字节。自定义指令、Agent 自写指令、插件、目标约束和工具签名各自独立，宿主不按此限额裁剪它们。

启动时本地 HOME 按声明重新装配。共享目录在默认指令更新时为明确继承且有效文本已变化的 Agent 发布新修订和提示词事件。保留自写指令、显式留空和所有自定义内容。已接收的 Run 仍使用自己的快照。

<a id="refresh-context"></a>

### 刷新当前 Run

Agent 先保存变更，想让当前任务用到它时再调一次 `refresh_context`。参数是 JSON 对象，省略 `scopes` 等价于同时刷新三项。指定时传非空数组，重复值、未知范围和额外字段均拒绝。

| 调用 | 当前 Run 从下次新组装的 ModelCall 起看到什么 |
| --- | --- |
| `refresh_context({"scopes":["instructions"]})` | 读取当前 Agent 最新生效的所有者指令和自写指令。返回 `instructions.changed` 和 `event_id`。宿主单独追加一条 `system` 补充指令，说明完整替换范围。重复刷新相同版本不追加副本。 |
| `refresh_context({"scopes":["tools"]})` | 复核[已选的 OI 工具](oi-http-workspaces.md#refresh-tools)，返回 `added`、`removed`、`blocked` 与 `revision`，按 `added_routes`、`removed_routes` 区分同名操作的不同目标。原生签名、搜索和 Code Mode 使用同一版目标与参数。 |
| `refresh_context({"scopes":["skills"]})` | 对已选且获准的项目调用 `list_skills`。`skills.index` 按项目给出 `target`、列举与读取入口以及 Skill 名称、简介和引用。`skills.status` 区分 `refreshed`、`partial`、`unavailable`、`no_workspace`。按需调用 `read_skill` 读取正文。 |

Skill 刷新保留原有审批和异步回执流程。预览最多覆盖前 8 个工作区，合计最多 24 条，名称和简介分别限 80、160 字符。通过 `issues`、`truncated` 和可用的 `next_cursor` 判断是否继续查询。增删改计数只比较可见索引，首次以空索引为准。只刷新 Skill 时不会顺带选入新工具，同时刷新时先按最新工具范围查目录。已经读过的正文按历史保留，正文更新后需要重新读取。

WebUI 修改任一段指令时默认勾选「同步到进行中的运行」。对应 `PATCH /api/agents/{id}` 在指令字段之外携带顶层 `"refresh_context":{"scopes":["instructions"]}`。宿主在保存修订的同一事务中，给该 Agent 尚未交付最终答复且仍可继续推理的各个 Run 绑定新指令事件。响应中的 `context_refresh.run_count` 表示新绑定的 Run 数量，不代表模型已执行。请求选项和回执均不保存为 Agent 配置。未勾选或 API 未带该选项时不主动同步。等待中的 Run 仍等原触发条件，已结束的 Run 不会重开。

刷新不会改写已登记的请求、增加模型调用、授予权限或更换模型。新 Run 仍直接装配最新定义，具体记录见[刷新与调用追溯](../architecture/runtime.md#run-tool-refresh)。

<a id="selection"></a>

## WebUI、HTTP 与 Agent 工具配置

`POST /api/agents` 与 `PATCH /api/agents/{id}` 接受顶层 `capability_mode` 和 [`work_mode`](#work-mode)。切换全量保留原手动配置，切回自定义后恢复。全量详情附加只读的 `effective_default_selection` 和 `effective_self_management`，与原配置分开展示。重置为标准会重建工具、自改策略与初始装配，清除手动配置，不能同时提交自定义选择。

`allowed_selection` 限定允许的范围，`default_selection` 决定每次运行自动加载的工具。显式放行且当前可用的外部操作也随 Agent 加载。实际默认项有变化时，详情提供只读的 `effective_default_selection`。授权以[此 Agent 的工具权限](agent-access.md)和 OIS 当前发布为准。

同一 Agent 的所有新旧 Session、Matter、原生单聊和 Chat 都在每次 Run 开始时读取同一份配置。会话创建、修改和分支接口不接受工具选择。更新在下一次 Run 或显式刷新工具时生效。撤权立即限制新派发。Run 保留已确定的工具与目标，历史快照不能授予访问权。

“与 Agent 讨论”按目标筛选可用助手。查询 `GET /api/management-candidates` 时使用 `action=preview&resource=agent&operation=create` 或 `action=preview&resource=agent&operation=update&agent_id=…&field=…`。查询列表使用 `action=inspect&resource=agent`。草稿由用户确认后再发送。

创建或修改 Agent 时，`context_plugin` 必须指向调用了 `loom.register_context` 的插件实例。只提供压缩提示的 `compaction` 包不能用作上下文选择器。保存时校验实际注册结果，调用时再次检查当前版本，缺少钩子时返回插件 ID 和 `loom.context`。

### 删除未使用的 Agent

 所有者或管理员可调用 `DELETE /api/agents/{id}`，可在 JSON 请求体中传 `expected_revision`。过期修订或已有任何 Session、Run 引用都会返回 409。成功后删除目录项、配置版本与动态管理授权，保留审计事件和退役标记，该 ID 不可再用。单机 HOME 清理对应的 `agent.yaml`，如本地文件有未应用的修改则保留并返回 `declaration_retained: true`。

<a id="revisions"></a>

## 对外发布与写入规则

本地计划绑定所有者、Agent 和会话，未应用计划有效期 30 分钟。外部计划绑定受信调用方、发布策略和入口范围，未应用计划有效期 15 分钟。预览只存计划。提交时核对真实归属、当前权限、修订和解析结果。过期或目标变化时重新预览。重交已应用的同一计划返回原回执。恢复形成新修订，不能恢复失效的权限。跨 Pod 共享同一资源修订与受理记录。

[外部发布策略](../../../deploy/README.md)按 `caller_agents` 和 `actions` 约束调用方与七个动作，`operations` 可进一步限定资源操作，`preview_only` 限制只能预览的变更。省略 `operations` 表示不再按此维度收窄。对象、可读与可改字段、模型和插件范围仍分别核验。不能通过 `apply` 提交未获准的变更。对外 `access` 必须有目标和会话委托，只能提交工具申请。外部调用方不能代替用户做决定。固定目标入口只需发布 `dispatch`，调用者只给内容与场合，不接受目标覆盖。

| 授权维度 | `operations` 可用值 |
| --- | --- |
| Agent | `agent.list`、`agent.read`、`agent.history`、`agent.create`、`agent.update`、`agent.delete`、`agent.restore`、`agent.dispatch` |
| Session 与 Run | `session.list`、`session.read`、`session.create`、`session.update`、`session.dispatch`、`run.list`、`run.read`、`run.events`、`run.control` |
| 能力目录 | `capability.acquire`、`capability.apps`、`capability.models`、`capability.tools`、`capability.toolsets`、`capability.workspaces` |
| 运行资源 | `runtime.docs`、`runtime.plugins`、`runtime.plugin`、`runtime.install_plugin`、`runtime.update_plugin`、`runtime.refresh` |

`allow_created_agents` 仅将本委托范围内新建的 Agent 纳入后续目标，仍须授予所需操作。`delegate` 可指定新建目标的 `grants`、`allowed_selection` 与 `self_management`。跨部署管理不允许替实际调用者改写自身策略。通过 OIS 发起的外部操作按来源与可信身份复核，不接受模型代填身份。

<a id="migration"></a>

## 已有数据

- 升级时一次性移除历史会话上的工具选择及其修订标记，保留消息、关联关系和历史 Run。旧会话单独选择或清空的工具不会写回 Agent。
- 首次升级按数据库标记迁移活跃定义和单机 HOME 的 Agent 声明。原 Agent 设为自定义，旧版未校验的同名元数据不产生授权，移除退役的自身工具绑定。保留 ID、来源、已授权字段、指令、模型、会话和 Agent 上的显式选择。未开启自改的原 Agent 保持只读。新增加的基础工具在组装时按当前策略计算，不覆盖原有工具绑定、管理员禁用项或业务数据。
- 历史修订用于审计，恢复时剔除失效绑定。对于单机 HOME，待应用文件和已生效定义分别转换。无效文件留给操作者修复。项目工作区的同名文件不会改变 RA 配置。
- 联合部署的旧发布策略需在切换前离线运行 [迁移脚本](../../../scripts/migrate_management.py)，先检查计划，备份并验证后应用。外部 OIS 由管理方同步修改发布范围。旧工具名、旧远程成员与逻辑文件维护服务没有运行时转发。

<a id="initiative"></a>
### 安排自己的工作

沿用本地 Matter 模式的七个 Action。一次性进度、长期规则和访问授权仍分别使用当前的操作，不用把私人安排发给业务应用。

| 需要 | 调用 |
| --- | --- |
| 认领可验收的交办 | `remote_agent_dispatch` 的 `start_matter` 可在 `goal` 之外携带 `completion_condition`。原事项的 `inspect` 结果包含验收条件、已定安排和完成证据。 |
| 自己接着办 | `remote_agent_control({"operation":"arrange","next":"核对生成结果并执行验收","after_seconds":0})`。可补充 `completion_condition` 或内部进度 `report`。如需告知用户，用选定的渠道另行发送。缺省立即继续，不填进度也能交接。等事件、等用户、等异步工具时使用原有的等待机制。 |
| 了解和调整个人时间 | `remote_agent_inspect({"resource":"matter","view":"initiative"})`。读取节奏修订。本人私下工作或有效主事项用 `remote_agent_control({"operation":"review","expected_revision":0,"earliest_minutes":20,"latest_minutes":90})` 调整。已暂停时由用户恢复。 |
| 交回原工作 | 有效主事项用 `remote_agent_dispatch` 的 `resume_matter` 提交 `matter_id, expected_revision, instruction`。仅当前仍需判断且未被其他输入承接的原事项可接收。普通对话转交继续使用 `forward_to_matter`。 |

回看可以安静结束，也可以通过 `start_matter` 的 `placement=separate` 发起独立工作。办理细节仍留在原事项。见[主事项与续办](matter-routing.md#initiative)。
