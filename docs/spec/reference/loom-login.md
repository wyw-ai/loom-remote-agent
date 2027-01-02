# Loom Login 与 RA 浏览器登录

RA 可接入内置 OIS 提供的 Loom Login。授权码与 [PKCE S256](https://www.rfc-editor.org/rfc/rfc7636.html#section-4.2) 的使用参照 [RFC 9700](https://www.rfc-editor.org/rfc/rfc9700.html#section-2.1.1)。协议范围限于 Loom 登录。原有 Bearer 登录仍然可用。未设置 `LOOM_LOGIN_JSON` 时，界面只显示本地登录方式。

## 配置与权限

在 RA API 服务上配置 `LOOM_LOGIN_JSON`。以下为本机示例，部署时替换示例密钥。

```json
{
  "issuer": "http://localhost:18680",
  "client_id": "ra",
  "client_secret": "<与 OIS 注册值一致的客户端密钥>",
  "origin": "http://127.0.0.1:18681",
  "users": {"alice": "alice-ra"}
}
```

`issuer` 和 `origin` 分别是 OIS 和 RA 的公开源，使用规范化 HTTPS 地址，省去末尾的斜杠。仅回环地址允许 HTTP。把 `{origin}/api/loom-login/callback` 作为该客户端的完整回调地址注册到 OIS。浏览器从配置的 RA 源进入。所有 RA API 副本应使用一致的登录配置。浏览器处于其他源时只显示本地登录。

`users` 的键是该发行方的 `subject`，值是 `LOOM_AUTH_JSON` 中显式声明的本地 `subject`。示例要求只有一条本地身份显式声明 `"subject":"alice-ra"`，且该身份未启用 `source`。映射必须一一对应。缺少本地主体、主体重复、映射到来源凭据或配置无效时，服务拒绝启动。可省略未开放登录的账号。未映射的外部主体不能登录。

本地身份决定 `owner`、`admin`、`approve` 等权限。登录不创建账号、不改变授权。登录用的稳定身份为 `{issuer, subject}`。该本地身份使用 Bearer 时也对应相同的稳定身份。界面分别展示登录主体及所属账号。显示名不参与身份匹配。

`GET /api/identity` 返回本地 `subject`、`owner`、`display_name`、实际权限和 `actor`。`loom_login` 表示当前身份是否有 Loom 映射，不能用它推断这次登录使用了哪种凭据。未映射的人使用 RA 实例签发的本地主体。来源凭据没有人的 `actor`。

## 浏览器流程

1. `GET /api/loom-login/status` 仅报告 `enabled`。浏览器访问 `GET /api/loom-login/start`，RA 生成独立的 64 位十六进制随机 `state` 与 `code_verifier`，设置五分钟有效的 HttpOnly、Secure、SameSite=Lax 临时 Cookie。
2. RA 将浏览器引导至 `{issuer}/loom-login/authorize`，携带 `client_id`、`redirect_uri`、`state`、`code_challenge` 及 `code_challenge_method=S256`。挑战值是 verifier 的 SHA-256 摘要，以无填充 Base64URL 表示。
3. OIS 引导浏览器回到 `GET /api/loom-login/callback?code=…&state=…`。RA 先校验浏览器绑定，原子消费一次性状态，再由后端向 `{issuer}/loom-login/exchange` 发送 JSON 字段 `client_id`、`client_secret`、`redirect_uri`、`code`、`code_verifier`。后端禁止跟随重定向。
4. OIS 返回 `{"actor":{"issuer":"…","subject":"…"},"name":"…"}`。RA 精确核对发行方，再查找本地身份。验证通过后轮换浏览器会话并返回 WebUI。浏览器不会收到 RA 的 Bearer 或 OIS 客户端密钥。回调失败不会创建会话。

Loom 登录沿用 WebUI 的 HttpOnly 会话 Cookie 和每个标签页的会话标记。默认保持登录 30 天。取消勾选时，Loom 登录使用浏览器会话 Cookie（`/start?remember=0`），Bearer 登录仅在当前页面有效。断开连接会撤销当前 RA 会话，OIS 的登录状态由 OIS 管理。更换本地凭据、修改本地权限、修改或移除该身份的发行方或主体映射，都会使对应的已保存会话失效。

## Agent 与规则

管理台「行为规则 → Agent 身份」、GET /api/agents/{id}/access 与 Agent 的 remote_agent.inspect（resource=capability、view=access）共用 actor 字段。身份与工作区调用使用相同的 RA 实例标识、所有者和 Agent 标识。将凭据交给共享服务时，其服务授权仍独立。

API 副本启动时将可决定规则的已映射主体引用按本地账号写入共享状态。独立 Worker 复核时不需要登录密钥。原生消息按入站时的身份归属，实际改规则时再次核对当前授权。取消映射后旧消息不能放行，新授权也不能追认原先普通用户的消息。接入统一登录后，没有身份凭据的原生历史消息不能批准新申请。独立模式和已有渠道继续各自的会话约定。approve 仍负责原有的调用审批，修改 Agent 持久规则由 admin 决定。

同一 owner 下的多个主体共享该账号的工作范围。委托主体通过获准会话使用 Agent，不能打开所有者的私聊。应用间分别退出，公用电脑还应退出 Loom 登录服务。
