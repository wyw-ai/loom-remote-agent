# 通过 HTTP 接入 OIS 与选择 Session 工作区

RA 管理 Session 的选择、模型工具目录、Run 和回执。OI 管理工作区和工具的实际执行。下节为已实现的 RA 接口，适用于当前已通过 MCP 发布的 OI Service。后文的原生 HTTP、自动准备工作区 Service、随装本机 OIC 和 Mac 联验描述两仓的目标契约。[专项目标](../goals/oi-http-workspaces.md) · [项目目标](../goals/project.md) · [OI 连接设置](oi-workspace-tools.md)

<a id="tool-exposure"></a>

## 工具命名、发现和 Session 选择

| 工具来源 | 模型看到什么 | 调用方式 |
| --- | --- | --- |
| 当前 Workspace 的已授权成员 | 直接提供 `{host}_{action}`、说明和参数 schema。默认文件成员为 `list_directory`、`find_files`、`search_content`、`read_file`、`write_file`、`edit_file`、`view_image`，Shell 为 `exec_command`、`write_stdin`，Skills 为 `list_skills`、`read_skill`。 | 原生调用 `mac_read_file` 和 Lua 的 `tools.call('mac_read_file', {path='README.md'})` 命中同一成员。文件路径和终端句柄仍交给所选 OI 来源。 |
| 其他 OI Service | `{service}_{action}`，通过 `search_tools` 查询。成员名、说明和参数不会出现在首轮的原生函数列表或 `code_exec` 的描述中。 | 例如 `search_tools({"query":"workbench_lookup"})` 返回签名，随后在 `code_exec` 中执行 `return tools.call('workbench_lookup', {query='启动报错'})`。Lua 也接受逻辑 ID `office.workbench.lookup`。 |
| 工具发现和编排 | 有 OI 工具时提供 `search_tools` 和 `code_exec`。仅装配完整标准 Workspace 时通常为 13 个原生函数。另行启用的 Goal 等机制按自身规则提供入口。 | `search_tools` 查询 RA 为本轮组装的目录，按当前权限复核。搜索结果是这个调用的回执，后续 `tools[]` 不因搜索发生变化。业务调用仍走 OI。 |

`host` 是管理员配置的稳定 Host 别名，`service` 默认是 Service ID，可用连接设置中的 `service_aliases` 显式覆盖。`action` 总是 Service 实际发布的成员名。例如底层 Action 为 `view_image`、发布名为 `preview`，Workspace 工具名就是 `mac_preview`。拼出的名字须在本轮目录内唯一。Workspace 原生函数名最多 64 个 ASCII 字母、数字、下划线或连字符。普通 Service 的搜索与 Lua 别名可以更长。发生重名时修改别名后重新装配。派发查本轮的完整映射，逻辑 ID 始终为 `<实例>.<Service>.<发布成员>`。OI 收到原 Service 和成员名，远端无需实现带模型前缀的 Action。

`search_tools({query?, toolset?, limit?, offset?})` 至少提供 `query` 或完整 Toolset ID。按名称、ID、说明或 Toolset 查找，默认返回 5 项，最多 20 项。每项包含 `id`、`name`、`toolset`、`description`、`parameters` 和 `direct`。有下一页时使用返回的 `next_offset`。

在当前版本，管理员将 OI 已发布的固定项目登记到官方 `internal-tools` 实例设置。以下为 `PATCH /api/settings/office` 的增量示例。每个项目在 OI 上已经有独立的文件根、Shell 实例和 Skills 项目根。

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
2. `GET /api/agents/{id}/workspaces` 列出该 Agent 可用的选择。`POST /api/sessions` 的 `workspace` 及 `PATCH /api/sessions/{id}` 的同名字段接受这两个标识。显式传 `null` 清除工作区。可在 WebUI 对话侧栏切换项目，输入框的工具提示通过 `GET /api/agents/{id}/tools?instance=office&workspace_ref=loom-one` 取得所选项目的实际工具名。
3. 受理 Run 时固定 Session 的选择。模型请求和上下文预览都带一行受信的 Host 和项目提示。首次常规推理固定本次 Run 的 OI 工具目录，后续推理和重启恢复沿用该映射，搜索和派发继续核对实时授权。其他来源沿用各自的装配规则，例如创造者在 Run 中新安装并获授的 Lua 工具可在下一轮使用。切换 Workspace 从下一次 Run 生效。ToolCall 保存实际使用的成员、来源和回执。

