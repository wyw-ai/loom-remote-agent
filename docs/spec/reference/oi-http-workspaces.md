# 接入 OIS、管理工作区与配置 Agent 工具

<a id="standard-oi"></a>
## 首次装配

标准入口先由 OI 复用或启动 DevOps，再由 DevOps 安装 RA。RA 使用安装时提供的私有 `ra-connection.json`，按 OIS 实例号发现并校验消费者目录中的 Code Mode 和 DevOps。只向已确认的服务提交消费者凭证。身份不一致、目录未就绪、授权不足时报告原因，禁止创建替代 OIS 或切换到其他连接。复用已有连接和数据库时不覆盖模型、会话或现有 Agent。

安装程序通过 [standard_oi.py](../../../scripts/standard_oi.py) 生成原生 OI 连接和按所有者划分的 `LOOM_AGENT_DEFAULTS_JSON`。可选的 `initial_apps` 数组逐项指定 `ois_instance_id`、`instance_ref`、`channel`、`app` 和非空 `actions` 操作名列表。仅创建未显式选择能力的标准 Agent 时，将唯一匹配的授权实例和具体操作固定到允许及默认选择。目录尚未同步时重试创建，禁止以其他实例、通配授权或整项授权代替。已有 Agent 不随新配置或新增操作扩权。Code Mode 作为执行通道，无需向 Agent 暴露管理令牌。

标准连接可带 `workspace_id`。安装程序在同一 OIS 消费目录中核验当前主机、通道、管理实例、项目执行实例、绑定修订及已发布成员，用 RA 的项目引用和具体操作生成该所有者的 `discover` 规则。项目缺失、身份冲突或必要能力未就绪时停止装配，不猜项目。省略该字段时维持原有发现范围。共享项目不加入 `personal_workspace`、默认或允许选择，也不为整个连接开启发现。

验收时只向 `POST /api/agents` 提交 `id` 和 `name`。在新建会话中，`remote_agent_inspect` 在 `resource=capability, view=discover` 下应将未获准且可申请的共享工作区文件、技能和 Shell 操作标为 `ask`。`remote_agent_access` 申请获批后，核对该 Agent 跨会话保留 `allow`，其他普通 Agent 仍需自行申请。由 Agent 发现 DevOps、预览、应用并核对安装，重启后核对实例、业务数据和已有设备无变化。再验证 Agent 显式空配置、其他账户、无效实例和操作减少均不会意外获得授权。

## Agent 操作应用商店

应用商店由 DevOps OIApp 经现有工具发现与目标路由提供。先用当前 Run 已加载的实例查询 `inspect(view="store")`，按 `cursor` 翻页。根据用户用途和环境选择条目，使用完整的源和条目标识。出现同名设备、不同来源或多个可能改变的环境时先明确范围。

通过 `options(intent="install")` 取得候选，在同一实例预览并核对步骤。只有套件且用户同意跳过缺项时才提交 `changes.allow_partial=true`。提交后保留操作号，继续查询到终态。遇到 `no_change` 直接说明复用，遇到 `partial` 列出跳过项。终态不明先回查，避免重复安装。详见 DevOps 的 `docs(doc="store")`。

