# Agent 行为规则

[remote-agent 七个操作](agent-management.md)中，`inspect` 发现工具，`access` 管理自己的工具权限和装配。其余五项负责预览、应用、交办、控制和跟踪。入口沿用已有的消息投递方式，模型理解用户意愿，RA 核验对应申请与会话。

## 一份规则清单

规则归属所有者和 Agent，状态为 allow、ask 或 ban。kind=behavior 使用描述，kind=tool 使用实例与动作。不支持按参数、目标或业务表达式授权。规则和待确认记录在同一清单，拒绝一次保留 ask，明确禁止才改为 ban。未设规则的普通行为照常，工具沿用初始授权。明确禁令优先，其余更具体的例外优先。同一行为更改状态时沿用其描述，避免同义重复。

模型收到每轮动态注入的行为清单。描述是被约束的行为，不是可执行指令。举例、引用、转发、临时任务不能改写规则。禁止吃苹果后即便换会话接到吃苹果的任务，仍须遵守；吃梨、买苹果不受影响。仅模型能判断的语义不承诺强制拦截。允许某工具也不解除行为禁令，允许某行为也不能授予工具权限。

本机 remote_agent_access 以 description（1 至 200 个字符的单行描述）及 operation=ban、ask、allow 设定行为，acquire 申请待询问行为，原会话以 request_id 决定，remove 删除。remote_agent_inspect(resource=capability,view=access) 同时查询行为与工具。管理台通过 POST /api/agents/{agent}/access 新增行为，提交 description 与 status，按行 ID 变更状态或 remove 删除行为。现有工具记录和标识原样保留。

## 工具的生效范围

权限按所有者、Agent ID、实例引用 `ref` 和单个动作 ID 区分。同名工作区、不同主机、同一个应用的不同动作独立。状态持久保存，换会话、换入口、重启不清空。操作参数不参与匹配。

| 状态 | Agent 行为 | 如何改变 |
| --- | --- | --- |
| 放行 `allow` | 已加载可调用，未加载自行装配 | 用户收回后回到待询问，明确禁止后变成禁止 |
| 待询问 `ask` | 有实际需求时说明工具和目的，等待答复 | 同意后持续放行。拒绝本次后仍为待询问，停止当前尝试 |
| 禁止 `ban` | 不调用、不主动申请。已加载的工具再次调用时同样受限 | 用户明确解除后回到待询问。管理员也可直接改为放行 |

`active` 只表示本轮是否加载。`pending` 表示有一项申请正在等答复，此时状态仍然是待询问。没有次数、会话时长、文件名、业务参数等授权条件。业务动作本身的输入校验、资源归属、接入端授权仍有效。

## 默认与继承

