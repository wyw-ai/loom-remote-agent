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

默认项目为 `/var/lib/loom-ra-workspace/project`，容器内挂载到 `/workspace`。传入 `--workspace /srv/project` 可挂载已有目录，目录应由非 root 用户和组持有，且所有者可读写。OIC 以该用户运行，独立 HOME 持久化在 `/var/lib/loom-ra-workspace/home`。仅挂载允许 Agent 执行命令和改写的项目，勿挂载部署目录、宿主 HOME 或凭据。

多管理员时加 `--owner <RA 管理员的 owner>`。默认端口为 25220，可通过 `--port 25221` 调整。首次启动会用 `docker network ls` 和 `docker network inspect` 检查已有网络，选择一个无重叠的私有 IPv4 /28，成功后复用。若之前因网段冲突启动失败，直接重跑会重新选择。需要避开局域网或 VPN 路由时，可显式指定 `--subnet 172.29.248.0/28`。OIS 仅额外信任该私网的网关 IP 作为宿主回环转发来源。

脚本核对 OIS 实例和工作区的文件、终端、Skills 后，生成仅 root 可读写的 `ra.env`。首次安装时，在 RA 的 systemd 服务覆盖配置中加入下面这行，执行 `systemctl daemon-reload` 并重启 RA。之后新建 Session 即可选用本机工作区。

```ini
[Service]
EnvironmentFile=/var/lib/loom-ra-workspace/ra.env
```

重复执行相同命令会复用实例、凭据和项目目录。升级时提供新版发行包即可。请将整个状态目录作为敏感数据保管，避免公开 `docker compose config` 或容器环境。需要停用时执行以下命令，项目和状态会保留。

```sh
sudo docker compose -f /var/lib/loom-ra-workspace/compose.yaml down
```
