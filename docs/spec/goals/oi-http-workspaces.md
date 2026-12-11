# 多 OIS 接入与 Session 工作区

**当前交付**涵盖本机 OIS 识别、URL 接入、Service 授权、原生 HTTP 目录与调用，以及 Session 工作区选择和按需工具发现。验收从管理员首次登录开始，检查公开服务接入、受保护服务配对和重复连接复用。自动准备托管 Service、随装本机 OIC 及 Mac 双项目联验仍属于工作区目标。[项目职责边界](project.md) · [RA 接入与绑定契约](../reference/oi-http-workspaces.md)

## 本轮模型能用哪些工具

同一 Agent 可以在两个 Session 中分别选择同一 Host 上的两个项目。当前 Workspace 的文件、Shell、Skills 共 11 个标准 Action 默认直接进入模型的 `tools[]`，也能在 Code Mode 中按同名调用。名字取 `{host}_{action}`，例如 `mac_read_file`。两个项目都用这个名字，实际读哪个项目由 Run 已选的 Workspace 决定。

Agent 另外绑定的普通 OI Service 只通过 Code Mode 调用。模型用 `search_tools` 找到 `{service}_{action}` 和参数签名，再用 `code_exec` 调用。普通 Service 的成员清单和所有 Skill 的正文均无需在首轮预载。Action 取 OI 发布的成员名，调用记录保留完整逻辑 ID 和实际来源。[配置和命名规则](../reference/oi-http-workspaces.md#tool-exposure)

验收同时检查发给模型的请求和 OI 收到的调用。标准 Workspace 配齐时提供 11 个直接工具及 `search_tools`、`code_exec` 两个入口。搜索或添加普通 Service 后其签名不进入原生工具列表，通过 Lua 调用时能够核对原 Service、成员和 OI 调用号。将其中一个 Session 改选到另一个项目，已开始的 Run 仍使用原选择。[RA API 回归用例](../../../tests/acceptance_internal_tools.py)

## 用户能做什么

| 时机 | 预期效果 |
| --- | --- |
| 首次进入控制台 | 管理员填写 OIS 地址、完成授权、将连接设为默认，之后可添加其他 OIS。RA 经 OI 的原生 HTTP API 发现和消费能力。使用这条链路不要求 OI 发布 MCP。 |
| 安装 RA | 标准安装随装独立 OIC 及官方 Filesystem、Shell、Skills 三款 App。向导帮助本机 OIC 与目标 OIS 配对、登记本机 Host。配对完成后，本机和远端 Host 经过同一套发现与工作区准备流程。安装或扩容 RA worker 不改变工具的执行位置。 |
| 接入可用 Host | 连接启用自动准备并获得一次授权后，RA 的 `workspace` 插件请求 OI 为每台具备文件与终端能力的 Host 准备一份工作区 Service。首次连接、后续新增 Host 和重复同步遵守同一规则。用户已有的自定义 Service 保留其用途。 |
| 配置 Agent | 选择连接、Host、允许的 Service 和默认 Workspace。对于含多个 Host 成员的 Service，选择某台 Host 后只装配属于该 Host 且已获授权的成员。设置默认 OIS 只影响后续预选。 |
| 在对话中找 Skill | 工作区提供获授权的 Skills 角色时，Agent 用 `{host}_list_skills` 先看当前项目和执行账户获准共享的名称、简介和来源，再用 `{host}_read_skill` 按引用读正文或包内材料。新 Session 或 Run 无须预载所有正文。远端 Host 暂缺 Skills 时文件和 Shell 仍可用。后续装好并授权后刷新原有 Service 即可使用。 |
| 打开或继续 Session | Session 保存选定的 Workspace。RA 自动装配其可用的文件和终端操作。切换项目从下一次 Run 生效；在途操作、迟到回执及重连都能追溯各自原来的连接、工作区与调用。OI 离线时仍可对话和查询已有历史。 |

<a id="mac-ws-01"></a>

## 跨仓验收 MAC-WS-01：同一台 Mac，两个项目

1. 在真实 macOS Host `mac-a` 上运行原生 OIC、可写 Filesystem 和 Shell。用 RA 连接 OIS，关闭该工作区 Service 的 MCP 发布。重复同步两次，核对只有一份托管 Service `ra-workspace-mac-a`；它提供 `loom-one` 和 `loom-oi` 两个独立工作区。
2. 同一 Agent 开两个 Session。S-A 选 `loom-one`，S-B 选 `loom-oi`。通过 S-A 的 Shell 执行 `printf 'ONE-A\n' > result.txt`，通过 S-B 的 Shell 执行 `printf 'OI-B\n' > result.txt`。两边都只使用相对路径。
3. 等两次写入均获回执，再用**文件读取 Action**先在 S-B、后在 S-A 读取 `result.txt`。S-B 应返回 `OI-B\n`，S-A 应返回 `ONE-A\n`（均以一个 LF 结尾）。断开客户端再打开两个原 Session，重复读取，仍分别得到上述内容。
4. 对照每个 Run 的 ToolCall 与 OI 的 `call_id`。两次写、两次读和重连后的两次复读均落在同一 Host、同一 Service，按 Session 分成两个不同的 `workspace_ref`。验收保留两侧调用记录、读回文本及 OIC 侧实际目标证据。
5. 在两份项目的 `.agents/skills/workspace-check/SKILL.md` 中分别放入 `ONE-SKILL-A` 和 `OI-SKILL-B`，并在同一 Mac 执行账户的已授权用户根放入 `shared-check`。检查无历史 Session 的首轮模型请求，其中不预载 Skill 正文。两个 Session 通过 `list_skills` 均能看到本项目的 `workspace-check` 和共享的 `shared-check`；各用 `read_skill` 读取本项目引用，正文只出现本项目标记。把 S-A 的项目引用传给 S-B 必须被拒绝。

Mac 上的 Filesystem、Shell 和 Skills 能原生安装、加载和调用，是这项验收的前置交付。既有 MCP 联验和其它平台的运行记录可作为回归依据，本项单独记录实测结论。