## 首次接入与多个 OIS

既有部署可继续用 `LOOM_WORKSPACE_SERVICE` 指定按 Session 隔离的 OI Service。仅当该 Service 的 Action 签名声明 `session_id` 时，RA 在参数校验、派发与恢复时采用当前 Run 的真实 Session ID，覆盖调用方传值。项目来源仍由 Run 固定的 Workspace 绑定决定。

1. 首次打开管理控制台，向导要求填写 OIS 地址并按 OIS 的要求完成授权。目录读取与连接验证成功后保存稳定的连接 ID、显示名称、地址和凭据引用，将该连接设为默认。管理员可添加其他连接并更改默认项。默认项只预选新配置；已保存的 Agent、Session、Run 和 ToolCall 继续引用原连接。OI 未就绪时，RA 的纯对话和历史查询仍可使用。
2. 每个 `internal-tools` 实例负责一套 OIS。插件通过 OIS 原生 HTTP API 发现有权查看的 Host、Service、成员签名及来源，通过 `POST /api/v1/exec` 请求调用。关闭 Service 的 MCP 发布仍可以工作。部署者分别授权目录读取、Service 消费和自动准备工作区所需的操作。Agent spec 只引用连接和能力范围，凭据由宿主管理。
3. Agent 配置可关联多个连接，按「OIS → Host → Service」浏览并保存工具选择。一个 Service 可能同时发布来自多个 Host 的成员。选择 Host A 的 Service 时，只装配其来源属于 A 且获授权的成员；需要多台 Host 时可以显式选取。Service 更新时按照原选择范围重新取交集。不同连接和 Host 的同名成员保留各自身份，存在模型命名冲突时须消除歧义后才可装配。

既有 OI 支持 HTTP 查询和 `POST /api/v1/exec`。本次对接受限目录、工作区准备与选择、HTTP 派发时对预期来源和工作区绑定修订的核对，属于两仓协同交付的契约。已有 MCP 实例迁移时，沿用能核实为相同 OIS、Service 和成员的逻辑身份、Agent 绑定及授权。历史 ToolCall 仍按发生当时的传输和来源查询；首批 HTTP 同步失败时保留诊断，禁止用 MCP 或其他 Host 默默替代新的调用。

## 每台 Host 自动准备一份工作区 Service

管理员接入 OIS 时，向导默认选中「为符合条件的 Host 自动准备工作区」。获得授权后，`workspace` 插件使用 `internal-tools` 已建立的连接，在首次发现、后续同步及新 Host 接入时请求 OI 准备 Service。两插件共享同一份已授权目录和 HTTP 派发路径。

| OI 报告的情况 | RA 的行为 |
| --- | --- |
| 同一 Host 已登记可配对的文件操作和终端操作 | 请求 OI 创建或返回该 Host 用于 RA 工作区的 Service，刷新目录并显示可选工作区。OI 按能力声明确定 Action 和来源。应用可使用不同的发布名，终端可采用 Bash 或 PowerShell。 |
| 同一 Host 已安装并授权官方 `skills` App 的列举和读取操作 | 自动将两个 Action 纳入同一受管 Service 的 Skills 角色。在原 Service 上补装、授权并刷新后，新的 Run 可发现这两个操作。缺少其中一项、来源有歧义或授权不足时，展示 Skills 的具体缺项；已就绪的文件和终端仍可用。 |
| 同一 Host 已准备，或重复刷新、重启、并发接入 | 按 OIS 中稳定的 Host 身份与工作区用途复用同一份受管 Service。建议 ID 为 `ra-workspace-<稳定 Host 标识>`；RA 保存 OI 返回的实际 Service 引用。独立 OIS 中相同的名称分别解析。 |
| 缺少能力或授权、存在多组未标明配对关系的文件与终端，或建议名称已由其他用途占用 | 显示具体缺项或冲突，保留现有 Service 和管理员配置。完成授权、明确配对或指定受管 Service 后可重新准备。现有名为 `ra-workspace` 的项目管理 Service 也按其发布用途识别。 |

