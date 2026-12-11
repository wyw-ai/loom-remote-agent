# Remote Agent 本机工作区

适用于已有原生 RA 服务的 Linux 主机。需要 Python 3.9+、Docker Engine 和 Compose v2。脚本启动一套独立的 OIS 和 OIC，只把 OIS 发布到主机回环地址。已有 OIS、RA 配置和 systemd 服务保持原样。

在 loom-oi 仓库构建与主机架构一致的发行包。ARM 机器把 `amd64` 换成 `arm64`。

```sh
python3 scripts/build-workspace.py --os linux --arch amd64 --out /tmp/loom-oi-bundle
```

在 loom-remote-agent 仓库运行安装脚本，使用可信的发行包目录。

```sh
sudo python3 deploy/local-workspace/start.py --bundle /tmp/loom-oi-bundle
```

默认项目为 `/var/lib/loom-ra-workspace/project`，容器内挂载到 `/workspace`。传入 `--workspace /srv/project` 可挂载已有目录，目录应由非 root 用户和组持有，且所有者可读写。OIC 以该用户运行，独立 HOME 持久化在 `/var/lib/loom-ra-workspace/home`。仅挂载允许 Agent 执行命令和改写的项目，勿挂载部署目录、宿主 HOME 或凭据。同一容器内不同项目的 Shell 共享执行账户，项目初始目录不能隔离进程或账户权限。

新版 OIC 首次运行时在 `projects` 环境建立默认工作区，启动 Filesystem、Shell 和 Skills。容器的 `/var/lib/loom-oic` 挂载到状态目录下的 `oic-data`，保存工作区身份、初始化记录、所选 App 和启停状态。删除或停用默认工作区后，重启和重复安装都会保留这一决定。备份与恢复时请一并保留 `oic-data` 和 `ois-data`。

### 授予或收回本机工作区管理权

首次安装和旧版本升级默认只授予 RA 工作区执行权。如需通过 RA 管理工作区，使用新版发行包，在原安装命令上追加 `--enable-workspace-management`。这会让本机 RA 工作区凭据同时获得该 OIS 上已登记工作区管理入口的访问权。RA 不会收到 OIS 管理员或通道凭据。

```sh
sudo python3 deploy/local-workspace/start.py --bundle /tmp/loom-oi-bundle --enable-workspace-management
```

不传选项会保留上次的选择。要恢复仅执行权限，将选项换成 `--disable-workspace-management`。两种操作都保留原项目、工作区定义和凭据。若原安装使用自定义的 `--state-dir`、`--workspace` 或 `--port`，请继续传入相同值。

### 连接 RA

多管理员时加 `--owner <RA 管理员的 owner>`。默认端口为 25220，可通过 `--port 25221` 调整。首次启动会用 `docker network ls` 和 `docker network inspect` 检查已有网络，选择一个无重叠的私有 IPv4 /28，成功后复用。若之前因网段冲突启动失败，直接重跑会重新选择。需要避开局域网或 VPN 路由时，可显式指定 `--subnet 172.29.248.0/28`。OIS 仅额外信任该私网的网关 IP 作为宿主回环转发来源。

脚本核对 OIS 实例、本机 Host 注册状态和所选管理权限后，生成仅 root 可读写的 `ra.env`。只有部分 App 就绪，或全部项目都已停止、删除时，本机 Host 也可以正常就绪。旧版 OI 继续核对原本的文件、终端和 Skills 组合。首次安装时，在 RA 的 systemd 服务覆盖配置中加入下面这行，执行 `systemctl daemon-reload` 并重启 RA。新建 Session 时可选择当前有可用能力的工作区。

```ini
[Service]
EnvironmentFile=/var/lib/loom-ra-workspace/ra.env
```

重复执行相同命令会复用实例、凭据和项目目录。升级时提供新版发行包即可。请将整个状态目录作为敏感数据保管，避免公开 `docker compose config` 或容器环境。需要停用时执行以下命令，项目和状态会保留。

```sh
sudo docker compose -f /var/lib/loom-ra-workspace/compose.yaml down
```