按[搜索结果](#tool-exposure)选择入口。`direct=true` 的操作只在模型顶层调用，Lua 中找不到该操作是预期行为。若当前目标缺少可用入口，报告具体缺项，不切到其他生产连接。验收分别核对模型发现的签名、实际 ToolCall、DevOps 操作终态和设备回读。预览成功或外部代转都不能证明 Agent 已完成安装。

Code Mode 的 Lua 通过 `return` 返回值或表。运行时没有 `print`，工具说明和对应的程序错误都应给出返回方式。若先前的子调用可能已经产生变更，先查回执再决定是否重试。

> **实例目录协议。** 按 [OI 实例发布](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/service.md#instance-publication)发现能力。RA 按 [Agent 工具配置](#app-selection)生成本轮 Env，去掉 Service。下文按此目标说明装配流程。现有部署仍依赖 Service，差异及存量字段见[上线版核对](#service-baseline)。

对 `per_subject` 目录，Workspace 插件将用户和 Agent 映射到通用的 `actor1.<owner>.<actor>`，双方使用同一版本的身份契约。RA 从已绑定的 Run 取得用户、Agent 和会话，生成 Core 的 `invocation.caller` 与并列的 `session_id`。会话作用域与 Agent 身份分开。模型输入、Code Mode 子调用均不能指定调用者。提交重试仍逐项比较原始命令。跨版本要排空受影响的请求、同时更新 RA 和 OIS，再恢复工作区流量。签发域和编码见 [OI 目录身份契约](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/workspace-directories.md)。该约定适用于工作区，管理 SDK 和其他应用的调用身份需分开核验。

新连接通过 HTTP 发现、配对并同步授权目录。原生绑定完成后，管理和执行请求通过[内嵌 OIC SDK 与 Core](#oi-events)送往 OIS。`transport: oi-http` 是目录适配器配置，不能据此推断实际调用走 HTTP。[按应用或设备选择](#selection) · [远程装包](#package-manager) · [显式刷新](#refresh-tools) · [升级核对](#service-baseline) · [目标与验收](../goals/oi-http-workspaces.md)

<a id="first-use"></a>
## 新建 Agent 的工作环境与跨设备授权

[目标与 Word 验收](../goals/oi-http-workspaces.md#first-use) · [目录和计划](../../../src/catalog/access.rs) · [执行](../../../src/engine/tools/access.rs) · [隔离验收](../../../tests/first_use_e2e.py) · [本机实测记录](../../acceptance/agent-first-use.md)

**准备一次。** 站点用官方 Workspace 发布项目，目录策略为 `per_subject` 且 `subject_kind=agent`。OIS 只接受授权 Core 签发者，RA 传稳定的账户与 Agent 身份，OIC 在首次文件操作时分配目录。Code Mode 的执行器由对应 OIS 连接授权。部署者另行发布桌面工作区，根目录由设备用户确认。不能用 Host 名推断桌面路径。安装 Workspace Bundle 1.3 时对独立目录显式传入 `--set directory_mode=per_subject --set subject_kind=agent --set apps=filesystem --set read_only=false` 并指定全新的专用根目录。默认共享工作区不能充当独立目录。配对时为该实例批准当前 RA 部署的主体签发权限。站点仅配置了普通 OIS 连接、没有主体授权时，RA 不能凭模板宣称已经建立私有环境。

没有显式选择的标准模板优先使用站点指定的个人工作区。若站点已指定 `initial_apps`，仅在显式指定 `personal_workspace` 时追加个人工作区。两者都没有指定时，仅在已经允许且符合条件的项目唯一时选入。默认选用可用的文件与技能操作，不从目录策略推导 Shell 权限。显式 `allowed_selection`、`default_selection`（包括空数组）优先。指定的项目不可用或有歧义时不选共享目录。现有 Agent 保留配置。个人工作区、可发现设备均通过同一个授权实例目录投影。

部署可用 `LOOM_AGENT_DEFAULTS_JSON` 按账户配置。下列占位值换成该账户管理员从 `GET /api/agents/{id}/capabilities?all=true` 看到的完整 ref。编排方不得使用显示名或列表顺序代替 ref。

```json
{"qa":{"personal_workspace":"<个人工作区 ref>","discover":[{"ref":"<已发布的 Windows 项目 ref>","actions":["write_file"]}]}}
```

**从一条已配对连接开始。** 如果希望初始允许和默认选择都为空的标准 Agent 也能发现普通应用，管理员可为指定账户启用连接范围的只读发现。`GET /api/agents/{id}/capabilities?all=true` 中目标行的 `instance` 就是 RA 连接名，对应 `GET /api/plugins` 中官方 `internal-tools` 的实例 ID。不要使用主机名、`instance_ref` 或 OIS 自身的实例 ID。以下 `LOOM_AGENT_DEFAULTS_JSON` 示例须换用实际 owner 和连接名。

```json
{"qa":{"discover_connections":["oi-0123456789abcdef"]}}
```

`discover_connections` 默认为空。该配置允许指定连接上已认证、可供该账户使用的普通应用进入发现目录。原来没有权限的操作默认待询问。其他连接、设备管理、工作区、Code Mode 及单独凭据的转发目标不因此可见。已明确指定 `discover` 的 ref 只新增其列出的 action。发现本身不选入工具。管理台或可信原入口同意后，将对应 Agent 和具体操作记为放行。派发时复查当前授权，不因同一工具的参数变化再次提问。连接收窄后不得继续使用上游已撤销的操作。

**一次推理。** 每次 Run 首轮在 `remote_agent_inspect` 的描述中给出至多 12 个可见设备的名称和系统。只读本地已同步目录，不在用户发言时轮询设备，不把所有操作签名装入模型。基础工具继续由宿主、模板、插件和账户工具上限共同决定。模板本身不授予管理员、发布和设备安装权限。标准 OI 中 DevOps 可执行的操作取决于安装时提供的实例授权。

| 阶段 | 约束 |
| --- | --- |
| `remote_agent_inspect({resource:"capability",view:"discover",query?,connection?,host?})` | 查看同一账户可发现的设备、项目和应用。按 `ref` 和动作 ID 核对工具，区分 `allow`、`ask`、`ban` 与当前装配标记 `active`。不返回本地路径、令牌或执行绑定。 |
| `remote_agent_access({ref,actions})` | 单独调用，可装配已放行的工具。禁止的工具不能使用或再次申请。 |
| `remote_agent_access({ref,actions,reason})` | 对待询问工具说明申请用途。管理台能处理挂起的申请。助手从原会话收到明确回复后，使用 `request_id` 和 `operation` 办理同意、拒绝或禁止，见[工具权限](agent-access.md)。 |
| 继续 | 核对 Agent、会话、目标、目录版本和动作绑定。在目标已装入后使用 `target`，避免混用同名工具。上游授权、Agent 权限和执行审批继续生效。Code Mode 遵守相同范围。刷新不增加授权。 |

使用管理台[工具权限](agent-access.md)查看每件工具的状态。对于等待管理台审批的工具调用，用 `GET /api/access-requests` 查询未完成的申请，支持 `agent_id`、`chat_scope`。通过 `POST /api/tool-calls/{id}/approval` 提交原始 arguments、allow 和幂等键。Chat 由可信收件记录定位，只展示当前对话中可管理 Agent 的申请。

批准一项工具会持续放行当前 Agent 对该工具的访问。例如，批准 Windows 项目的 `write_file` 后，Agent 在其他会话可以再次使用该操作，不会获得另一个项目的写入权。RA 不把文件名、写入模式、调用次数等参数作为放行条件。文件服务仍须核对目录和实际操作约束。Filesystem 1.1 可通过 `zip_entries` 写通用 ZIP 包，包括 Word 的 OOXML 部件。

**复现。** 设置 `LOOM_TEST_BIN` 指向本次 RA 构建，执行 `python tests/first_use_e2e.py --bundle <本机 Workspace 构建目录> --code-mode <Code Mode 的 app.yaml>`。测试使用脚本模型、隔离 Redis、OIS、两个 OIC 和真实文件。默认桌面是临时目录，指定 `--desktop` 会在该目录保留唯一命名的虚构简历。额外的反例只写入临时测试空间。脚本不代表外部模型的选择能力。

<a id="device-join"></a>
## 管理员添加设备

1. 官方插件启用且连接已绑定时，管理员对 `POST /api/oi/device-invitations` 提交空对象。RA 从认证身份取得账号，校验本站 OIS 地址、实例、连接归属与自动同步。设备接入不要求先创建或指定 Agent，网页不能覆盖账号、目标地址或受托对象。
2. 返回 `host_id`、`instance_id`、`expires_at` 和一条 Windows PowerShell 命令。邀请仅用于此次设备接入，禁止记录到聊天、日志和长期配置。安装包按签发时指定的 SHA-256 校验。设备通过 HTTPS/WSS 对接 OIS，回环开发允许 HTTP。
3. 设备在本地确认范围后，OIS 发布获授的项目执行能力，后台发现任务更新账号目录。RA 对紧凑 JSON 数组 `["workspace-device-owner-v2",owner]` 的 UTF-8 字节计算 SHA-256，取小写十六进制作为站点内不透明的受托对象。OIS 通过认证的签发通道核对它。工作区的实际调用身份、按主体隔离的文件目录不变。
4. `GET /api/oi/device-invitations/{host_id}` 仅在本站账号、连接、Host 和工作区目录均匹配时返回 `ready` 与 `workspace`。签发和查询不修改 Agent，不创建会话，不调用模型。
5. 管理员可在账号内选择 Agent 并点击「授权并新建会话」。网页按该 Agent 的当前修订补充工作区允许范围和默认加载项，保留已有的部分授权及其他默认项，保存后直接打开会话。该 Agent 的已有会话和事项也从下次 Run 起使用新配置。其他 Agent 须在「外部能力」中分别配置。管理端 `capabilities?all=true` 列出候选。设备接入和自动同步本身不增加 Agent 权限。

[部署条件和手工验收](../../../deploy/README.md) · [Windows 隔离验收](../../../tests/device_join_windows.py) · [网页操作断言](../../../tests/device_join_windows.cjs)

<a id="device-apps"></a>
## 发现应用和我的设备

管理员通过左下角齿轮进入 **Loom OI** 分组。两个页面显示本站当前账号的设备。切换「授权对象」时仍可选择相同的电脑，应用可用状态、安装委托和更新委托按选中的 Agent 展示。一个普通工作区的可见性不代表其 Host 同意管理。整个流程无需创建 Session 或让模型调用工具。

1. **我的设备**（`/webui/#view=devices`）选择 Agent 和目标设备。新设备在 Registry 接入命令中可选应用管理。现有 Windows 设备可复制网页命令，在设备上核对 OIS 和设备身份，确认发布者、需要委托的本地包完整列表（如 `bundle:workspace,code-mode`）及可选只读目录。命令下载并核验站点发布的 Windows 安装包，重启 OIC。重新检查后生效。未授权、已离线、没有已登记设备分别提示下一步。
2. **发现应用**（`/webui/#view=discover`）从所选设备的自动 Registry 分页读取可见版本，按设备平台、架构和发布状态筛选。不同类型或发布者的同名包各自展示。未经本机允许的发布者只能浏览。选定版本后预览下载摘要、应用、操作和实例。单包可只安装。选择「安装后启动实例」时，预览列明目标设备、实例、允许自动发布的操作及拟授予选定 Agent 的范围。可以只启动而不授权给 Agent。补授需核对批准范围，不能从启动决定推断消费权。变更任一选择会使旧预览失效。工作区 Bundle 须填写本机已批准的准确目录，只授权文件读取。
3. **我的设备**核对安装版本、实例就绪与登记状态。升级在确认前列出要暂停和重启的实例。先停止、移除引用实例再卸载，涉及管理实例时逐个列出会一并移除的子实例，确认的修订不匹配则重新核对。移除保留工作区文件，卸载 Bundle 后列出保留的成员包。实例的就绪、发布和 Agent 可用状态分别显示。升级沿用原有范围，新增操作不自动获得授权。
4. 管理员在「我的设备」可独立授予或撤销[Agent 更新委托](#device-updates)。修改或撤销 OIC 本机的管理许可在设备上完成，见 [OIC 本机命令](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/cli.md#app-management)。本机未同意的权限扩大、其他来源的包或其他所有者的实例不能通过该网页操作。

`GET /api/agents/{id}/device-apps` 读取设备清单。操作使用 `POST /api/agents/{id}/device-apps/{channel}/{action}`，正文为操作参数。只接受查询、安装计划与提交、升级、回滚、更新策略、卸载、启动、停止、移除这组操作。RA 依据认证身份生成受托对象并核对 OIS 实例。网页不能提交 OIS 地址、连接、凭据或受托对象。RA 只投影展示所需的返回字段。安装及升级预览均指定版本和 SHA-256，安装按原计划提交。切换设备会丢弃旧响应，不自动重放变更请求。

单包启动预览列明实例、拟自动发布的成员和授权影响。勾选授权时，`plan_install` 请求 OIS 签发消费计划，`install_app` 提交原始 `plan_id` 和 `grant:true`。RA 只把计划交给 OIS 执行。收到成功回执后核对本站目录、账号、Host、通道、应用实例、发布者、包名、操作与修订，再按选中 Agent 的修订号将核准的操作写入允许范围和默认加载项。并发修改冲突时保留安装结果，不覆盖 Agent、不重放安装。其他 Agent 可在后台另行授权。网页管理 API 仅允许管理员调用。Agent 发起的受托安装沿用下述单次 Run 提交机制。

变更后立即刷新这个连接的共享目录。返回 `refresh` 为 `ready` 表示已在所选 Agent 的可用能力中核对实例，`available` 表示账号目录已可选、尚未确认给该 Agent 的授权，`synced` 表示目录已同步，`pending` 表示设备操作已提交但尚未核实目录，后续沿用周期同步。列表中的 `agent_available` 只反映当前 Agent 可选范围。同一 Agent 的新旧会话和 Matter 都按最新配置开始下一次 Run。运行中的目录保留快照，撤权后立即拒绝新的派发。

升级已有站点先执行[存量设备迁移](../../device-subject-migration.md)，再按[发布与就绪检查](../goals/webui.md#webui-release)更新 RA。WebUI 资源清单不变，保留现有插件版本、启用状态与访问范围。

[Windows 联验脚本](../../../tests/device_apps_windows.py)使用临时目录、回环 HTTPS/WSS、本机 RA、OIS、Registry 和独立 OIC 配置。传入 `--bin`（含三个可执行文件）、`--registry`（Registry 的 app.yaml）、`--publisher`、两个 `--catalog`（含 manifest.json 和对应发行包）、`--browser`。需要 Node、Playwright 和 Chromium。另用 `node tests/device_apps_browser.cjs` 验证切换、过期响应和非管理员视图。

<a id="connection"></a>

## 首次接入与多个 OIS

1. 单机管理员登录后，RA 后台检查已知回环地址、默认端口 25100、示例端口 25220 和宿主指定的 `LOOM_OI_LOCAL_URL`。打开「OI 连接」也可手动重查。通过 `/.well-known/loom-oi` 的协议和稳定实例 ID 识别新版 OIS，页面仅向管理员提供连接操作。组合部署使用初始化时配置的 OIS 地址，不以各 Pod 的回环地址识别 Host。
2. 「连接 Loom OI」只提交 OIS 的 URL。RA 按 OIS 的稳定 `instance_id` 识别逻辑部署，为每个消费身份独立同步获授的实例与成员。公开能力按公开范围使用。受保护成员由管理员在 OIS 确认验证码和范围，RA 后台保管消费凭据。两站管理令牌各留本站。
3. 一个 Agent 可关联多个 OIS。默认连接只影响向导预选。按[同一能力选择器](#app-selection)跨 OIS 和设备多选，不能合并不同凭据的权限。

管理 API 为 `GET /api/oi/local`、`POST /api/oi/connect`（`{url}`，主动授权可附 `authorize:true`）和 `POST /api/oi/pairings/{pairing_id}/complete`。每次调用都固定 OIS 实例和 Action 来源。远端配对须使用 HTTPS，本机可用回环 HTTP。更换地址先核对 OIS 身份，不得把历史选择迁给同名实例。

<a id="catalog"></a>

## 两个插件共用一份实例目录

`internal-tools` 负责按受信连接同步实例、成员签名、来源、资源范围、授权和修订，处理鉴权与调用适配。`workspace` 在这份目录中解释工作区契约，仅向获准的管理入口查询项目详情。两个插件都不在 RA 建立第二份发布对象。OI 单独运行也可以恢复实例、自动发布和核验授权。

| 目录中的用途 | RA 如何装配 |
| --- | --- |
| `loom.oic.v1` | 内置 `oic` 管理实例。设备上线后独立核对安装、升级等管理委托。 |
| `loom.workspace.manager.v1` | 受信 Workspace 管理 App。即使项目为空也可按授权列举和创建项目。 |
| `loom.workspace.v1` | 按项目身份与管理记录关联，把绑定的实际成员作为同一个项目展示。仅有执行权时也能选用项目。项目管理操作单独授权。 |
| 普通 App 实例 | 逐实例列出实际获授的操作，保留 Host、实例与具体来源。不得把同一包下不同实例合并成一个选择。 |

- **验证。** 插件核对 OIS 身份、获准发布者、能力声明、成员签名及绑定。名称前缀和文件工具组合不能证明项目身份。已知项目声明缺失、冲突或插件未启用时，保留禁用原因，绝不将其内部专用实例改作独立入口。
- **同步。** 首次连接、登记变更、周期和手动刷新复用同一流程。按连接及消费身份取完整分页，按修订更新，旧响应不得覆盖新状态。同步失败标记过期，明确撤权立即生效。无法核实权限或来源时拒绝派发。
- **控制。** 自动发现、管理入口显示和允许选择相互独立。接入新实例只更新候选。开启管理页不增授管理权，关闭插件不卸载实例。没有工作区也能单独使用获准的普通 App。

<a id="management"></a>

## 工作区管理

「设备与工作区」与「Agent」「OI 连接」同级。连接页负责连接和授权，工作区页按 OIS 和 Host 汇总获准查看的项目。页面显示名称、稳定别名、环境、所选 App、实例状态、可用成员、执行绑定和故障原因，并按当前账号的历史 Run 快照列出关联 Session。同一会话多次加载同一项目只列一次。这份关联用于删除前核对，不能据此判断当前工具权限。管理数据来自 OI。

| 管理意图 | Workspace 管理 Action | RA 处理 |
| --- | --- | --- |
| 浏览与诊断 | `list_workspaces(cursor, limit)`、`get_workspace(workspace_id)` | 分页合并项目状态，区分期望状态、实际实例和执行发布。 |
| 选择环境和 App | `list_available_apps(environment)` | 展示当前环境可用的已装包和配置项。缺包可由 Host 管理员本机安装，或经获准的 [设备管理 App](#package-manager) 补齐，完成后刷新候选。 |
| 创建或修改 | `create_workspace(name, environment, apps)`、`update_workspace(workspace_id, revision, changes)` | 提交定义或增减 App。过期修订须刷新后确认。按请求身份查回进度，避免超时后重复创建。 |
| 启停、恢复或删除 | `start_workspace(workspace_id)`、`stop_workspace(workspace_id)`、`delete_workspace(workspace_id)` | 失败时显示具体实例和重试入口。停止后可用原 ID 恢复。删除前展示关联 Session，删除不删项目文件或共享包。 |

管理操作交给 Host 上的官方 `workspace` OIApp。[管理调用](../../../src/catalog/workspace_manager.rs)与工具调用共用[来源和传输选择](#oi-events)，回执按管理请求归位。管理 App 保存项目定义和期望状态，按项目请求 OIC 配置、启动和登记独立实例。管理 App 维护项目与实际成员的关联。OIS 核验登记、成员绑定和发布范围，管理与执行分别授权。改名、启停和增减 App 沿用原工作区 ID，删除后同名重建取得新 ID。RA 不持有可独立改写的第二份定义。

管理页可见准备中、部分可用、已停止、离线和失败的项目。为 Agent 新增工作区时须有获授权的可用成员。部分可用时只装配有效成员，显示其余成员的状态。已有配置保留失效项和原因，其他项目及历史仍可访问。即使全部工作区离线，也能继续纯对话。关闭页面、取消默认加载或停用 RA 插件不停止 Host 实例。

<a id="package-manager"></a>

## 通过设备管理 App 安装并使用应用

独立 OIC 由宿主和内置 `oic` 管理 App 组成。配对时确认可远程管理的范围，OIS 核验登记并自动发布受保护的管理成员。只批准上线不开放安装权。设备管理、项目管理与项目执行分别授权，仅本轮已加载且仍获准的成员可供 Agent 使用。RA 不下载包或执行安装。

**首次接入后的选择。** 设备配对批准的管理调用方可以是 RA 的受限消费身份。RA 另按本地授权，核对 OIS、Host 身份和宿主内置成员。设备邀请只指定账号。接入后，管理员可为同一账号下的多个 Agent 分别配置获准的管理成员，也可以暂不分配。普通 App 与设备同名不会自动选中。仅授予 RA 连接权限时，Agent 仍不可管理。需要在每次 Run 自动加载管理操作时，在目标 Agent 的允许范围内设置默认项。刷新不能代替授权。

| 步骤 | 调用与判据 |
| --- | --- |
| 定位 | Agent 用 `search_tools` 找到已选 Host 的管理成员，通过 `code_exec` 调用 `get_host`、`list_apps`、`list_instances`，核对主机、包和已有实例。此处和下文列的是 OI Action，模型按返回的工具名和目标调用，例如 `oic_get_host`。 |
| 预览 | 对可信 HTTPS 发布地址直接调用 `plan_install`。无需 Registry。需要按名称检索时，才按授权使用 `add_registry`、`search_packages`。 |
| 确认 | 计划列明目标 Host、来源、平台、版本、产物摘要、实例、待发布成员及拟授权的调用身份。RA 同时展示目标 Agent、对其全部会话和事项的影响及工具别名。已有授权覆盖时直接执行。否则由有权者一次确认本次所需变更，各方仍独立核验。缺少授权时报告未满足的条件。 |
| 安装与启动 | 调用 `install_app(plan_id)`。安装并使用的计划已包含创建或复用实例、启动与登记，逐项核对结果即可。只装包时不启动，后续可按需调用 `create_instance`、`start_instance`。计划、产物或授权范围改变时重新核对，旧批准不能用于不同内容。结果不明时按原请求查进度，重试复用已完成步骤。 |
| 自动发布 | OIC 上报真实实例、成员与就绪状态。OIS 核对可信来源、声明和允许发布范围后更新目录。安装成功不证明已发布，发布不授予消费权。断线或停用时撤下可用状态，不改指其他实例。 |
| 安装并使用 | 由预授权或本次确认覆盖具体操作。OIS 授予相应消费范围，RA 核对实际发布后将获准操作加入目标 Agent 的允许范围和默认加载项。发起 Run 用 [`refresh_context({"scopes":["tools"]})`](#refresh-tools) 载入更新。所有会话与事项从下次 Run 起使用新配置。单纯安装、发布或发现不会授予使用权。 |

安装和实例契约由 `loom-oi/docs/spec/reference/packages.md` 维护。[Windows 安装 Browser 验收](../goals/oi-http-workspaces.md#windows-bundle)

<a id="app-selection"></a>
<a id="selection"></a>

## 在 Agent 上配置工具

### 选择接口

1. 读 `GET /api/agents/{id}/capabilities`。管理员编辑允许范围时用 `?all=true` 读取上游已授予的候选。列表把工作区项目和普通实例分成 `kind=workspace` 与 `kind=app`。切换分组无需再发现或保存。
2. 将每行的 `ref` 和所选 `actions[].id` 原样提交。整项写作 `{"ref":"…"}`，逐项写作 `{"ref":"…","actions":["…"]}`。不要用名称、Host 或 `target` 拼接 ID。`whole=false` 表示仅能选指定成员。
3. 用 `PATCH /api/agents/{id}` 更新 `allowed_selection` 与 `default_selection`。用 `GET /api/agents/{id}` 核对保存值和只读的 `effective_default_selection`，用 `GET /api/agents/{id}/tools` 检查当前工具。`GET /api/runs/{id}/tools` 用于核对具体 Run 的工具目录。
4. 设备管理员选择启动单包实例时，预览中的 `grant` 由独立勾选决定，默认关闭。受托安装工具按已核验的设备及包授权请求使用权。模型和网页都不能改写受托主体。

### 用户选择什么

一个 Agent 可同时使用多个 OIS 和设备上的实例与项目。Agent 编辑页的「允许」限定可选范围，「默认」指定每次 Run 自动加载的操作。配置对该 Agent 的所有 Matter 和新旧 Session 生效。会话创建、改名和分支都不提供工具选择器。

| 浏览方式 | 分组顺序 | 例子 |
| --- | --- | --- |
| 按应用（默认） | 应用 → 设备 → 实例或项目 → Action | Browser 下选 Windows 的工作浏览器，Workspace 下选 Linux 的 Loom 项目 |
| 按设备 | 设备 → 应用 → 实例或项目 → Action | Windows 下选工作浏览器，Linux 下选 Loom 项目 |

- 搜索匹配 App、Host、实例、项目和操作名。切换视图、折叠、过滤或换页都只改变展示。两视图按同一个稳定引用回显选择、部分选中和失效原因，保留未显示的勾选。重名时展示所属 OIS、设备和可辨认的实例信息。
- 包名、设备名、搜索结果都只是分组。勾选对象须落到具体项目或实例。即使提供批量勾选，也只展开为这次确认的对象，后接入的同类实例不因此入选。同机多个 Browser 也要能逐个选择。
- 每个 Workspace 项目作为一行与普通实例同级。展开按该项目的有效操作选用，不重复列出专用的 Filesystem、Shell 或 Skills 实例。管理 Workspace、安装应用和使用项目各自核权。
- **整项选择**跟随这个实例或项目内今后符合授权和策略的新成员。**逐项选择**只包含明确指定的 Action，即使当时勾完全部 Action 仍保留逐项语义。两种模式都不得隐含订阅、设备管理或未授予的权限。

### 保存和生效

`allowed_selection` 和 `default_selection` 都由稳定对象引用与操作范围组成。实例引用限定 OIS、Host、通道和实例，项目引用限定 OIS、受信管理来源和工作区 ID。操作范围取整项或明确的成员引用集合。工作区成员还要核对其绑定的执行实例、资源范围与操作。显示名、列表位置、包版本、`target` 和 worker 进程号均不能充当引用。绑定修订用于校验，不能以修订名替代主体或身份。

| 时机 | 保存什么 | 影响范围 |
| --- | --- | --- |
| 编辑 Agent | `allowed_selection` 限定可配置的上限，`default_selection` 是其中每次自动加载的子集 | 只加入允许范围的操作可按需加载。修改默认项影响下一次 Run 或显式刷新。收紧授权立即阻断失去权限的操作。 |
| 单项放行 | 按 Agent、具体实例和操作保存 `allow` 决定 | 工具仍满足发现策略、来源和上游授权时，后续 Run 自动加载该操作。不会扩大为整实例，也不改写已保存的默认项。 |
| 创建、改名或分支 | Session 保存所属 Agent、标题及历史关联等信息 | `POST /api/sessions`、`PATCH /api/sessions/{id}` 与 `POST /api/sessions/{id}/branches` 都拒绝工具配置。PATCH 仅接受 `title` 和可选的 `expected_revision`。 |
| 开始 Run | 固定本次 `selection`、实际可用成员、资源范围及绑定修订 | [Chat 接待](chat.md)、普通会话、手动指定和交接后的事项都按承办 Agent 的当前配置装配。已开始的 Run 保留快照，撤权和失效对下一次派发立即生效。 |

会话接口传入 `selection` 会返回 HTTP 400，即使值是 `[]`。`POST /api/sessions/{id}/context/previews` 也遵守此规则，按所属 Agent 的配置预览上下文。

标准和自定义 Agent 的有效默认项包括已配置的默认值和仍有效的显式放行操作。清空 `default_selection` 不会撤销单独放行的工具。全量模式按授权目录动态装配，管理入口、Code Mode、远端 Agent 和共享工作区等受限项仍须符合各自的配置与授权条件。临时上下文分支继续执行只读或模拟限制。

一次配置可以跨设备和 OIS。先在同一受信连接和身份下展开每一项，再合并可用结果，不能拼接不同凭据的授权。例如，Windows 上有两个同包 Browser，Agent 只获准第一个实例的导航。它的所有会话都只能在这个实例使用导航，不能据此启用其他操作或第二个实例。安装委托只按[安装并使用](#package-manager)的明确批准更新对应 Agent。

### 用同一个选择核对两种视图

按应用只勾 Windows 上的 Browser，再按设备只勾 Linux 上 Loom 项目的 `read_file`。切回应用视图，Browser 仍选中 Windows 实例，Workspace 下 Linux 的 Loom 显示部分选中。Windows 的同名 Loom 和 Linux 的 Browser 都未选中。保存后分别在一个已有会话和一个新事项中启动 Run，核对两处加载相同的实例和操作。撤掉 Linux 读取权，该操作不能转给 Windows。完整[验收](../goals/oi-http-workspaces.md#app-selection)还要覆盖过滤、分页、审批与重连。

<a id="environment"></a>

## 当前环境中可核对的入口

1. **来源。** 根据 Agent 的有效默认项和当前 Run 经核验加载的操作，逐项核对 OI 消费授权、Agent 权限、成员可用性与实际执行范围，再按目标汇总。本轮 Env 只描述 OI 入口，不分配独立 ID，不建表，也不提供 Env 增删改或授权接口。每项含 `target`、`kind`（`workspace` 或 `app`），可附 `host`、`host_name`、`host_os` 以及项目别名或实例提示。设备标签只作辨认。项目可说明目录共享范围与绑定修订。没有有效项时省略摘要。保存 ModelCall 输入和工具绑定便于追溯，不能将旧快照当作新授权。
2. **首轮提示。** [默认指令](agent-management.md#self)与环境摘要合计最多 500 个 UTF-8 字节。目录放不下时先省略展示信息、只列目标，仍超限时只给目标总数。保留按需查询入口。预算不裁剪工具签名或授权范围。摘要不带主机路径、凭据、内部工具 ID、文件清单或正文。生成摘要不触发设备扫描、项目读取或目录分配。
3. **查详情。** 调用 `search_tools({"query":"environment"})` 查看环境，按 `next_offset` 传入 `offset` 翻页。再按目标或名称查具体签名，例如 `search_tools({"query":"desk-b/browser"})`。已知可用操作时可直接调用。查询只返回本轮目录与实时授权和绑定仍一致的成员。获准[刷新](#refresh-tools)后按新目录查询，保留此前的提示和回执。发现入口、列出文件和读到正文是三种不同的证据。分支私下推演沿用自己的只读边界。

One 可以从经历、当前认知和 Matter 提出待确认的问题。RA 不给具体经历预设查询或动作。若有几个项目都可能相关，需要再核对当前证据。未加载、操作受限或找不到材料时保留未知，回忆中的来源不能替代本次权限与读取。

<a id="directory-binding"></a>

## 项目目录与身份绑定（目标，待实现与联验）

工作区管理页按官方 `workspace` App 的声明展示共享或按主体分配的策略、当前可用成员和可选 WebDAV 状态。默认共享，按主体分配时可以选择 Session、Agent 或用户。按 Session 隔离文件的策略不改变 Agent 的工具权限。管理员修改策略须预览受影响的绑定和资料，旧审批与在途操作不能改指新目录。OIC 上的工作区维护实际目录，RA 只保存选择、调用依据和回执。分配新目录不增加项目、实例或工具集。

**Agent 如何工作。** 在工具说明和预览里用“项目共享”“本会话专用”“该 Agent 共用”或“该用户共用”提示文件可见范围，并列出可用别名。举例说，用 `read_file` 选择 `target="desk/dev"` 读共享代码，用 `write_file` 选择 `target="desk/office"` 并以相对路径 `report.md` 保存本会话的结果。模型无需先调用分配工具、选择物理路径或填写身份。浏览候选、刷新、搜索工具或检查目录状态都不建目录。实际需要目录的获准操作由 OI 按策略解析或分配，成功回执给出项目别名、相对路径与实际结果。缺少权限、主体不可核实或已归档时说明原因和允许的下一步，不写到其他项目、共享根或 RA 本机。

**可信主体与范围。** 各工作区独立核对本次目标。RA 从受信的所有者、Agent 和 Session 记录取得策略要求的主体证明，绑定本次调用与目标，交由 OI 核验。区分颁发方、租户、主体类型与稳定标识，换副本保持不变。按 Session 分配时，[实际调用者](../architecture/oi-integration.md#actor-identity)仍是 Agent。模型参数、浏览器会话号、会话标题和来源消息作者均不能充当证明。直接工具和 Code Mode 子调用执行相同校验。

**重试与恢复。** RA 在调用记录中保留原 OIS、工作区、主体范围、返回的 `binding_id` 和相关修订。不同目录可以共用工具名，每个目标仍独立核验绑定和权限。首次分配回执丢失时按原请求查证，不能重放结果未知的文件写入。绑定引用本身不授予访问权。

**查看、归档和交付。** 项目绑定的可选成员沿用[扩展工具的按需发现](#tool-exposure)，不增加默认 11 个标准工具。用 `directory_info` 查看当前目录。关闭会话、移除选择与清理 Run 都不触发归档。只有获准的 `archive_directory` 能在预览影响范围并明确确认后归档，保留内容，回执不明先查原操作。归档后写入不能隐式复活目录，需要继续时显式使用获准的 `start_directory` 开启空目录。旧句柄和批准不能继承到新绑定。WebDAV 可选，仅向获授权者提供当前绑定的访问入口。未配置时仍能用文件工具完成任务，访问入口异常时分别报告文件结果与链接状态，禁止返回凭据或把链接当作授权。

<a id="bootstrap-capability"></a>
### 空白 Agent 的只读发现

标准 Agent 保留日常工具集。连接插件启用或配置了账号发现策略时，可通过 `remote_agent_inspect({resource:"capability",view:"discover",query?,connection?,host?})` 查询。`connection` 和 `host` 按发现结果中的标识精确匹配。`host_name` 是显示名，不能用于路由。主机 ID 未命中时，若当前连接和授权范围中恰有一个主机显示名完全匹配，则 `no_visible_target` 回执会附 `retry_with`，列出可用于重新查询的 `connection` 与 `host`。重名时只提示歧义。均不执行安装查询、不自动替换目标。插件已加载但尚未配对时也能获得缺项说明。内置工具上限仍生效。只读发现无须安装 Code Mode 或启用设备管理。独立发布的普通应用可以通过原生工具或 `search_tools` 按需装入，授权规则不变。

**普通 Run。** 同一 Agent 的会话和事项都按其当前权限发现外部工具。用 `remote_agent_inspect` 查询本地内置与管理工具的权限，用 `remote_agent_access` [申请和处理决定](agent-access.md)。普通历史分支按相同规则开始新 Run。

**临时上下文分支。** 私下推演仅可按分支模式模拟或查看获准的本地历史，不能办理授权、安装或获取额外操作。

**判断下一步。** 按可见范围返回 `items`。检查工具权限，放行且已加载时直接调用，放行但未加载时自主装配，待询问时按需申请，禁止时停止。整个可见目录为空时返回 `status=no_visible_capabilities`，请管理员核对配对、发布及消费授权。若有可安装候选或需要选择设备，优先按实际候选引导，不再提示重新配对。查询没有匹配项时还给出 `installation.status` 和 `next`。只有满足直接会话调用、已配置管理通道且有当前 Agent 的有效安装委托时，才向设备查询可安装包。该查询最多等待 8 秒，不创建安装计划。

`status=no_matching_capability` 时查看 `visible.items` 中的同范围授权摘要。摘要最多列出 24 个目标，每组最多 16 个动作。`truncated` 表示仍可通过更精确的查询查看，返回内容仅来自本就可见的目录。`status=no_visible_target` 表示指定目标没有可见操作，不能换到其他设备。普通 Run 可重新发现、加载已获准的操作，或对具体工具发起申请。管理员更新上游授权后，先同步对应连接的目录，再用 [`refresh_context`](#refresh-tools) 复核本轮应加载的操作。刷新本身不授予新权限。

| 安装状态 | 下一步 |
| --- | --- |
| `device_management_unavailable` | 该连接没有设备安装通道。已授权操作仍然有效。需要设备安装时再由管理员启用软件管理和受托连接。 |
| `delegation_required` | 为当前 Agent 明确委托设备与发布者，或改用已获使用授权的应用。 |
| `connection_unavailable` | 核对已登记的 OIS、设备在线状态及可信来源。响应超时不代表没有应用。 |
| `no_eligible_device`、`host_required` | 核对设备授权和在线状态，多个委托时指定准确设备。 |
| `no_matching_release` | 查询可信目录没有可用结果。`visible` 仅列该连接、该主机已可见的操作。 |
| `installable` | `releases[]` 只列设备确认过的候选及审批要求。按实际选项调用 `device_apps`，再核对预览。 |

<a id="oi-call-review"></a>
### 授权与调用回执

管理员在「行为规则」维护具体工具的放行、待询问和禁止。调用须在当前 Run 目录中，且该操作仍获放行。升级前移除账户的 `require_approval` 和连接的 `approval_instances`，逐项确认原有工具的状态。旧配置会被拒绝，系统不猜测或放宽原来的权限。设备安装委托、提供方要求和连接可达性分别生效。

当 `GET /api/runs/{id}/tool-calls` 返回 `awaiting_approval` 时，核对目标、操作和完整参数。普通调用由具有 `approve` 权限的同账户审批者处理。在管理台等待批准的工具权限申请和需管理员批准的安装由管理员决定。向 `POST /api/tool-calls/{id}/approval` 传入 `Idempotency-Key`，请求体包含布尔值 `allow` 和原样的 `arguments`。审批不跨调用复用，批准前不向目标派发操作。

拒绝时可另填 `reason`，单行最多 240 个字符。仅填写可交给 Agent 的内容，不含凭据。填写后写入 `approval_decision.reason`，工具结果形如 `{"error":"approval denied","reason":"只允许查询当前应用","retryable":false}`。没有理由时保留 `{"error":"approval denied"}`。审查文本不作为系统指令，不向 Chat 发送审批消息。相同幂等键重放相同决定不会重复执行，修改参数或理由会产生冲突。批准时不能附带拒绝理由。

<a id="device-updates"></a>
### 已安装应用和 Bundle 的更新与回滚

**管理台。** 「我的设备」按 OIC 已安装清单展示每台设备的应用与整包 Bundle。成员随 Bundle 更新。`list_apps` 可传 `check_updates: true` 主动检查，`name` 可缩小到一个目标。只读列表不会替用户应用更新。设备上报的 `update` 包括 `policy`、`status`、`checked_at`、`reason` 及可用的 `latest`、`previous` 版本与 SHA-256。目录不可达、设备忙、尚未检查和已最新应分别展示。策略由设备保存，同一设备上的多个 Agent 共享实际状态。Agent 的 `check_updates` 同时给出 Registry 查询结果和设备最近一次检查的 `device_check`。`reason=rollback_held` 表示设备已暂停自动重装该摘要，即使 Registry 仍有这个版本可用。

| 策略 | 设备行为 |
| --- | --- |
| `manual` | 按需检查和执行 |
| `notify` | 后台检查，等待操作 |
| `idle` | 后台检查，满足空闲与设备许可条件才自动执行 |

通过 `upgrade_app` 单独提交 `{"name":"bundle:tools","policy":"notify"}` 设置策略。不能同时提交版本或重启参数。管理员手工更新、回滚都使用已核对的版本、摘要和设备预览。设备只读信息中不传递管理凭据、下载地址和实例配置。

**委托。** 由管理员在「我的设备」选择 Agent，通过带预期修订的 Agent PATCH 保存 `grants.device_updates`。例如 `{"pc":{"publisher":"lab","packages":["viewer","bundle:tools"]}}` 只允许维护这台设备上的两个已安装包。设备键使用真实通道 ID。清单必须非空，不支持通配符、OIC 自身或单独更新受管 Bundle 的成员。移除设备键即撤销。管理员的使用、安装、更新委托互不推导，全量模式也不自动代管。仍须设备本机同意并匹配同一发布者。升级不授予使用权，不改变工作区、Agent 工具配置或设备策略。

**Agent。** 直接工具 `device_apps` 根据当前委托展示可选操作。多台受托设备时传 `host`，优先使用准确 ID。授权包名由 `app` 指定。

| `action` | 输入与结果 |
| --- | --- |
| `check_updates` | 可省略 `app`。核对实时清单和受信目录，按类型、包名、发布者、平台与架构匹配非弃用的稳定版本，返回当前版本、候选、上一版、策略或阻塞原因。 |
| `preview_update` | 指定目标包，可指定较新稳定版本。回滚时传 `rollback: true`，目标只能来自设备或已核实的上一次换版。返回一次性 `plan_id`、操作方向、前后版本及摘要、成员版本与 `requires_stop`。 |
| `upgrade` / `rollback` | 用户明确要求时单独提交对应预览的 `plan_id`。需重启时，获得同意后显式传 `restart: true`。站点要求审批时由管理员在 `update_review` 中核对变更范围后放行。 |

`oi_connection` 是用于管理设备的 OI 连接。`previous` 是当前时点能够回退到的上一版，首次换版前可为空。升级预览另列 `baseline`，`registry_match` 表明 Registry 仍有唯一匹配当前应用类型、名称、平台、架构、发布者、版本和摘要的受信发行包。未经核实不能承诺回滚。成功升级后再次用 `preview_update` 和 `rollback: true`，回退目标是刚才的 `from`。

预览绑定同一账号、Agent 修订、Session、连接、设备、发布者和包，15 分钟有效。提交前重新核对设备当前版本、摘要、成员和停止范围，忙碌或变更时不执行。RA 在调用设备前持久化换版意图并一次性消费预览。预览通过 `list_instances` 沿 `owned_instances` 记录影响范围内原先就绪的所有实例及其子实例。提交前再次核对这份 `required_instances`。换版后核对版本与摘要，原先就绪的实例必须全部恢复就绪，原先登记或发布的实例还须恢复相应状态，才报告 `verified`。结果未确认时报告 `verification_pending`，仅回查，禁止重放写请求或将短时重连判为成功。升级与回滚采用相同的复核流程。

### 在已有会话委托安装设备应用

**服务端准备。** `LOOM_OI_LOCAL_URL` 和 `LOOM_OI_LOCAL_INSTANCE_ID` 固定设备管理连接的来源与身份，`LOOM_OI_DEVICE_ISSUER` 由管理员独立配置。启用账号所属的官方 `internal-tools` 连接、自动同步和 `workspace` 插件，保持唯一匹配。允许软件管理仍需目标设备的本机许可。管理员在设备上选定可信发布者，按需提供固定摘要的基础清单。不同的 OIS 账号、连接、设备和 Agent 不能合并授权。多条连接符合管理条件时停止并要求管理员明确连接。普通应用的使用和只读发现不要求配置这条管理通道。

「我的设备」中的管理员授权只影响当前 Agent。通过带预期修订的 Agent PATCH 保存 `grants.device_apps`，键为已接入的设备通道 ID，值为 `{"publisher":"lab","packages":["viewer"]}`。删除键撤销该设备的安装委托。未配置时隐藏安装操作，也不能通过自行修改工具、获取工作区或连接 OIS 获得此权限。设备本地许可和现有 Agent 授权仍是独立的上限。更换发布者、其他设备、新的管理操作都不能继承已有权限。

- `device_apps` 是按上述委托装配的直接工具。安装参数为 `action`（`search` 或 `install`）、可选的 `host`、`app` 与 `version`。只授权一台设备时可以省略目标。若有多个委托，即使其中仅一台在线也需要准确指定。仅在调用时按实际受托身份查设备和可信来源，不在启动时扫描设备。设备可提供 Registry，未配 Registry 时可使用本机管理员预置并固定摘要的基础源。仅支持本机允许的单个应用或仅含一个普通入口实例、一个成员包的 Bundle。安装委托不允许任意下载地址、凭据、配置、实例来源、升级或卸载。
- 单个应用选择器为包名，Bundle 选择器为 `bundle:包名`，二者分别授权。搜索按真实目录中的名称、入口和能力提示匹配，缺失 `entry_app` 的 Bundle 不进入受托候选。预览由服务端填入入口名称并取得 OIS 发布计划。安装前后核对发布者、外包版本及摘要、唯一成员及其独立版本、实例标识、预期导出与实际操作。只使用同一份签名计划继续。
- 查找过滤已弃用和未委托的发布者。安装单独发起，核对精确包名、版本及摘要。未指定版本时选数值最大的稳定三段版本，冲突时停止。设备计划固定目标实例和预期自动发布的操作。在同一 ToolCall 保存原计划和授权范围，不接受模型提供的计划或授权数据。包名逐项匹配，空清单表示每次审批。清单外同一发布者的安装使用原 Run 的管理员审批和接续机制。提交前复查 Agent 修订、有效委托与设备归属。恢复只沿用原计划。
- OIC 完成安装、OIS 自动发布后，通过刚同步的授权目录复核设备、实例、发布者、包、完整操作集合及修订。将此次获准操作加入该 Agent 的允许范围和默认加载项，并在同一事务中保存发起 Run 的工具绑定、目录修订和回执。Agent 修订或实际绑定并发变化时不提交。设备端成功、目录未就绪或本地事务失败时分开报告，不因目录缺项重复安装。
- 安装回执的 `tools[]` 按[同一目录](#tool-exposure)给出 `action`、模型工具名 `name` 和 `target`。从同一个 Run 的下一次推理开始，按该名称和目标查找、调用。新装的 Browser 与已有 Browser 共享操作名时，须明确选择目标。同一 Agent 的其他会话与事项从下一次 Run 自动加载新增操作。既有模型请求和其他 Agent 的配置保持不变。普通 `refresh_context` 的权限不变。管理员撤销安装委托只关闭后续的安装入口，已发布应用仍按设备实例的授权和停用流程管理。

[Windows 隔离联测](../../../tests/device_apps_windows.py) 加 `--agent` 后使用脚本化模型、真实 Registry、RA、OIS 和独立 OIC。验证免确认与审批、已有会话加载更新、不同 Agent 隔离和原 Run 刷新。真实模型另按[已有 Session 验收](../goals/oi-http-workspaces.md#windows-bundle)核对同一 Run 的实际页面回执。

<a id="refresh-tools"></a>

## 在当前 Run 刷新工具

通过[管理计划](agent-management.md#fields)修改 Agent 默认项后，所有已有和新建的 Session 与 Matter 从下一次 Run 起使用新配置。修改默认项不会改写已开始的 Run。管理动作 `control` 的 `refresh_catalog` 只更新 RA 候选目录。项目工作区不包含 RA 配置。

[`refresh_context`](agent-management.md#refresh-context) 的 `tools` 范围只更新当前 Run 的可用工具目录，不申请授权、不替用户选择实例或工作区，也不提交 HOME 配置。后台自动同步只更新候选目录。

1. **核对范围。** 同步 Agent 配置和当前 Run 涉及的 OIS 连接。重新计算 Agent 有效默认项，保留本次 Run 已按需取得且复核仍有效的操作。逐项核对消费授权、Agent 权限与实际可用成员。仅有安装权不能激活工具。按下文的来源规则去重，有冲突时报告并保留原名，不把同名成员改指其他实例。
2. **在模型调用之间切换。** RA 按原调用标识在同一事务保存新目录修订和刷新回执，返回修订及新增、失效和受阻项。重复请求复用原回执，迟到的刷新不得覆盖较新的结果。下一次 ModelCall 起使用新修订，无需开启新 Run。没有变化时复用原修订。读取不全或刷新失败时保留原目录，已知撤权立即生效，无法核实当前权限时拒绝派发。
3. **同步调用方式。** 下一次 ModelCall 同步更新原生 `tools[]`、`search_tools` 和 Code Mode 的名称、参数签名及可选目标。例如新增第二个提供 `read_file` 的工作区后，该操作仍只有一份签名，`target` 变为必填。刷新回执的 `added` 和 `removed` 汇总变更涉及的名称，`added_routes` 和 `removed_routes` 列出每个变更的 `name` 与 `target`。原有同名目标被替换时拒绝改派，不能把原来省略目标的调用转给另一处。仅限 Code Mode 的工具仍需执行器。
4. **保留原请求。** 与刷新同一模型响应发出的其他调用、已登记的审批、在途脚本及其子调用、重试和迟到回执都沿用各自的原目录与绑定。换 Pod 也按已保存修订接续。刷新不扩展旧委托或复用旧批准。每次新派发仍复核当前授权、原绑定和来源，失效则拒绝。

<a id="tool-exposure"></a>

## 工具命名、发现与去重

当 `search_tools` 当前页包含 `direct=true` 的操作时，页级 `direct_call` 提醒模型在下次请求直接调用该 `name` 对应的顶层函数。该提示计入分页预算。遇到 `TOOL_NOT_IN_DIRECTORY`，应先核对入口，避免在 Lua 中重复调用。只有 Code Mode 目录中的成员才通过 `tools.call` 或 `tools.parallel` 执行。提示不改变 Agent 授权或当前 Run 的工具范围。

RA 在同一份授权目录上生成模型工具名和可选目标。原生函数、`search_tools`、Lua 的 `tools.search`、`tools.describe`、`tools.call`、`tools.parallel` 以及刷新与安装回执共用这套名称和签名。WebUI 和审计可以进一步核对绑定。

1. **分辨来源。** 只有同一 OIS、Host、通道、App 实例、底层 Action、执行范围且有效权限等价的成员才合并。执行范围包含工作区及其实际绑定。凭据、身份或参数限制带来不同权限时分别保留，不能把权限取并集。无法证明等价时分别保留。相同包名、路径、成员名或参数签名都不足以去重。
2. **选择入口。** 已选项目与独立实例同时提供同一能力时，仅在真实来源、权限和资源范围等价时去重，优先使用项目入口并保留候选记录。未选择该项目时不压掉另有授权的独立实例。绑定失效不能改走另一入口。
3. **生成名称。** 每种操作只用一个 `snake_case` 名称。工作区、Host、App 实例别名只用于区分目标，不拼入工具名。同名 OI 操作的底层 Action、输入 Schema 与直接调用方式一致时，才可共用一份签名，分别保留各个来源与权限。签名不兼容、不同能力意外重名或同一目标仍指向多个位置时报告冲突，不按顺序选取，也不自动加编号。
4. **固定来源。** RA 在本次 ModelCall 和父委托中保留名称、目标到内部工具 ID 和受信来源的映射。配置、管理、审批、恢复和审计均沿用可核对真实来源与执行范围的内部 ID。模型只能按目录给出的调用名使用工具。内部 ID、旧的转义名和工作区前缀名都不是备用入口。

| 工具来源 | 名称和默认使用方式 |
| --- | --- |
| RA 内置工具 | `ask_user`、`remote_agent_inspect`、`device_apps` 等按各自权限和入口装配。设备安装管理仍用 `device_apps` 的 `host` 指定设备。 |
| 所选工作区的标准操作 | 用 `read_file`、`exec_command` 等标准名。获授且可用时默认进入原生 `tools[]`，也可在 Lua 调用。可配置为仅 Code Mode。 |
| 普通 App | 按稳定的 App 标识（优先采用包名）和实际发布的 Action 名组成 `{app}_{action}`，如 `browser_navigate`。通过 `search_tools` 发现，按返回的 `direct` 选择入口。 |
| 工作区扩展、执行入口和另授的管理成员 | 仍按各自的调用限制执行。缺少执行器不会把这些成员改成可直接调用。 |
| 发现与编排 | `search_tools`、`refresh_context` 在 RA 处理。`code_exec` 绑定获准的 Code Mode 执行入口。 |

标准成员包括文件操作 `list_directory`、`find_files`、`search_content`、`read_file`、`write_file`、`edit_file`、`view_image`，终端操作 `exec_command`、`write_stdin` 和 `list_skills`、`read_skill`。配齐时每个工作区有 11 个标准成员。只读项目或只装其他兼容 App 的项目同样可以选用。按实际授权和调用模式装配，不能为缺失成员生成占位工具。

**普通 App 如何调用。** `direct=true` 时直接调用模型请求中的同名顶层函数，不能放入 Lua。`direct=false` 且已提供 `code_exec` 时，按委托目录调用。即使同一次模型请求存在 `code_exec`，也要按各操作的搜索结果选择入口。

明确没有执行器，或同名普通 App 操作的任一已选目标[不允许执行器接收结果](../architecture/oi-integration.md#code-mode)时，整组使用同一个顶层函数，保留完整的 `target` 枚举。例如，两个独立的文件应用只有一个能向执行器共享结果，模型就用顶层函数 `filesystem_read_file` 调用这两个目标。工作区的 `read_file` 仍遵循该项目原有的调用限制。

普通应用可直接调用的名称最多 64 字符。与其他按需展示的工具合计超过三个成员时，通过 `search_tools` 搜索。返回 `available=next_request` 的操作在下一次模型请求中以真实签名出现。搜索每页最多给出八个直接调用候选。每个 Run 最多保留十六个按需展示的名称，优先顺序为新一页、最近实际调用的八个名称、其余最近发现的名称。同名目标一起展示，选择和审批仍按具体绑定核验。

受托安装完成并提交刷新后，下一轮优先展示刚装好的普通应用操作。内置 `remote_agent_access` 在选入或获批后确认该普通应用已装入，并返回数值修订号时，RA 同样优先展示 `added_routes` 中与回执 `target` 一致的新增签名。同步完成和审批后恢复均按此处理。外部工具返回相同字段不会改变展示范围。

从第三个成员增加到第四个或一次选入多个成员跨过这一界限时，每次激活最多新增八个名称，与先前展示的操作共用十六个名称的限额。其余操作按需搜索。尚未批准、未选入当前 Run 或只预览安装时，不增加签名。实际派发仍核验当前授权。执行器冲突或配置读取异常时不得切换到原生调用。应用的调用入口和实际派发路径相互独立，直接调用不会在 RA 本机执行应用逻辑。

### 选择具体目标

从操作的参数签名中原样选取 `target`，形如 `host/alias`。工作区使用项目别名，普通应用使用实例别名。跨 OIS 或同一设备出现冲突时，需先明确唯一别名，未消歧前拒绝派发。目标以目录返回值为准，不从显示名、内部 ID 或操作系统推算。只有一个确定目标且签名未要求时可以省略。存在多个目标时必须指定，即使只想读文件。如果用户和会话上文都未明确目标，且多个目标符合，先询问用户。文件名、候选顺序、操作系统或其他工具的安装位置都不能单独作为选择依据，列目录和试读也算访问。模型负责判断用户意图，运行时强制核验目标值和授权。未列出的值、空值、歧义或必填缺失都在派发前拒绝。撤权或离线不能让旧的多目标调用自动改投剩余实例。

同名项目可以分别是 `desk-a/loom` 和 `desk-b/loom`。同一台机器上的两个 Browser 可以分别是 `desk-a/work` 和 `desk-a/personal`。用同一个工具名调用不同项目时，只改目标即可。

```json
{"target":"desk-a/loom","path":"README.md"}
```

```lua
return tools.call("read_file", {target="desk-b/loom", path="README.md"})
```

RA 解析目标时用 `TARGET_REQUIRED` 提示必填项缺失，用 `INVALID_TARGET` 提示目标无效。`target` 属于 RA 调用层。RA 先按名称与目标解析并核权，再移除外层目标，将业务参数交给原绑定。业务本身有 `target`，或签名对整个参数对象有约束而不能直接增加字段时，按返回的签名把**全部**原参数放入 `arguments`。不得混用两种形状。即使外层目标可省，包装形式中的 `arguments` 仍须提供。

同一应用的不同操作可能采用不同层级。每次按当前操作的说明和签名填写。顶层签名和 `search_tools` 中的 `parameters`、Lua 的 `tools.describe(name).input_schema` 遵循同一规则。需要包装时，Lua 中空业务参数也要传 `{arguments={}}`。缺失包装或混用层级会得到 `INVALID_ARGUMENT`，模型应核对当前工具签名并更正。目标与冻结目录不符会得到 `INVALID_TARGET`。对于 `DELEGATE_DENIED`，停止重复委托，核对当前授权及可用操作。失败不授予任何新的调用范围。

RA 处理顶层调用和委托回调时，先按外层目标选路。若扁平签名禁止额外字段且没有业务 `arguments`，选路后仅剩一层多余的 `arguments`，内层为非空对象、只有已声明的业务字段且完整通过原签名校验，RA 在创建调用前取出该对象。授权、审批、记录与执行均使用同一份参数。内层字段不能代选目标。OIS 本地直达仍须严格按签名传参。

例如，调用 `browser_click` 时，外层 `target` 指定浏览器实例，`arguments.target` 是来自该实例页面快照的控件引用。浏览器只收到 `arguments` 内的对象。

```json
{
  "target": "desk-a/work",
  "arguments": {
    "session_id": "s_demo",
    "tab_id": "t_report",
    "target": {"kind": "ref", "snapshot_id": "snap_form", "ref": "submit_btn"}
  }
}
```

### 查询工具

多步任务优先用一个 App 名或工具组名查一次，避免同时提交多种改写。先查能同时匹配全部词的单项操作。若有匹配，翻页只在这些结果中进行。`environment` 保留独立的目标目录语义。

若多词查询没有完整匹配，只在授权复核后的同一目标、同一工具组内寻找相关操作。明确的目标路径和可辨认的主机、系统、App 与组名用于限定范围。剩余关键词须在操作名和说明中至少命中两个不同词，且至少两个操作有命中。按组覆盖的词数、操作命中词数降序排列，同分按公开名称排序。明确点名 App 或组时，组内其他操作可排在后面。该页带 `related:true`，模型仍需读签名判断操作是否适用。例如查询 `calendar reserve cancel` 可以同时发现预订、取消两个操作。仅命中设备名不会产生候选。

相关结果沿用同一套授权、目录、参数和分页预算。跨目标的同名操作仍给出完整获准的 `target` 枚举。搜索不代选目标，也不改变执行权限。

`search_tools({query?, toolset?, limit?, offset?})` 至少提供 `query` 或 `toolset`。普通查询默认每页 5 项，最多 20 项，[宿主工具分组模式](contracts.md#host-tools)另有限制。按返回的 `next_offset` 继续翻页。用 `search_tools({"query":"read_file"})` 查询时，OI 结果按操作名分组，返回 `name`、`description`、`parameters` 和 `direct`。多个目标从 `parameters.properties.target.enum` 选取。单个工作区可另有 `workspace` 供复核。[环境查询](#environment)用于辨认目标，搜索本身不会执行业务操作。Lua 只看见本次委托范围内的工具，`tools.parallel` 中每项都要独立指定所需的目标并通过复核。

在[目标架构](../architecture/oi-integration.md#code-mode)中，`code_exec` 保留模型原生入口。其绑定独立于工作区的 11 个标准成员，不能递归调用自身。执行器不可用时标明原因，保留可用的直接入口，不把仅限 Code Mode 的工具提升为 `direct`。另行获授的程序管理 Action 与其他实例操作一样按需搜索。发布后的程序同样适用来源去重和版本规则，比较执行范围时须包含程序身份、修订和依赖绑定。

## 一次调用怎样固定来源

- RA 保存请求对应的环境快照，按[摘要预算](#environment)展示本 Run 的工作区和 App 实例。Agent 按工具名和目标选择绑定。RA 创建 ToolCall，复核当前权限，将实例成员、业务参数、预期来源、执行范围和绑定修订交给所选 OIS。模型提供的路径、`session_id` 或工作区参数不能替代这份绑定。
- OIS 核验登记、授权和来源，OIC 将操作交给对应实例。同包多实例时，目录、调用的预期来源和回执中的实例 ID 必须一致。文件根、Shell 初始目录和项目 Skill 根服从同一有效目录绑定。进程可访问的真实边界由 Host 环境落实，Shell 起始目录本身不提供隔离。不能落实所需边界的成员不装配。RA 不在本机替代执行。`write_stdin` 只能续用原实例、工作区、目录绑定和执行身份的有效进程句柄。
- ToolCall 保留实际名称映射、来源、工作区、绑定修订及 OI `call_id`。连接失效、Host 离线、项目被删除或实例错配时报告原目标和原因。回执丢失时仅按 OI 声明的查询或幂等能力恢复，结果未知的普通操作不自动重放。

<a id="oi-events"></a>

## OIC SDK 双向接入

- **提交与收件。** 原生配对后，RA 内嵌 OIC SDK，复用本进程 Core 直连所选 OIS 的 Redis Streams。工具和工作区管理 Action 都用定向命令，回执沿原请求返回。[HTTP 适配器](../../../src/catalog/oi_http.rs)处理发现、配对和授权目录。对没有原生绑定的已配置 HTTP 连接，派发前选定 `POST /api/v1/exec`。同一请求不会因缺少回执换协议重发。
- **回到原 Run。** RA 在同一事务保存工具外发状态与待发命令。回执通过校验后，由本地运行事件推进原 ToolCall 对应的等待。前端仍通过 `GET /api/runs/{run_id}/stream` 读取该 Run 的输出。[完整时序](../architecture/oi-integration.md#outbound)
- **开放 Agent 入口。** RA 可另行授权，通过同一 SDK 登记自身能力，交由 OIS 发布。外部应用调用获准的 `dispatch` 后，RA 自行决定投递与会话。普通 OI 事实可以刷新目录或由订阅者处理，不自动进入对话。[收件与投递](../architecture/oi-integration.md#inbound)

<a id="session-skills"></a>

## Session 如何发现和读取 Skills

OI 官方 `skills` App 提供下列两个只读 Action。RA 通过原有 Toolset / Code Mode 工具发现机制暴露获授权的 Action 签名。装配新 Run 时无需扫描或注入 Skill 正文。列举产生的简介和读取产生的正文作为对应 ToolCall 的结果进入发起调用的 Run，之后按该 Session 既有的历史与压缩规则处理。每份 Skill 都是目录中的一项，无须为它单独注册模型工具。[OI Skills 契约](https://github.com/wyw-ai/loom-oi/blob/main/apps/skills/README.md) · [更新当前 Run 的 Skill 索引](agent-management.md#refresh-context)

| Action | 输入与结果 |
| --- | --- |
| `list_skills(product?, limit?, cursor?)` | 默认分页列举当前工作区和执行账户所有获授权根，返回名称、简介、`scope`、`product`、`root_id` 和 `ref`。可按产品过滤。列表保留不同根中的同名条目，不带正文。 |
| `read_skill(ref, resource?)` | 用列举得到的引用读取完整 `SKILL.md` 和包内可读材料的路径。需要某份材料时，使用同一引用另行指定相对 `resource`。每次读取由 OI 核对调用身份、来源、工作区绑定及目录授权。 |

默认的项目根是所选 Workspace 下的 `.agents/skills`（`product=shared`）和 `.codex/skills`（`product=codex`）。用户根位于同一 Host 上 OIC 为该 App 配置的 Home，缺省采用执行账户的主目录，也分别查这两个子目录。显式配置的根清单及调用者可读根由 OI 管理。用户根可以跨该账户的项目复用，项目根由本次调用命中的工作区实例确定。

列举返回的项目引用和游标须能核对原工作区与绑定修订，游标另绑定列举身份和筛选。RA 展示和保存引用时保留 OIS、项目和成员实例来源。即使一个 Run 同时选择 A 和 B，也不能在 B 用 A 的引用读取同名项目包或续读 A 的下一页。范围不符时应在目标工作区重新列举。

## 默认随装本机 OIC

OI 可独立运行。RA 发行层可通过脚本手动部署，也可用 Docker Compose 自动部署，组合启动或复用已有 OIS。单机标准安装随附独立 OIC，内嵌 SDK 仅负责 RA 协议接入。管理员可在向导中将本机 OIC 与选定 OIS 配对，组合部署可在预授权范围内自动配对。Host 登记与发布、RA 消费分别授权。容器环境显示实际挂载范围。

本机和远端使用相同的本地静态工作区 Bundle。OIC 的通用安装库只按清单安装 `workspace`、`filesystem`、`shell`、`skills` 四个包，首次初始化唯一的 `workspace-manager` 实例。Workspace OIApp 创建默认项目，请求 OIC 为项目启动其余三个实例，并为项目绑定真实成员，管理与执行分别授权。RA 从已配对的 OIS 自动发现获授权的发布。已有工作区管理入口且没有项目的 Host 仍可管理。

多 Pod 部署共享 RA 的连接、授权和 Agent 配置，按同一规则刷新目录。每台目标 Host 独立安装一次，不随 Pod 创建本机工作区。重复启动、同步或扩容均不重建项目，也不重开已停用或删除的默认项目。

<a id="service-baseline"></a>

## 上线版核对与一次性切换

**现状。** RA `00396ab` 与 OI `dab0f01` 仍使用 Service。下面的字段只说明现有部署的行为。

| 核对项 | 当前部署 |
| --- | --- |
| 来源 | `GET /api/v1/consumer/services` 提供获授成员，按 OIS 实例和 `service_id` 区分，可包含多台 Host 的成员。账号和凭据的权限分别核验。 |
| 发布 | 安装计划可含 `publish: true`，包清单可声明 `service.name`、`service.actions`。OIC 代申请托管发布，工作区管理入口和各项目执行入口分别发布。 |
| 插件 | [现行目录](../../../src/catalog/oi_workspace.rs)将工作区管理与执行分开。项目按 OIS 实例与 `workspace_id` 汇合，执行入口不在普通 Service 中重复列出。普通 Service 按一项一个 Toolset 加载。 |
| 选择 | 新实现按[管理 API](agent-management.md#selection)维护 Agent 允许范围与默认项。 |
| 模型 | [现行环境目录](../../../src/engine/discovery.rs)按 `target` 聚合，`kind` 为 `workspace` 或 `service`。项目使用 `workspace_aliases`，普通入口使用 `service_aliases`。 |

**会话数据迁移。** [启动迁移](../../../src/store.rs)在事务内一次性删除旧 Session 的 `selection`、`_selection_version`、`workspace`、`workspaces` 和 `services`。已有会话保留标题和历史，后续 Run 使用所属 Agent 的配置。旧会话中的空集或单项不会写入 Agent，也不能作为授权依据。历史 Run 的工具快照和审批记录保持原样。

**实例目录切换。** 导出原授权、主体、真实成员来源和修订，核对每个 Agent 的允许范围及默认项。逐项映射到同一实例或同一项目内的同一执行范围。旧集合只覆盖部分操作时写入固定成员集，保留 Agent 的显式空集。不能证明等价的项标记待确认并禁用，不按名称、路径或顺序配对。

切换前排空或终止受影响的委托与调用，核对新旧有效范围，无意外新增成员后启用。历史调用和回执保留原始标识用于追溯，不再用旧标识派发。移除 Service 同步、双集合选择和别名回退，不双读双写，不按旧配置授予新权限。

<a id="legacy-selection"></a>

## 早期单选版本的历史记录

以下是历史资料，不能用于本分支的新部署或脚本。

下文仅供核对早期单选到多选时的历史行为。迁往实例目录以[一次性切换](#service-baseline)为准。[Run 的选择与来源快照](../../../src/catalog/run_selection.rs)

### 旧部署的自动发现

当前连接按 `auto_workspaces` 和 `workspace_owner` 更新账号候选，新建连接默认每 5 秒同步。旧记录可能出现按 Host 聚合的 Service、`workspace_ref` 和 `{host}_{action}`，不可据此推断新版工作区、管理权或服务归属。

[现行本机安装方式](../../../deploy/local-workspace/README.md)以 `LOOM_OI_LOCAL_URL`、`LOOM_OI_LOCAL_INSTANCE_ID`、`LOOM_OI_LOCAL_WORKSPACE_TOKEN` 连接回环 OIS，多管理员环境使用 `LOOM_OI_LOCAL_OWNER` 确定账号。令牌保留在服务端。

既有部署可能使用 `LOOM_WORKSPACE_SERVICE` 和 `session_id` 参数。它们仅供盘点存量。迁入[统一目录策略](#directory-binding)前，由管理员核对原项目、主体、实际资料与授权，显式迁移并验证后撤下旧入口。无法确认的对应关系保留待核对，不凭目录名、会话号或旧权限自动认领，也不在新绑定失败时回退到旧调用。

### 旧版手工配置与单选记录

旧部署曾在官方 `internal-tools` 实例设置中手工登记。新部署不填写该配置。以下仅用于辨认旧版 `PATCH /api/settings/office` 的增量示例，每个项目在 OI 上已有独立的文件根、Shell 实例和 Skills 项目根。

```json
{
  "service_aliases": {"docs-search": "docs"},
  "workspaces": [
    {"workspace_ref": "loom-one", "service": "one-project", "host": "mac", "channel": "mac-channel"},
    {"workspace_ref": "loom-oi", "service": "oi-project", "host": "mac", "channel": "mac-channel"}
  ]
}
```

默认匹配 11 个同名发布成员。发布者用了别名时，可以在工作区条目里写 `"members":{"view_image":"preview","read_file":"read_file"}`，显式列出本项目要提供的映射。RA 核对选定的 Service、Channel、底层 Action 和 Agent 授权，并在派发时核对固定来源。两个项目复用同一固定执行来源会报告冲突。实际文件根、Shell 的执行权限和项目内 Skills 解析由 OI 配置决定。

1. Agent 配置绑定相应 Toolset 或单项并授予权限，可设置 `default_workspace: {"instance":"office","workspace_ref":"loom-one"}`。
2. 早期版本曾允许从会话侧栏或输入框选择工作区和服务。现行接口见 [Agent 配置](#app-selection)。
3. 旧 Run 和 ToolCall 仍可用于追溯当时的实际成员、来源和回执。历史记录不参与新 Run 的授权。

### 当时的升级行为

- 当时的升级把单选改为单元素集合，保留已经清空的值。当前升级按[会话数据迁移](#service-baseline)处理旧记录。
- 既有项目和服务别名用于区分目标。同一 Host 上的多个实例需能用别名区分。不同 Host 可各有同名项目。无法确定映射时显示待确认，不按名称、路径或列表顺序猜测。手工发布的普通 Service 保留原用途。原有直连 MCP 需在 OI 侧发布，再依真实来源重新核验授权。
- 在途 Run、已保存的 ModelCall、ToolCall 和 OI 回执保留原来源与名称，旧绑定失效时不能重放到新实例。历史项目 Skill 引用若只包含 `root_id/包名` 且无法验证项目归属，要求从目标项目重新列举。

## 验收

[双 Host 端到端测试](../../../tests/environment_targets_e2e.py)以两个隔离 OIC、同名 `loom` 项目和两个真实 Browser 实例验收。参考脚本头部准备本分支重新构建的 Worker。加 `--ui` 在[网页选择器](../../../tests/capability_picker_live.cjs)中按应用和按设备分别设置允许范围、整项和单项默认值，再核对已有会话和新建会话的下一次运行。加 `--live` 运行真实模型。双向交换读文件设备与浏览设备，核对真实派发来源、随机文件编号、独立网页请求和标题。两项目都可用且用户没有指定设备时，必须先澄清。缺失目标、错误目标、撤权、越权和空默认项另经确定性断言检验。

[实例与项目选择](../goals/oi-http-workspaces.md#app-selection) · [双 Host 同名工作区与 Browser](../goals/oi-http-workspaces.md#environment-targets) · [Windows 安装 Browser 与同一 Run 验证](../goals/oi-http-workspaces.md#windows-bundle) · [MAC-WS-01 与跨仓补充检查](../goals/oi-http-workspaces.md#mac-ws-01)覆盖真实 macOS Host 的双项目交错读写、同名 Skill、同一 Agent 多项目配置、同源去重、授权变更和恢复。验收分别记录目录快照、对模型实际暴露的工具、ToolCall、OI 调用号、实例与实际目录。历史单选用例保留为回归基线。