一台 Host 可提供多个 Workspace。用户在这台 Host 上增加项目时，OI 可在既有 Service 下提供新的 `workspace_ref`。工作区列表、实际文件根、作业进程和执行边界均由 OI 提供。文件和终端必须能解析到同一工作区；只把两个 Action 加进 Service 或只给 Shell 指定初始目录，都不足以证明这一点。

## 从 Session 选择到一次工具调用

| 时机 | 保存的选择与可观察行为 |
| --- | --- |
| 配置 Agent | 保存允许使用的 OIS、Host、Service 或成员，可指定默认 Workspace。自动创建的 Service 进入可选目录，实际装配仍按 Agent 授权。 |
| 新建或切换 Session 的 Workspace | 用户或获授权的 Agent 从可用范围选择，创建时可采用 Agent 默认值。Session 保存连接、Host、Service 和 OI 的 `workspace_ref`。这次选择同时确定文件、终端及已就绪的 Skills 操作的项目范围。两个 Session 可以选不同项目，也可显式共享同一工作区。 |
| 受理 Run | 固定该 Session 当时的工作区、成员来源与绑定修订，组装进该 Run 的模型工具目录。Session 切换从下一次 Run 生效。在途操作、异步回执和恢复继续关联原 Run 的快照。 |
| 派发和回执 | RA 登记 ToolCall，并复核当前授权。通过 HTTP 向 OIS 提交 Service、成员、参数及宿主固定的来源、工作区上下文。OI 在派发时核对预期绑定，将文件和终端操作交给同一工作区。连接、Host、绑定或授权已失效时返回可追踪的状态；宿主不会改投其他 Host、默认 OIS 或本机进程。ToolCall 关联 OI 返回的 `call_id` 及结果。 |

