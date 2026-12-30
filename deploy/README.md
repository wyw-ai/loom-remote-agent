# 启动 Remote Agent 与 OI

## 单仓快速启动

在装有 Docker Compose 的空机器上，只克隆本仓并执行以下命令。首次构建会获取官方固定提交、工具链镜像和软件依赖。需要 DeepSeek 时先在当前终端私下提供 `DEEPSEEK_API_KEY`。模型凭据仅在运行时使用。

```sh
docker compose up -d
docker compose ps
docker compose logs --tail=30 devops
```

OI 准备 PostgreSQL、Redis、OIS、OIC、工作区和 Code Mode，DevOps 接管这些基础服务并装配本机 Registry 后，安装本仓构建的 RA。管理台默认位于 [DevOps](http://127.0.0.1:8850/)，RA 位于 [WebUI](http://127.0.0.1:7331/webui/)。如有端口冲突可设置 `LOOM_DEVOPS_PORT` 和 `LOOM_WEB_PORT`。在私密终端分别查看两个登录令牌，请勿粘贴到聊天或日志中。

```sh
docker compose exec devops cat /state/devops/console.token
docker compose exec devops cat /state/devops/ra.token
```

同一 Docker 主机的标准 OI 和 RA 入口共用 `loom-seed` 项目。重复启动应沿用同一项目和卷，不要删除卷或同时启动多个引导过程。已有标准 OI 可在现有 DevOps 的应用商店安装 Remote Agent。新建标准 Agent 自动选用本次确认的 DevOps 操作，已配置的 Agent 保持原选择。

如果标准 OI 在连接文件中提供了 `workspace_id`，安装账号的 Agent 可以在普通会话里发现该共享工作区。文件、技能和 Shell 操作按任务申请，批准后只对本次运行有效。没有该字段时继续沿用原来的工作区配置。安装程序不会把其他项目加入发现范围。

进入空白会话后可直接让 Agent 安装「Loom 全家桶」。官方套件包含 PostgreSQL、Redis、OIS、OIC、Registry、RA、Chat 和 DevOps，全部支持匿名读取。标准安装会登记本机执行器、构建和运行位置。DevOps 按部署清单复用已就绪的服务，为缺少的应用分配资源并安装。

要更新软件包，可让 Agent「通过 DevOps 把 filesystem 更新到最新版并上架，保留已装设备的版本」。可用范围以当前软件源、构建配方和分发授权为准。首次发布 Workspace Bundle 时须备齐成员，已有组合则按依赖关系重组。已有标准环境升级保留原 Registry 索引，详见[交付验收](../docs/spec/reference/server-build.md#delivery)。

如需私有应用，先在 DevOps「设置 → GitHub App 绑定」授权读取软件源仓库和所需的应用仓库，再到「设置 → 软件源管理」添加软件源地址。绑定 GitHub 不会自动订阅私有源。添加后可让 Agent 按来源选择应用或套件，官方套件的成员保持不变。预览提示缺少权限时，核对具体仓库的读取授权后重新预览。

额外交付包是可选项。首次启动前可将 `LOOM_DELIVERY` 设为管理员确认过的本机交付目录绝对路径。Compose 只读挂载该目录，重复启动时保留相同目录和版本。详见 [OI 的标准安装与交付约定](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/application-deployment.md#standard)。

原生发行包要复用同机标准 OI，可先校验受保护的连接文件，再只启动 RA。需要 Python 3.10 或更新版本，Linux 下连接文件权限设为 `0600`。已有 DevOps 托管的 RA 由原管理面维护，避免重复启动。

```sh
python scripts/standard_oi.py --connection /private/oi/ra-connection.json
python scripts/deploy.py --state ./local-ra --bundle ./release --standard-oi /private/oi/ra-connection.json
```

RA 复用 OIS 消费身份和原生执行通道，按[首次装配契约](../docs/spec/reference/oi-http-workspaces.md#standard-oi)检查指定的 DevOps 与 Code Mode。文件中不需要 OIS 管理员凭据。RA 状态可以用独立 SQLite，也可以按下文连接 PostgreSQL。

## 受管部署的目标边界

RA 保留本页的独立发行入口、就绪检查和[副本接管](../docs/spec/architecture/runtime.md)。多项目环境可交给 [Loom DevOps](https://github.com/wyw-ai/loom-devops-use) 管理版本、切换和恢复。同一目标移交后，原安装入口不得并发替换受管副本。跨服务组合维护升级顺序和联验，RA 不内置发布器。

维护 Agent 按授权复现问题、修复代码或请求部署。工作区写入、生产发布和目标 Service 调用分别授权。发布受理后保存操作标识，发起 Session 断开时由目标执行者继续已核准的步骤。重连后先查原结果。验收时中断发起请求的 RA 副本，核对同一操作、其余副本、Session 接续和工作区访问，再单独验证发布失败后的恢复。

## 独立工作区组合

已有工作区组合要保留原有的 `loom-remote-agent` 项目和持久卷。源码构建时将 `loom-remote-agent`、`loom-core` 和 `loom-oi` 放在同一父目录下，在本仓根目录执行下列命令。下文独立组合命令均沿用该终端的 `COMPOSE_FILE`。使用 Linux 预构建发行包时，在包含 `compose.yaml`、`scripts` 和 `release` 的发行目录执行，跳过第一行。

```sh
export COMPOSE_FILE=compose.workspace.yaml
docker compose up -d --build
docker compose ps
docker compose logs --tail=30 ra
```

Compose 初始化 PostgreSQL、Redis、OIS、OIC、RA 和 WebUI。数据库、Redis 数据、凭据与项目使用持久卷。RA 和 OIS 各有自己的数据库账号，原生调用使用单独的 Redis Stream 授权，HTTP 目录校验 OIS 实例与私有 CA。首次启动前可以设置以下变量。

| 变量 | 作用 |
| --- | --- |
| `LOOM_PROJECTS` | 指定允许 OIC 使用的项目父目录，使用宿主机绝对路径。默认使用独立卷 `projects`。 |
| `LOOM_WEB_PORT`、`LOOM_OIS_PORT` | 分别映射本机回环端口，默认 `7331`、`25220`。 |
| `LOOM_MODEL_ROUTES`、`LOOM_DEFAULT_MODEL` | 模型配置与默认模型。也可以设置 `DEEPSEEK_API_KEY` 使用内置路由。 |

访问 [WebUI](http://127.0.0.1:7331/webui/)。在本机私密终端查看初始管理员凭据，登录后妥善保管。请勿把输出贴到日志或聊天中。

```sh
docker compose exec ra cat /var/loom/ra/admin-token
```

OIS 的独立管理员凭据位于 OIS 容器 `/var/loom/ois/admin-token`，本地信任根为 `/var/loom/ois/ca.pem`。OIS 默认服务地址面向 Compose 网络。

## 在网页添加 Windows 设备

首次联合部署会准备受限的邀请签发权限和 Windows x64 接入包。接入包只包含 OIC 和 Workspace Bundle，不依赖 Registry、Git、Go 或 Python。Code Mode 继续使用联合部署的执行服务。

**跨电脑访问**　为 RA 服务配置两个从目标设备可达的地址，使用受信任证书和独立域名，不带路径。例如在启动 Compose 的环境里设置以下变量。

```dotenv
LOOM_RA_PUBLIC_URL=https://ra.example.org
LOOM_OI_PUBLIC_URL=https://oi.example.org
```

让反向代理将前一个域名转发到 RA，允许下载 `/api/oi/downloads/oic-windows-amd64.zip`。后一个域名转发到 OIS，保留配对接口与 WebSocket 升级。内网的服务名和容器回环地址无法用于第二台电脑。原生同机调试可使用自动配置的 HTTP 回环地址。

1. 管理员打开「设备与工作区」，点「添加设备」。当前账号需已启用官方 OI 连接、工作区插件和自动同步。旧版登记按[账号迁移说明](../docs/device-subject-migration.md)切换。
2. 在目标电脑打开 Windows PowerShell 5.1，粘贴网页生成的命令。邀请十分钟内有效，仅可兑换一次。请勿转发或写入共享脚本。下载后会核对 SHA-256。
3. 输入目录绝对路径，交互终端也可按回车打开目录选择器。确认名称、写入、Shell、Skills 与登录自启。默认仅允许读取。启用 Shell 需要 PowerShell 7，命令继承当前系统账户的权限，可能访问所选目录之外的文件。
4. 等网页显示工作区就绪，选择 Agent，点「授权并新建会话」勾选目录。其他 Agent 可在其「外部能力 → 按设备」中选用同一台电脑，勾选「允许」决定可选范围，勾选「默认」用于聊天和新会话。无需重复接入。

设备配置在 `%LOCALAPPDATA%\Loom\devices\<host-id>\oic.yaml`，使用同一安装目录内的 `oic.exe --config <配置文件> autostart disable` 取消登录自启，使用 `oic.exe --config <配置文件> stop` 停止当前进程。

**已有部署和外部 OIS**　复用既有配置时不会自动增加授权。`--reuse-oi` 保留外部 OIS 的独立运维权限。需要邀请时由 OIS 管理员按 [OI 受托设备邀请](https://github.com/wyw-ai/loom-oi/blob/main/docs/spec/reference/packages.md#device-join) 配置，指定已绑定的消费凭据，并将专用签发凭据分别注入 OIS 的 `OI_JOIN` 和 RA 的 `LOOM_OI_DEVICE_ISSUER`。将对应版本的 `oic-windows-amd64.zip` 放在 RA 发布包根目录，启动脚本自动计算校验值。直接启动二进制时还需配置 `LOOM_OI_WINDOWS_ARCHIVE` 与 `LOOM_OI_WINDOWS_SHA256`。使用 `per_subject` 的既有部署请先查看[主体契约与同步升级](../docs/spec/reference/oi-http-workspaces.md)。

**复测**　Windows 开发机准备 Node.js、playwright-core、Chromium 和独立 Redis，设置 `LOOM_REDIS_URL`，可用 `LOOM_PLAYWRIGHT_MODULE` 和 `LOOM_BROWSER_EXECUTABLE` 指定模块与浏览器路径，在 RA 仓库执行 `python tests/device_join_windows.py --bundle <Windows联合发布包目录> --artifacts <截图目录>`。测试使用实际浏览器、Windows PowerShell 和全新 OIC 身份，模型由确定性测试服务代替。跨机验收另用未安装过 OIC 的 Windows 电脑，经上面的两个 HTTPS 地址和目录选择器复测。

`docker compose stop` 可停止整套服务。再次启动保留卷、授权、工作区和先前的停用选择。不要在需要保留数据时删除卷。当前组合以单份 RA 服务启动。多 Pod 需部署一致的数据库、命名空间、Redis、可信身份与模型配置，不能在每个 Pod 重复执行独立部署初始化。

## 手动部署

已下载当前平台完整发行包时，可跳过构建。源码构建需要 Python 3.11+、稳定版 Rust、C 工具链和满足 OI `go.mod` 的 Go。构建使用临时 Go 工作区，不修改开发者的 `go.work`。

```sh
python scripts/build_release.py --out target/loom-release --package
cd target/loom-release
```

手动启动需要先准备独立的 Redis 6.2+ 实例，设置 `LOOM_REDIS_URL`。单机不指定 `LOOM_DATABASE_URL` 时使用 SQLite。若使用 PostgreSQL，设置 `LOOM_DATABASE_URL` 为可用数据库地址，并可通过 `OIS_DATABASE_URL` 为 OIS 分配独立数据库。可分别设置 `LOOM_PEER_REDIS_URL` 和 `OIS_REDIS_URL`，让跨部署调用和 OIS 使用各自的 Redis 凭据。

```sh
python scripts/deploy.py --bundle release --state .loom/deployment --workspace .loom/projects
```

脚本在回环地址启动 OIS、OIC 和 RA，使用独立的工作目录和安装记录。`--ois-port` 与 `--bind` 可调整监听地址。首次建好后从 `.loom/deployment/ra/admin-token` 读取管理凭据。按 Ctrl+C 停止脚本本次启动的进程。重跑时使用相同目录、端口、授权和后端，切换部署应选择单独的状态目录。请将状态目录放在仅自己可读写的位置，特别是在 Windows 的共享磁盘上。

## 本机 Agent 与可选的外部管理

全新部署首次启动时，API 进程在只有一个可信管理员所有者时创建 `assistant`（Loom），默认全量。多个管理员所有者并存时用 `LOOM_OI_LOCAL_OWNER` 指定其中一位。使用 `LOOM_ALLOWED_BUILTINS_JSON` 限定工具的嵌入式所有者沿用宿主初始化。已存在 Agent 的部署保持原配置。首次创建和迁移使用数据库标记，重启、增加副本或删除最后一个 Agent 都不会自动再造全量助手。

普通用户新建助手默认标准能力。登录后在 Agent 设置中选择标准、自定义或全量。让 Loom 在本站创建其他助手并交办，无需先给 OIS 发布管理 App。按[绘图助手示例](../docs/spec/reference/agent-management.md#actions)核对助手 ID、实际装配能力和最终结果。

**按需发布。** 联合部署默认不向外发布管理操作。其他应用或另一套 RA 需要经 OIS 调用时，首次启动可把以下策略保存为 `management.json`。实例只允许指定调用者读取 `research` 并修改简介。按实际 ID 替换示例。

```json
{
  "caller_agents": ["assistant"],
  "agents": ["research"],
  "actions": ["inspect", "preview", "apply"],
  "operations": ["agent.read", "agent.update"],
  "read_fields": ["name", "description"],
  "fields": ["description"]
}
```

手动部署用策略文件，Compose 用 `LOOM_RA_MANAGEMENT` 传入 JSON 原文，二者任选其一。

```sh
python scripts/deploy.py --bundle release --state .loom/deployment --workspace .loom/projects --ra-management management.json
```

```sh
LOOM_RA_MANAGEMENT="$(cat management.json)" docker compose up -d --build
```

脚本将选定的 `remote-agent` 操作绑定到 SDK 通道 `ra-main` 和 OIS 实例授权。签名密钥只在两端使用，启用主体透传的 peer 不参与消费端密钥自动分发。调用方须已获该实例和相关操作的使用权。通过实例调用 `inspect` 读取 `{"resource":"agent","target":"research"}`，用 `preview` 提交 `{"resource":"agent","operation":"update","target":"research","desired":{"description":"整理研究资料"}}`。核对后仅将返回的 `plan_ref` 交给 `apply`。在管理台读取新修订并检查其他字段未变。

`caller_agents` 和 `actions` 必填。按需约束 `operations`、`preview_only`、目标、字段、模型、插件和包。允许创建后继续管理由同一调用者创建的助手，还需开启 `allow_created_agents` 并授予实际操作。`delegate` 可固定新助手的 `grants`、`allowed_selection` 与 `self_management`。安装插件时用 `source_digests[包名][版本]` 锁定审批过的来源。详见[授权与修订](../docs/spec/reference/agent-management.md#revisions)。

**已有部署升级。** 首次初始化保存 `ra/exports.json` 和配套 OIS 配置，重启沿用已保存策略。旧版联合部署切换前停止该组合的配置写入，备份整个状态目录与数据库并验证可恢复。运行以下命令先检查计划和受影响文件，再应用。脚本核对原授权，逐项转换委托范围，撤下旧的文件维护入口，生成带核验的原始配置备份。配置不一致时先复核，不能从发现的服务猜测授权。

```sh
python scripts/migrate_management.py --state .loom/deployment
python scripts/migrate_management.py --state .loom/deployment --apply
```

新版本首次启动另行迁移 Agent 数据，不会自动提升已有用户的权限。重新核对原助手的所有者、指令、会话选择与已获授权。回滚须配套恢复旧二进制、原配置和切换前的数据库快照。独立 OIS 不由此脚本改写。

变更已部署的范围时同步审查 RA 入口和 OIS 成员、凭据及授权，切换到主体透传前轮换曾由自动配对分发的签名密钥。`--reuse-oi` 不改外部 OIS，须由管理员在双方分别配置后接入。

## 复用已有 OIS

准备好已配对的消费身份。提供 `LOOM_OI_LOCAL_URL`、`LOOM_OI_LOCAL_INSTANCE_ID`、`LOOM_OI_LOCAL_WORKSPACE_TOKEN`，按需提供 `LOOM_OI_LOCAL_OWNER` 和 `LOOM_OI_CA_FILE`。地址应使用 HTTPS 或本机回环。消费身份只能看见已授权的目录。原生连接需要 OIS 支持已授权的 Core 配对，或提供 `LOOM_OI_PEERS` 及其引用的密钥、Redis 地址和凭据变量。管理员令牌不能代替消费凭据。

- 手动方式可在构建时加 `--reuse-oi` 仅生成 RA，再执行 `python scripts/deploy.py --bundle release --state .loom/existing --reuse-oi`。
- Compose 方式把这些变量及后端、模型配置放入私有文件 `.loom/paired/ra.env`，执行 `docker compose -f compose.reuse.yaml up -d --build`。私有 CA 可放在 `.loom/paired/ca` 下，容器内文件名为 `/run/loom-ca/<文件名>`。使用从容器内可达的地址。

两种方式只启动 RA。未指定 RA 自身的数据库和事件队列时使用本地 SQLite。跨部署调用仍使用 OIS 已授权的原生通道。它们核对已登记的 OIS 身份并查看可用目录，保留现有 OIS 与 OIC 的配置。不再使用该 OIS 时，先撤销不需要的凭据和授权。

### 一个 OIS 上有多组消费凭据

已有插件迁移时保留插件 ID 和 Service ID，把插件的 `transport` 设为 `oi-http`，`ois_instance_id` 填真实实例 ID。工作区仍用原默认连接。若同一插件下的 Service 分属不同消费身份，可给 `LOOM_OI_PEERS` 增加独立别名。每个别名与默认连接使用相同的 `origin`、`realm` 和 `endpoint`，并在 OIS 配置各自的 `peer`、密钥和消费凭据。将 `LOOM_OI_SERVICE_PEERS` 设置为以下结构的 JSON。

```json
{"ois_id":{"existing-plugin":{"files":"files-scope","messages":"messages-scope"}}}
```

以上三层键依次为真实 OIS 实例 ID、插件 ID、Service ID。该插件只同步显式列出的 Service，按别名分别认证。缺凭据或撤销授权时拒绝调用，切换映射后要刷新工具。未列出的插件仍使用原连接。只在允许执行器处理对应结果时，才将别名加入执行器所属连接的 `share_with_executor` 列表。迁移前先备份 HOME，核对更新前后的工具 ID 和 Agent 授权。

## 首次核对

1. 新建部署会在独立 OIC 安装 Code Mode，再由 Workspace Bundle 创建 `local` 项目。已有部署只读取可见项目。启动输出分别报告目录中的执行器、项目和模型配置。目录可见不代表 Agent 已获授权或执行器可运行。
2. 登录后选择初始 `assistant`，新建 Session 并选择 `local`。模型可用时，让它通过 Shell 写入一个测试文件，再用文件工具读取。新增第二个项目后，可在同一 Session 分别读取两边的同名文件。
3. 用 Loom 查看当前能力，创建标准助手并交办一次。核对同一操作的受理回执、终态和结果。普通项目文件不影响 RA 配置。
4. 若看不到 Code Mode，请检查 OIC 上的 `code-mode` 实例、`execute` 的发布和委托授权，以及 RA 的原生连接。缺少模型时可先登录并检查目录，再配置模型。默认不会把任意主机的安装权授给初始 Agent。

源仓库中的 `tests/deployment_e2e.py` 验证实际部署、复用、管理动作、工作区，以及通过 Code Mode 发现、读取、新建和修改 Agent 与拒绝越权写入。指定 `LOOM_DATABASE_URL` 时还会启动独立 HOME 的第二个 RA 进程，核对修改、新建和会话、Run、事件查询结果。`tests/oi_install_browser_e2e.py --native` 使用真实 OIS、OIC、浏览器和两个不同 HOME 验证安装审批、当前 Session 生效、撤权及跨实例继续运行。执行这些测试前使用独立的测试数据库和 Redis。

### 验证共享 PostgreSQL 的首次启动与升级

准备 Python 的 `psycopg`、PostgreSQL 可执行目录和新旧两版 RA。旧版需支持 Session 选择且尚未引入能力模式。测试脚本会自行创建临时数据库和相互独立的 HOME，只监听回环地址。只验证首次启动时可省略 `--old-bin`。

```sh
python tests/agent_modes_pg_e2e.py --pg-bin /path/to/postgres/bin --bin /path/to/new/loom-harness --old-bin /path/to/old/loom-harness
```
