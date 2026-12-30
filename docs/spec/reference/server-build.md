# RA 服务端版本与来源

[更新目标](../goals/project.md#server-update) · [CI 工作流](../../../.github/workflows/server-build.yml) · [构建程序](../../../ci/build.py)

<a id="delivery"></a>
## Agent 查询和交付

RA 同时是可部署的服务和 DevOps 的调用方。能力从 OI 发现，动作、入参和可选值以目标 DevOps 的契约为准。RA 不维护第二套应用目录、版本号或分发状态。

- 从应用查构建来源与结果，通过 `inspect` 查询 `artifacts`、`releases` 和 `dependencies`。制品以摘要和平台核对，Release 固定选用的制品和依赖。应用当前运行版本、下载可见性、Registry 推荐及设备实装版本各自回读。上游 GitHub Release 和站点的 Release 分开标识。
- 用 `options` 找到符合用户目的的操作，按候选的 `ref` 做 `preview`，核对具体目标、版本和影响范围后才 `apply`。断线时以原 `operation_id` 调用 `get_operation`，保留其归属环境与会话。结果不明时先核对实际去向，不重复发布。
- PIE 只要求构建时保留私有文件。明确要求开放下载才对指定 Release 执行 `distribute`，目标为 `download`。撤回后核对原公开链接失效且私有文件仍在。RA 发布走指定环境的服务部署，回读运行版本、健康和回滚来源。
- 标准 OI 统一装配 Registry 和独立的构建服务。RA 沿用原 OIS 连接、DevOps 实例和操作，不保存发布凭据。旧环境升级后从原 DevOps 实例刷新工具描述，已有 Agent 的显式选择和设备安装状态保持不变。
- 在已选 DevOps 上用 `inspect(view="distribution", application="filesystem")` 查获准的 Registry、平台、候选和依赖它的 Bundle。没有适用候选时，取 `options(intent="build", target="registry", application="filesystem", package_kind="app")`，核对仓库、固定提交和平台后走预览、确认及回读。仅请求构建时，在候选完成后停止。
- 上架时使用 `options(intent="distribute", target="registry", application="filesystem")`，多目标时指定已选 Registry。核对受影响的 Bundle 后确认。回读每个平台的发布结果，用 `inspect(view="dependencies", application="workspace")` 核对 Workspace Bundle 替换的成员与保留的摘要。缺平台、缺授权、无配方或构建服务离线时说明受阻环节，保留原操作号。其他 OIApp 和 Bundle 沿用同一流程。除非另行指定设备安装，不触发已有设备更新。

## 构建与追溯

服务程序和配置分开交付。RA 的 Linux amd64 单制品为 `loom-harness`。包含嵌入程序的 WebUI 资源。插件契约与数据迁移仍需按各自版本规则处理。在隔离目录将本仓与 `wyw-ai/loom-core` 平级检出，均使用干净的 Git 工作树。Core 的提交固定在构建程序和工作流中，升级依赖时同步更新两个位置。使用 Python 3.10 以上和 Rust 1.96.1、x86_64-unknown-linux-musl 标准库、musl-tools 和 C 编译工具。依赖由 Cargo.lock 锁定。

```sh
cd loom-remote-agent
python3 -B ci/build.py --out ../dist
cd ../dist
sha256sum -c SHA256SUMS
./loom-harness --version
```

输出目录须不存在，构建时不需站点权限。随包提供 SHA256SUMS 和 source.json。schema 为 1，repository 为完整 HTTPS GitHub 地址，commit 是当前提交的完整 SHA，artifact、sha256、size 和 platform 描述文件名、字节摘要、字节数与 linux/amd64 平台。dependencies 的 loom-core 记录固定的 Core 提交。命令输出可离线核对二进制内嵌的两个提交。此命令无需启动服务或接触生产数据库。

## 自动交付

Linux 单制品构建在原生库建立符号索引前，按成员名统一不同批次的归档顺序。手动对功能分支执行工作流时，两台独立的 runner 构建同一提交，逐字节比对二进制、来源清单与校验文件。功能分支只保留 Actions 附件。

推送到 `main` 或手动运行主干工作流时，生成一份 Actions 制品 `server-linux-amd64-<完整提交>`。先发布 `loom-ci-<完整提交>` GitHub Release，若已有同名 Release，需逐字节核对三份文件。任一文件不同都会阻止交付，原 Release 不被覆盖。带 `[artifacts-only]` 的主干推送也跳过站点交付。

仓库变量 LOOM_SERVER_DELIVERY 为 true 且 LOOM_SERVER_HOST 已配置时，仅 `refs/heads/main` 可通过独立作业向 DevOps 交付候选。该作业使用仅本次有效的 GitHub OIDC 身份，站点独立核对工作流身份、分支、提交与制品。生产部署凭据不进入构建流程。摘要只能验证内容，来源也需核准。DevOps 仅接收本仓主干工作流的 `loom-harness`，检查更新只比较已签收的候选和当前运行版。首次换源要明确选择主干候选并保留原 Release。获准后走预览、发布和逐副本健康检查，断线后按原操作号查进度。失败时可选先前可用的 Release 回滚，无需重新构建或升级客户端。站点保留实际运行版本的来源，不能以分支当前指向代替历史记录。