Workspace 的直接入口和 Code Mode 都使用[本轮名称映射](#tool-exposure)，并遵守同一绑定。工作区身份由宿主与 OI 传递，模型填入的目录、`session_id` 或同名字段不能替换它。RA Session ID 表示一次对话，`workspace_ref` 表示 OI 的工作位置，Shell 返回的句柄标识一次交互终端。后续写入终端时 OI 复核其原绑定，回执丢失时按 OI 声明的查询或幂等能力恢复。

## Session 如何发现和读取 Skills

OI 官方 `skills` App 提供下列两个只读 Action。RA 通过原有 Toolset / Code Mode 工具发现机制暴露获授权的 Action 签名。装配新 Run 时无需扫描或注入 Skill 正文。列举产生的简介和读取产生的正文作为对应 ToolCall 的结果进入发起调用的 Run，之后按该 Session 既有的历史与压缩规则处理。每份 Skill 都是目录中的一项，无须为它单独注册模型工具。[OI Skills 的现有契约](https://github.com/wyw-ai/loom-oi/blob/509526a7dca7da9fa3b9fe055b53356ca8143f13/apps/skills/README.md)

| Action | 输入与结果 |
| --- | --- |
| `list_skills(product?, limit?, cursor?)` | 默认分页列举当前工作区和执行账户所有获授权根，返回名称、简介、`scope`、`product`、`root_id` 和 `ref`。可按产品过滤。列表保留不同根中的同名条目，不带正文。 |
| `read_skill(ref, resource?)` | 用列举得到的引用读取完整 `SKILL.md` 和包内可读材料的路径。需要某份材料时，使用同一引用另行指定相对 `resource`。每次读取由 OI 核对调用身份、来源、工作区绑定及目录授权。 |

默认的项目根是所选 Workspace 下的 `.agents/skills`（`product=shared`）和 `.codex/skills`（`product=codex`）。用户根位于同一 Host 上 OIC 为该 App 配置的 Home，缺省采用执行账户的主目录，也分别查这两个子目录。显式配置的根清单及调用者可读根由 OI 管理。用户根可以跨该账户的项目复用，项目根随 Run 的工作区确定。

既有 App 在启动时固定一个项目目录，项目引用形如 `root_id/包名`。同一 Host 的多个项目可能返回相同字符串。工作区接入要求 OI 使用本次 HTTP 调用受信的 `workspace_ref` 解析项目根，列表返回的项目引用须能验证原工作区与绑定修订。RA 保存或展示引用时保留其 OIS、Service 和成员来源。将 S-A 的项目引用交给 S-B 时要报告范围不匹配，不能以 B 的同名包代替。分页游标同样绑定列举时的身份、筛选和工作区视角，切换项目或游标失效后从首页重新列举。

## 默认随装本机 OIC

标准安装包在本机安装独立运行的 OIC，随装官方 Filesystem、Shell 和 Skills 三款 App。管理员在首次向导中将本机 OIC 与选定 OIS 配对。OIS 确认通道身份、发现能力后，按相同的自动准备流程发布本机工作区。只填写地址时可显示配对待完成状态；普通 Service 消费凭据不能代替 OIC 注册授权。控制台展示 OIC 实际可操作的环境，容器安装时明确其挂载范围。

OIC 随受控 Host 安装和升级。RA 增加 worker 时继续使用同一 Host 登记，用户也可直接选择其他 Host 的工作区。工作区不可用时，RA 保留原连接和选择并显示原因。

## 验收

[双仓主用例 MAC-WS-01](../goals/oi-http-workspaces.md#mac-ws-01) 以真机 `mac-a` 和可在 macOS 原生运行的 OIC、Filesystem、Shell、Skills 为前提。该平台交付和本用例实跑均待完成。直接使用 HTTP 并关闭 Service 的 MCP 发布，用新的测试目录验证下列证据。

| 核对位置 | 预期证据 |
| --- | --- |
| OIS 目录、RA 连接与 Agent 配置 | 重复同步只得到一个 `ra-workspace-mac-a`。同一个 Agent 获准使用该 Service 下 `loom-one` 和 `loom-oi` 两个 Workspace。 |
| Session 选择与真实读写 | `S-A` 选择 `loom-one`，`S-B` 选择 `loom-oi`。两边的 Shell 分别向相同相对路径 `result.txt` 写入 `ONE-A\n` 和 `OI-B\n`（末尾为换行符）。两次写完后，先用 S-B 的文件 Action 读，再用 S-A 的文件 Action 读，逐字节核对各自的内容。客户端重连两个原 Session 后再次读取，结果仍分别对应各自工作区。 |
| 同名项目 Skill 与共享 Skill | 两个项目各放一份 `.agents/skills/workspace-check/SKILL.md`，正文标记分别为 `ONE-SKILL-A`、`OI-SKILL-B`。执行账户的用户根放一份 `shared-check`。两个新的 Run 初始输入都不含正文。分别列举时均发现来自项目根的 `workspace-check` 和用户根的 `shared-check`；列举结果只有简介等目录信息。各自按引用读取正文，仅出现本项目标记，共享 Skill 均可读。把 S-A 的项目引用交给 S-B 必须被拒绝。 |
| 调用追溯 | 每次写、读及 Skill 列举都有 RA ToolCall 与 OI 调用号，指向同一 OIS、Host 和 Service。每个 Session 的 Shell、文件和 Skills 操作使用同一工作区引用，两个 Session 的引用不同。 |

| 补充验收 | 判据 |
| --- | --- |
| 接入第二套 OIS 并将其设为默认，那里有同名 Host 或 Service | 原 Session 的后续操作仍去原工作区。尚未获授权的成员不会因切换默认连接进入模型目录。 |
| 在途 Run 期间切换 Session 的 Workspace，随后收取原操作回执 | 原 Run 和已登记 ToolCall 保留原工作区、版本及结果；下一次 Run 才看到新选择。 |
| 移除选中来源、撤销权限，或使 Mac 离线 | 新派发报告对应原因，并能核对其他 Host 及 RA 本机没有代为执行。 |
| 远端 Host 先装 Filesystem 和 Shell，后补 Skills | 首次同步时显示 Skills 缺项，文件和终端可用；补装、授权并重复同步，原 Service 仅增加一组列举与读取操作，下一次 Run 可用。 |
| 本机配对后重启 RA、增加 worker，再接入一台符合条件的新 Host | 本机的 OIC 登记和受管 Service 各保留一份，新 Host 自动获得自己的受管 Service。 |
