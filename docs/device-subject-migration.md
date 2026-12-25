# 将已登记设备迁到所属账号

仅旧版 RA 按 Agent 邀请的设备需要这次迁移。新版按账号列出设备，Agent 使用设备应用或工作区仍需授权。未迁移的登记不会被新版识别。旧邀请应在升级前完成兑换或到期，升级后再签发新邀请。

## 1. 在旧版 RA 运行时导出计划

先备份 RA 和 OIS 的持久数据，暂停登记和授权变更。通过受保护的环境变量 `RA_ADMIN_TOKEN` 提供该账号的 RA 管理员令牌。使用 Python 3 在仓库根目录运行脚本。示例中的地址、账号、OIS 实例、原 Agent 和 Host 都要替换成实际值。

```powershell
$source = @(
  '--ra', 'https://ra.example.org',
  '--owner', 'alice',
  '--instance-id', 'ois_0123456789abcdef0123456789abcdef',
  '--device', 'assistant', 'host-11111111111111111111111111111111',
  '--device', 'writer', 'host-22222222222222222222222222222222'
)
python scripts/migrate_device_subject.py @source --output plan.json --review-allowed review.json
```

每次指定一个账号和一个 OIS。使用部署时固定的 `LOOM_OI_LOCAL_INSTANCE_ID` 和旧版 `GET /api/agents/{id}/device-apps` 返回的完整 `host`。每台设备单独列一项 `--device`，不按名称猜测。脚本只用 GET 核对管理员、Agent 归属、已连接的 OIS 和设备登记。旧版设备列表省略了实例 ID，离线步骤还会对照 OIS 状态核验。脚本只创建新文件，请将计划和审阅文件放在受限目录。

## 2. 按需保留原 Agent 的权限

仅迁移设备归属时，省略 `--review-allowed review.json` 并跳过本节。原来没有 `allowed_selection` 的 Agent 升级后会失去隐式设备权限，可在新版中另行选择。已显式设置的范围（包括空数组、部分操作）保持不变。

如需保留隐式权限，请确保设备在线、所需应用已启动，等待目录同步后再导出。对照 `review.json` 中的 `visible` 核对 `patch.allowed_selection` 和现有 `default_selection`。显式范围会替换该 Agent **全部**隐式 OI 范围，因此包含其他连接当前可用的项目。未发布的能力无法恢复，后续新增实例须另行授权。仅含 `ref` 表示原先允许整项，含 `actions` 表示只允许列出的操作。

确认后，在旧版 RA 上执行以下命令。

```powershell
python scripts/migrate_device_subject.py @source --apply-allowed review.json
```

脚本重新读取原 Agent 的 `/capabilities` 和修订号。审阅内容与现状不一致时停止。仅对缺少 `allowed_selection` 且有可用能力的 Agent 逐个提交带 `expected_revision` 的 PATCH，保留默认选择、会话和安装授权。中途失败时，已成功的修改仍生效。核对结果后用新文件名重新导出和审阅。

## 3. 选择一种方式迁移 OIS 登记

### 共享 PostgreSQL 在线迁移

适用于 RA 与其他服务共用 OIS 的站点。保持业务在线，暂停设备接入、安装和配置变更，等待旧邀请到期或兑换完成。用原配置、原运行环境滚动更新 OIS，核对各副本就绪。准备好新版 RA 和原版本的回退路径。确认相关设备没有正在执行的工作后，用一个新版 OIS 实例的配置执行预演。

```powershell
ois migrate-device-subject --config ois.yaml --input '@plan.json' --online-postgres --dry-run
ois migrate-device-subject --config ois.yaml --input '@plan.json' --online-postgres --apply
```

核对预演的 `changed_hosts`，只执行一次应用。写入冲突或超时时先重新预演。记录实际变更的 Host，再次预演应为空。立即滚动更新 RA，等待目录同步。新旧 RA 对登记归属的判断不同，切换期间受影响的设备能力会短暂不可选。其他服务可继续访问 OIS。核对每个副本的设备候选、各 Agent 有效权限和原会话选择，恢复设备操作。之前生成的安装计划需重新预览。

需要回退时，只对本批次实际变更的 Host 交换 `from` 和 `to`，先预演核对再应用，滚动恢复 RA 原版本并确认设备归属。若调整过授权，单独核对并按原记录恢复。在线期间产生的新消息和其他业务数据应保留。

### 停服迁移

停止旧 RA 和全部 OIS 副本。使用新版 `ois`、原配置及其运行环境，在持有原数据的部署上预演。核对 `changed_hosts` 与计划后再执行第二条命令。

```powershell
ois migrate-device-subject --config ois.yaml --input '@plan.json' --dry-run
ois migrate-device-subject --config ois.yaml --input '@plan.json' --apply
```

再次预演应无待变更的 Host。启动新版 OIS 和 RA，等目录同步后在「我的设备」核对设备清单，再验证各 Agent 的可用范围及原有会话选择。若需回退，停服并成套恢复升级前的 RA、OIS 版本与备份。
