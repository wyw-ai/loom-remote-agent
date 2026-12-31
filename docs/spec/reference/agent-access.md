# Agent 工具权限

[remote-agent 七个操作](agent-management.md)中，`inspect` 发现工具，`access` 管理自己的工具权限和装配。其余五项负责预览、应用、交办、控制和跟踪。入口只传递真实消息和身份信息，授权判断由 RA 统一执行。

## 每个 Agent 和工具只有一种当前状态

权限按所有者、Agent ID、实例引用 `ref` 和单个动作 ID 区分。同名工作区、不同主机、同一个应用的不同动作独立。状态持久保存，换会话、换入口、重启不清空。操作参数不参与匹配。

| 状态 | Agent 行为 | 如何改变 |
| --- | --- | --- |
| 放行 `allow` | 已加载可调用，未加载自行装配 | 用户收回后回到待询问，明确禁止后变成禁止 |
| 待询问 `ask` | 有实际需求时说明工具和目的，等待答复 | 同意后持续放行。拒绝本次后仍为待询问，停止当前尝试 |
| 禁止 `ban` | 不调用、不主动申请。已加载的工具再次调用时同样受限 | 用户明确解除后回到待询问。管理员也可直接改为放行 |

`active` 只表示本轮是否加载。`pending` 表示有一项申请正在等答复，此时状态仍然是待询问。没有次数、会话时长、文件名、业务参数等授权条件。业务动作本身的输入校验、资源归属、接入端授权和独立执行审批仍有效。

## 默认与继承

- 初始全量 Agent 跟随当前所有者可用的能力。获批升为全量的普通 Agent 使用相同规则。明确禁止的工具仍被禁止。新建全量 Agent 或升级为全量需要管理员批准。已有 Agent 不因名称、创建顺序或重启自动晋升。
- 普通 Agent 默认有会话笔记读写、历史和事件查询、提问、唤醒及七个管理入口。文档服务可见时有 `oi.docs`。宿主上限与 `basic_tools_disabled` 优先，原有显式关闭项保持关闭。
- 管理自己的会话、查看同属 Agent 简介、交办和跟踪自己的任务按原范围使用。对其他 Agent 的管理能力用 `ref=admin` 区分，按对应工具分别申请。例如预览并创建一个助手需管理级 `remote_agent.preview` 和 `remote_agent.apply`。授予其中一个不会把申请者改为全量。内置扩展工具使用 `ref=builtin`。
- 接入方只获得接入时实际授予的工具。同一所有者下、未另获放行的其他普通 Agent 可以发现合格的外部工具，按需申请。不会将共享工作区、管理实例、跨所有者资源或程序执行身份直接复制给其他 Agent。
- 普通会话按需加载。显式固定工具的会话（含空选择）不能自行扩大选择范围。目录仍按宿主、OIS、设备身份和站点的发布策略过滤。禁止后不会中断已送出的调用，后续调用重新核验。

## Agent 调用

| 意图 | 调用示例 |
| --- | --- |
| 发现外部工具 | `remote_agent_inspect({resource:"capability",view:"discover",query:"notebook"})` |
| 查权限与管理员工具 | `remote_agent_inspect({resource:"capability",view:"access",query:"admin"})` |
| 自主装配或申请 | `remote_agent_access({operation:"acquire",ref:"<实例引用>",actions:["read_board"],reason:"读取群共享笔记"})` |
| 原会话确认 | `remote_agent_access({operation:"allow",request_id:"<申请编号>"})` |
| 仅拒绝本次 | `remote_agent_access({operation:"deny",request_id:"<申请编号>"})` |
| 明确禁止 | 等待答复时用 `ban` 搭配 `request_id`。直接指令用 `remote_agent_access({operation:"ban",ref:"<实例引用>",actions:["read_board"]})` |
| 解除禁止 | `remote_agent_access({operation:"unban",ref:"<实例引用>",actions:["read_board"]})` |

每次单独调用 `access`。已放行的外部动作可以一起加载，待询问的一次申请一个工具。模型收到待确认回执后说明工具、用途和持续性，结束本轮。收到明确答复后按语义办理。无关消息、含糊回答或模型自己的判断不构成同意。拒绝后不循环申请。用户再次提出需求时可再申请。外部 OIS 委托只公开 `capability.acquire`，限指定 Agent、会话和可发现的外部工具，不能代替用户批准。

## 无卡片入口

通过 `scripts/deploy.py` 启动 RA 时，可以按需设置 `LOOM_EVENT_SOURCES=wechat,game`。启动器为每个指定的来源单独生成并复用 `<state>/ra/source-<来源>.header`，只把对应文件只读挂载到该适配器。移除来源并重启后该凭据不再加载。直接启动二进制时，在 `LOOM_AUTH_JSON` 单独配置带 owner、source=true、source_id 的来源身份。微信 Link 将该文件配置在 `ra_source_header_file`，其他管理和投递路径仍使用原有配置。没有设置来源时，原有普通聊天继续工作。

适配器以专属来源身份向 `POST /api/events` 发送事件，照常把该事件投递到原会话。服务端用已认证的 source_id 标注来源。适配器仅为可归属的原消息提供 metadata，例如

```json
{"conversation_id":"room_7","origin_messages":[{"id":"m42","sender":"user_3","text":"同意"}]}
```

对允许用户直接办理工具权限的消息来源，设置 `LOOM_ACCESS_AUTHORITY_JSON`。以下仅为身份映射示例。

```json
[{"owner":"example","source":"wechat","conversation":"room_7","sender":"user_3"}]
```

身份映射只确认谁能在这个入口表达决定，不预授任何工具，也不要求逐项登记工具或回复词。RA 重新读取当前事件，核验来源、会话与发言人、消息新鲜度、时序和重复使用。申请答复必须针对同一上下文的未决请求。同一个发言人在同一会话一次只答复一项。其他会话只能看到工具正在申请，不能看到理由和申请编号。模型不能填写发言人、提交引文或复用旧消息。混合消息、引用、截断、发言人不明时不能改变权限。未配置可信身份的入口仍可正常聊天，申请交给管理台处理。

## 管理台

「Agent 设置 → 工具权限」可筛选、查看和改变状态，处理待确认申请。基础能力停用项与管理工具的扩展权限独立。管理员通过 `GET /api/agents/{agent}/access` 读取工具列表，通过带 `Idempotency-Key` 的 `POST /api/agents/{agent}/access/{id}/{allow|deny|ask|ban}` 决定。存在申请时同时提交返回的 `request_id`，避免错批之后的新申请。管理台的运行中审批也按同一工具持续放行。