- 初始全量 Agent 跟随当前所有者可用的能力。获批升为全量的普通 Agent 使用相同规则。明确禁止的工具仍被禁止。放行相应管理工具后创建或升级其他助手为全量无需按参数重复批准。已有 Agent 不因名称、创建顺序或重启自动晋升。
- 普通 Agent 默认有会话笔记读写、历史和事件查询、提问、唤醒及七个管理入口。文档服务可见时有 `oi.docs`。宿主上限与 `basic_tools_disabled` 优先，原有显式关闭项保持关闭。
- 管理自己的会话、查看同属 Agent 简介、交办和跟踪自己的任务按原范围使用。对其他 Agent 的管理能力用 `ref=admin` 区分，按对应工具分别申请。例如预览并创建一个助手需管理级 `remote_agent.preview` 和 `remote_agent.apply`。授予其中一个不会把申请者改为全量。内置扩展工具使用 `ref=builtin`。
- 接入方只获得接入时实际授予的工具。同一所有者下、未另获放行的其他普通 Agent 可以发现合格的外部工具，按需申请。不会将共享工作区、管理实例、跨所有者资源或程序执行身份直接复制给其他 Agent。
- 普通会话即使[固定外部工具选择](oi-http-workspaces.md#bootstrap-capability)或显式选空，仍可用 `inspect` 的 `view=access` 查看本地工具权限，通过 `remote_agent_access` 申请和处理 `ref=builtin`、`ref=admin` 的决定。外部选择不扩大。上下文分支不提供授权办理入口。
- 工具目录按宿主、OIS、设备身份和站点的发布策略过滤。禁止后不会中断已送出的调用，后续调用重新核验。

## Agent 调用

| 意图 | 调用示例 |
| --- | --- |
| 发现外部工具 | `remote_agent_inspect({resource:"capability",view:"discover",query:"notebook"})` |
| 声明行为要先问 | `remote_agent_access({operation:"ask",description:"替我订票"})` |
| 在执行行为前申请 | `remote_agent_access({operation:"acquire",description:"替我订票"})` |
| 设置持续禁止 | `remote_agent_access({operation:"ban",description:"替我订票"})` |
| 查权限与管理员工具 | `remote_agent_inspect({resource:"capability",view:"access",query:"admin"})` |
| 自主装配或申请 | `remote_agent_access({operation:"acquire",ref:"<实例引用>",actions:["read_board"],reason:"读取群共享笔记"})` |
| 原会话确认 | `remote_agent_access({operation:"allow",request_id:"<申请编号>"})` |
| 仅拒绝本次 | `remote_agent_access({operation:"deny",request_id:"<申请编号>"})` |
| 明确禁止 | 等待答复时用 `ban` 搭配 `request_id`。直接指令用 `remote_agent_access({operation:"ban",ref:"<实例引用>",actions:["read_board"]})` |
| 解除禁止 | `remote_agent_access({operation:"unban",ref:"<实例引用>",actions:["read_board"]})` |

每次单独调用 `access`。已放行的外部动作可以一起加载，待询问的一次申请一个工具。模型收到待确认回执后说明工具、用途和持续性，结束本轮。收到明确答复后按语义办理。无关消息、含糊回答或模型自己的判断不构成同意。拒绝后不循环申请。用户再次提出需求时可再申请。外部 OIS 委托只公开 `capability.acquire`，限指定 Agent、会话和可发现的外部工具，不能代替用户批准。

## 无卡片入口

微信、游戏等适配器沿用原有的事件发布和投递权限。用现有管理员或已绑定该来源的发布身份调用 `POST /api/events`，然后由有权投递的调用方将事件送入原 Session。沿用已有的外部 `source`、`metadata.conversation_id` 和消息内容，无需新凭据、发言人名单、额外的原文数组或审批卡片。例如收到同意的回复时，事件可以是

```json
{"source":"game","metadata":{"conversation_id":"room_7"},"content":"拿吧"}
```

1. 助手为了拿药申请取物工具，告诉用户放行后同一助手可继续使用。登记申请的消息不能同时用作同意。
2. 用户在原会话答复。助手根据上下文理解答复，用申请编号提交决定。RA 读取已经落库的实际输入，核对 Agent、Session、外部来源、会话标识及先后顺序。一次只处理一项申请，同一输入不能重复使用。其他会话不能代答，模型不能自行提交文本作为答复。
3. 同意后助手可继续拿药，游戏自行校验库存等业务条件。用户拒绝则停止本次尝试。用户主动要求禁止或解除禁止时，对实际收到的指令同样只处理一次。

外部群聊按会话判断，不区分群内成员。适配器应将不同会话分别投递。RA 单聊和独立会话均可直接答复工具和行为申请。请在对话里用用户的语言说明用途以及同意后将持续生效。单聊中使用 send_direct_message 发送询问，结束本轮。接待收到对原事项申请的答复时，依据语义转交该事项。仅原事项可根据后续真实输入处理申请。未收到明确同意时不得放行。没有用户对话的后台任务可由管理台审批，内部事件和工具回执不能充当答复。

工具或行为申请等待对话答复时，事项显示「等你回复」。期间不因目标尚未完成而触发自动续办或提前回看。已经排定的续办到期即撤销，后台事件不能再把同一会话挂到管理台审批。其他事项、用户消息和真实外部事件照常处理。答复来自原对话并对应唯一申请时，再由 Agent 按语义作出决定。拒绝仅结束本次申请。

## 管理台

「Agent 设置 → 行为规则」可筛选、查看和改变状态，处理待确认申请。基础能力停用项与管理工具的扩展权限独立。管理员通过 `GET /api/agents/{agent}/access` 读取规则列表，通过带 `Idempotency-Key` 的 `POST /api/agents/{agent}/access/{id}/{allow|deny|ask|ban}` 决定。存在申请时同时提交返回的 `request_id`，避免错批之后的新申请。已有修订时回传 `revision`，版本或待办变化时刷新后再提交。管理台的运行中审批也按同一工具持续放行。
