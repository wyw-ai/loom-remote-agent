# 多 OIS 接入、工作区管理与会话多选

**本轮目标已确认，逐工作区发布、管理界面和多选仍待实现与联验。** 当前版本已支持 HTTP 接入、按 Host 准备固定工作区、Session 单选和按需发现工具。[现有部署与迁移](../reference/oi-http-workspaces.md#legacy-selection) · [项目职责边界](project.md) · [接入与装配规范](../reference/oi-http-workspaces.md)

## 管理员只需接入一次

| 时机 | 预期结果 |
| --- | --- |
| 首次打开 RA | 可扫描本机 OIS 并一键连接，也可直接提交 URL。受保护能力在 OIS 授权。可连接多个 OIS，默认连接只影响预选。原生 HTTP 链路可在关闭 MCP 发布的条件下工作。 |
| 标准安装 | 随装独立 OIC、官方工作区管理 App 和 Filesystem、Shell、Skills。首次配对并获准后自动准备本机默认工作区。重启、增加 worker 和重复同步均不增建，尊重用户后续的停用或删除。 |
| 新 Host 接入 | 独立的「工作区管理」按 OIS 和 Host 汇总获授权的工作区。空 Host 可以创建第一个项目。已有项目自动出现，无需手填 Service、目录映射或另建连接。 |
| 管理项目 | 选择 Host、执行环境和 App，可查看详情、修改、启停、重试或删除。能看出哪些 App 已就绪、哪些失败、哪些 Session 正在使用。删除保留项目文件。只授予执行权限的用户或 Agent 无法管理。 |
| 增减 App | 包可复用，同机多个项目分别运行自己的实例。每个工作区只对应一份聚合执行 Service，增减 App 保持原工作区身份。允许只提供文件读取等部分能力。 |
| 发现与去重 | 管理入口、工作区执行入口和普通 Service 来自同一份授权目录。自动同步不会让新发现的普通 Service 直接进入对话。反复扫描、跨地址重连、多个 RA 同时接入都不复制资源。 |

## Agent 和 Session 都能多选

Agent 分别配置工作区和普通 Service 的可用范围与默认集合。工作区可选全部获授权项、指定项或禁用，普通 Service 显式开放。新 Session 可沿用默认、增减或清空任一集合。一个 Session 可以不选工作区，也可以同时使用多个工作区和多个普通 Service，无须选主工作区。旧 Session 保留自己的选择。

每个工作区有独立的工具名前缀。文件、终端和 Skills 的 11 个标准工具在齐备且获准时默认可直接调用，也可经 Code Mode 调用。可选仅用 Code Mode。扩展 App 和普通 Service 默认按需搜索，Skill 正文按需读取。用户能从预览和调用记录核对每个工具属于哪个项目。[选择与生效时机](../reference/oi-http-workspaces.md#selection) · [工具命名与调用](../reference/oi-http-workspaces.md#tool-exposure)

<a id="mac-ws-01"></a>

## 跨仓验收 MAC-WS-01 · 同一台 Mac 上两个项目

1. 在真实 macOS Host `mac-a` 上运行原生 OIC 和官方工作区管理 App，关闭 MCP 发布。用 RA 发现管理 Service，分别为 `loom-one`、`loom-oi` 选择 Filesystem、Shell、Skills。两个项目复用安装包，各有独立目录、实例、工作区 ID 和聚合执行 Service。重复同步、重连后仍是一个管理入口和两个项目入口。
2. 同一 Agent 开两个 Session。S-A 选 `loom-one`，S-B 选 `loom-oi`。通过各自的 Shell 分别执行 `printf 'ONE-A\n' > result.txt` 和 `printf 'OI-B\n' > result.txt`。两边只用相对路径。
3. 两次写入均获回执后，用**文件读取 Action** 先在 S-B、再在 S-A 读取 `result.txt`。依次返回 `OI-B\n` 和 `ONE-A\n`，均以一个 LF 结尾。断开客户端后打开两个原 Session，重复读取得到相同结果。
4. 对照六次调用的 RA ToolCall、OI `call_id` 和 OIC 实际目标。它们落在同一 Host，每个项目的写读均在本项目的执行 Service 和实际目录内完成。
5. 两个项目的 `.agents/skills/workspace-check/SKILL.md` 分别含 `ONE-SKILL-A`、`OI-SKILL-B`。同一执行账户的获授用户根另放 `shared-check`。首轮请求不预载正文。分别列举后可读到本项目标记和共享包。将 S-A 的项目引用、分页游标或终端句柄交给 S-B 时应被拒绝。
6. S-C 同时选择两个项目和一个普通 Service。用 `loom-one_read_file` 与 `loom-oi_read_file` 各读一次同名文件，核对结果。让普通 Service 重复发布其中一个同权限、同执行范围的实例动作。搜索与直接调用只保留工作区入口，另一实例仍独立可用。再添加第二个普通 Service。在下一 Run 用 `search_tools` 分别找到两个普通 Service 各自独有的成员，通过 `code_exec` 调用。核对两份普通 Service 的成员均未进入本轮原生工具列表。

## 还需通过的检查

| 场景 | 判据 |
| --- | --- |
| 管理与恢复 | 空 Host 创建只读项目，后加 Shell 和 Skills。重复提交或重启不会产生重复实例。部分失败可定位、重试。停用最后一个项目后仍能管理。停用插件或撤权后，专用 Service 不从普通工具入口重新出现。 |
| 默认与空选 | 同一 Agent 的新 Session 分别省略两项、只清空工作区、只清空 Service、全部清空。四种结果独立正确。修改默认不追改已有 Session。自动接入的新项目仅在授权范围内成为候选。 |
| 跨来源 | 同一 OIS 的两个地址只产生一份目录项。另一 OIS 的同名项目或同名 Service 保留独立身份。别名冲突可明确解决，原工具名不随选择顺序变化。不同权限不合并。 |
| 在途操作 | 运行中增删选择，旧 Run 和迟到回执仍指向原来源，下一 Run 使用新集合。撤权后禁止新派发。Host 离线、项目删除或同名重建均不得自动改投，历史和其余可用项目仍可使用。 |

Mac 联验要求原生安装与真实读写，单独记录实测结论。以下回归用例覆盖现有路径，不能替代新增验收。[RA API](../../../tests/acceptance_internal_tools.py) · [托管工作区](../../../tests/acceptance_managed_workspaces.py) · [双仓联验](../../../tests/oi_managed_e2e.py) · [本机安装](../../../deploy/local-workspace/README.md)
