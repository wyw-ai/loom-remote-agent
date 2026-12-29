# RA 的应用部署

[标准入口](../../../compose.yaml) 由 OI 启动 DevOps，由 DevOps 安装本仓的 RA。[各应用部署清单](../../../compose.workspace.yaml) 单独引用工作区组合中的服务，避免安装 RA 时重复引导 OI。每个独立目标各自固定仓库提交、部署清单和制品。共享镜像的变化不能自动重启其余角色。

| 应用 | 所有单元 | 安装时核对 |
| --- | --- | --- |
| [ra](../../../deploy/ra/deployment.yaml) | ra | 容器端口 7331 的 /health、可用模型和 OI 配对 |
| [ois](../../../deploy/ois/deployment.yaml) | ois | 服务身份、独立权威库、TLS 与受信配对 |
| [oic](../../../deploy/oic/deployment.yaml) | oic | 设备身份、选定 OIS 和获准工作区 |
| [postgres](../../../deploy/postgres/deployment.yaml) | db | 数据卷、角色和独立库分配 |
| [redis](../../../deploy/redis/deployment.yaml) | redis | 事件通道和分角色访问控制 |

`init` 仅用于受信首次初始化。[启动器](../../../scripts/deploy.py)在完整安装模式生成本地口令、库、流和 ACL，构建还依赖同级的 Core 与 OI 快照。接入已有环境时必须验证构建来源和实际配置注入，缺项要列出，不能重新运行初始化覆盖原绑定。[复用模式](../../../compose.reuse.yaml)单独使用获准的配对配置。已有 OIS、OIC 采用其原身份，不能另建一组同名服务代替。

同一环境的同一共享组用 `loom.events/store` 选定集群，RA、OIS 分配独立库及角色。`loom.events/bus` 确定 Redis 和业务通知流，Chat 接入同一逻辑库与通知流。RA 与 OIS 另用配对的方向流，权限独立。`loom.oi/server` 固定逻辑 OIS，应用发布和设备授权仍由 OI 核验。单独部署 RA 时能继续使用其原有独立启动方式。

用确认过的 RA 和 Chat 做验收。单独回滚 RA 后核对 Session、设备、各服务版本、存储和分配未变。把 Chat 通知流改为另一个值，须报告差异。只在测试环境验证无权的跨组读取会被拒绝。
