# OI 接入与工作区管理

管理员在 RA 连接一次 OIS，就能在「工作区管理」看到该连接获准管理的 Host，包括还没有工作区的 Host。选择环境和 App 创建项目后，项目就能出现在有权限的 Agent 和 Session 的选择器里。一个会话可以同时使用同一台机器上的多个项目，也可以跨机器、跨 OIS 配合普通 Service 工作。

## 已确认的分工

- Host 上的官方 `workspace` OIApp 管理项目定义、启停和所选 App。OIC 管理安装包和实例，同一份包可给不同项目启动独立实例。OIS 根据实际登记发布每台 Host 的管理 Service 和每个工作区的聚合执行 Service。项目改名、增减 App、重启和重复连接沿用原身份。
- RA 的 `internal-tools` 同步一次获授权的 HTTP 目录。官方工作区插件复用它发现管理和执行入口、汇总状态、提交管理操作、装配所选项目。普通 Service 继续按一个 Service 一个 Toolset 提供。管理权限单独授予，管理入口、工作区与普通工具不重复出现。
- Agent 分别限定工作区和普通 Service 的可用范围与默认多选。Session 创建时分别继承或显式选择，允许空选，后续可独立调整。自动发现增加候选项。修改选择从下一 Run 生效，撤权立即约束新派发。
- 每次调用使用已选工作区或 Service 的稳定别名。同名 Action 在不同实例、目录或权限下保留各自入口。文件、终端和 Skill 在 OI 侧绑定实际项目。RA 记录模型可见名、来源、ToolCall 和 OI 调用号，不接管本地进程或文件操作。

[本轮目标与跨仓验收](../../../spec/goals/oi-http-workspaces.md) · [管理、装配与迁移规范](../../../spec/reference/oi-http-workspaces.md)

## 已有接入

已上线的按 Host 准备固定项目、Session 单选和手工登记方式见[兼容路径](../../../spec/reference/oi-http-workspaces.md#legacy-selection)。已有 MCP 连接、用户自建 Service 及 `loom-oi` 管理能力继续按原配置使用。[首轮目标与记录](../../../spec/goals/oi-workspace-tools.md) · [封板快照](../../archive/oi-workspace-tools/2026-11-24-service-toolsets/design.md)
