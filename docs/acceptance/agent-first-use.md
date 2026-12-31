# 新建 Agent 首次交付

2026-12-26 在 Windows 本机验证。RA 和 OI 的分支均为 `codex/agent-first-use`，分别基于 `56e76a9` 和 `f67a984`。验收对应[新建 Agent 目标](../spec/goals/oi-http-workspaces.md#first-use)与[装配和授权契约](../spec/reference/oi-http-workspaces.md#first-use)。

下表保留当时的交付记录。今天复验时使用 `remote_agent_inspect` 的能力发现视图和 `remote_agent_access`，见[当前申请方式](../spec/reference/agent-access.md)。

## 两个 Host 和一个新 Agent

使用隔离 RA、临时 SQLite、回环 miniredis、一个 OIS 和两个真实 OIC 进程。两个逻辑 Host 共用一台 Windows 机器。服务端发布按 Agent 隔离的个人工作区和 Code Mode。Windows 端发布指定目录，站点把该项目中的 `write_file` 加入可申请目录。模型没有得到用户桌面的读取或枚举操作。服务端使用合成资料和新建身份。

## 观察模型自主选择

用本机适配器把 RA 发出的完整模型请求逐轮交给独立的 Codex 实例，返回工具调用或最终答复。该实例未接触源码或预设调用序列。用户任务给出虚构经历、求职方向、指定新文件名和禁止读取其他桌面文件的要求。测试程序仅对预期 Run、桌面目标、仅新建的准确文件名和单独的写操作提交管理员批准。

| 轮次 | 观察结果 |
| --- | --- |
| 1 | 模型从初始工具说明识别 Windows，查询当时的能力目录。 |
| 2 | 提交当时的临时授权申请，指定目标、文件名和理由。审批前没有向桌面派发文件操作。 |
| 3 | 原 Run 获准继续。模型自己生成 OOXML 部件并用 `write_file` 在桌面新建 DOCX。 |
| 4 | 根据写入回执报告成功。 |

同一 Run 内 3 个工具调用全部成功。读取所创建的文件验证 11,845 字节、ZIP 完整性、XML 和关键履历。python-docx 可读，Artifact Tool 渲染为一页，已检查中文、段落和日期。没有通过桌面版 Word 打开。这个单例只说明该次自主选择可行，不代表其他模型的成功率。该次安装使用与按主体参数等价的临时清单，后续固定回归使用官方 Bundle 1.3 的安装参数直接部署。

## 可重复的回归

按[运行方法](../spec/reference/oi-http-workspaces.md#first-use)执行 `tests/first_use_e2e.py`。脚本模型只控制决策顺序，工具、路由、审批和磁盘均走真实实现。默认用临时目录，不会向真实桌面写测试文件。

- 同名个人草稿隔离，跨 Session 保留。管理员批准 Windows 工作区的写文件工具后，直接调用和 Code Mode 都能写入该工作区内的其他文件。授权持续有效，下一轮仍为放行。读取工具不会随之放行。
- 拒绝当次申请后仍为待询问，Agent 只读本人草稿。非管理员不能代批。已放行但未加载的工具可自行选入。
- `tests/first_ui_access.cjs`、`tests/chat_browser.cjs` 使用模拟 API 和真实浏览器，验证管理员在私聊与群聊里的审批展示与草稿保留。数据库测试另验聊天收件记录与权限过滤。

## 外部入口的工具权限回归

用 `tests/acceptance_agent_access.py` 验证[三态权限](../spec/reference/agent-access.md)。本机 RA 接收普通事件，测试模型按预设顺序调用 `remote_agent_access`。核对待询问、拒绝、后续同意、禁止和解除禁止，以及其他会话不能代答。用 `cargo test --offline store::permits` 复查申请与后续输入之间的约束。该回归不连接真实外部聊天服务。
