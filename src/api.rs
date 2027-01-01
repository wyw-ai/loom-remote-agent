use crate::{
    App,
    config::{Identity, Provider},
    context,
    store::StoreError,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::collections::HashMap;
mod github_account;
mod interpret;
#[cfg(test)]
mod model_routes_tests;
pub(crate) mod oi_connect;
mod openapi;
mod stream;
mod webui;
mod webui_session;

type ApiResult = Result<Value, ApiError>;
type RouteInput = Result<(Provider, Option<String>), ApiError>;
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        let status = match e {
            StoreError::NotFound => StatusCode::NOT_FOUND,
            StoreError::Conflict(_) | StoreError::StaleLease => StatusCode::CONFLICT,
            StoreError::Invalid(_) => StatusCode::BAD_REQUEST,
            StoreError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, e.to_string())
    }
}
fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}
fn deny() -> ApiError {
    ApiError(StatusCode::FORBIDDEN, "permission denied".into())
}
fn prepare_choices(
    app: &App,
    owner: &str,
    previous: Option<&Value>,
    body: &mut Value,
) -> Result<(), ApiError> {
    let agent_id = body["agent_id"]
        .as_str()
        .or_else(|| previous.and_then(|s| s["agent_id"].as_str()));
    let Some(id) = agent_id else {
        if ["selection", "workspace", "workspaces", "services"]
            .iter()
            .any(|k| body.get(*k).is_some())
        {
            return Err(bad("selecting resources requires a Session Agent"));
        }
        return Ok(());
    };
    let agent = app
        .catalog
        .get_agent(owner, false, id)
        .map_err(catalog_err)?;
    let previous = previous.filter(|s| s["agent_id"] == id);
    let selection = app
        .catalog
        .prepare_selection(&agent, previous, body)
        .map_err(catalog_err)?;
    let target = body
        .as_object_mut()
        .ok_or_else(|| bad("expected Session options"))?;
    for (key, value) in selection.as_object().unwrap() {
        target.insert(key.clone(), value.clone());
    }
    Ok(())
}
fn catalog_err(s: String) -> ApiError {
    let v = s.to_lowercase();
    let code = if v.contains("forbidden") || v.contains("permission") || v.contains("authorized") {
        StatusCode::FORBIDDEN
    } else if v.contains("not found") || v.contains("not_found") {
        StatusCode::NOT_FOUND
    } else if v.contains("conflict") || v.contains("already exists") {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError(code, s)
}
fn route_json(id: &str, route: &Provider, has_secret: bool) -> Value {
    json!({
        "id":id,
        "base_url":route.base_url,
        "model":route.model,
        "images":route.images,
        "replay_reasoning":route.replay_reasoning,
        "api_key_env":route.api_key_env,
        "api_key_set":has_secret,
    })
}

fn route_input(app: &App, id: &str, body: &Value) -> RouteInput {
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        || id.is_empty()
        || id.len() > 64
    {
        return Err(bad(
            "model route id must use 1-64 lowercase letters, digits, '-' or '_'",
        ));
    }
    let existing = app.model(id)?;
    let base_url = body["base_url"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| existing.as_ref().map(|r| r.base_url.clone()))
        .ok_or_else(|| bad("base_url is required"))?;
    let model = body["model"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| existing.as_ref().map(|r| r.model.clone()))
        .ok_or_else(|| bad("model is required"))?;
    let images = body["images"]
        .as_bool()
        .unwrap_or_else(|| existing.as_ref().is_some_and(|r| r.images));
    let replay_reasoning = body["replay_reasoning"]
        .as_bool()
        .unwrap_or_else(|| existing.as_ref().is_some_and(|r| r.replay_reasoning));
    let api_key_env = if body["api_key_env"].is_null() {
        existing.as_ref().and_then(|r| r.api_key_env.clone())
    } else {
        body["api_key_env"]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let api_key = match body.get("api_key") {
        Some(Value::Null) => None,
        Some(Value::String(value)) if value.trim().is_empty() => None,
        Some(Value::String(value)) => Some(value.trim().to_owned()),
        Some(_) => return Err(bad("api_key must be a string or null")),
        None => existing.as_ref().and_then(|r| r.api_key.clone()),
    };
    if api_key.is_some() && api_key_env.is_some() {
        return Err(bad("choose api_key or api_key_env, not both"));
    }
    let mut provider = Provider {
        base_url,
        model,
        api_key_env,
        images,
        replay_reasoning,
        api_key,
    };
    provider.validate().map_err(|e| bad(e.to_string()))?;
    let stored_key = provider.api_key.take();
    Ok((provider, stored_key))
}
pub fn router(app: App) -> Router {
    Router::new()
        .route("/webui", axum::routing::get(webui::serve))
        .route("/webui/", axum::routing::get(webui::serve))
        .route("/webui/{*asset}", axum::routing::get(webui::serve))
        .fallback(handle)
        .layer(DefaultBodyLimit::max(12 * 1024 * 1024))
        .with_state(app)
}
fn bearer<'a>(app: &'a App, headers: &HeaderMap) -> Option<(&'a str, &'a Identity)> {
    let token = headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    app.cfg
        .tokens
        .get_key_value(token)
        .map(|(key, who)| (key.as_str(), who))
}
async fn handle(
    State(app): State<App>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Response, ApiError> {
    let path = uri.path();
    if path == "/health" && method == Method::GET {
        if !app.catalog.webui_ready() {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "WebUI package unavailable on this replica".into(),
            ));
        }
        return Ok(
            Json(json!({"status":"ok","event_bus":app.cfg.event_bus.name()})).into_response(),
        );
    }
    if path == oi_connect::devices::DOWNLOAD && method == Method::GET {
        return oi_connect::devices::download().await;
    }
    if path == "/api/webui/session" {
        return webui_session::handle(&app, &headers, method);
    }
    let who = if headers.contains_key("authorization") {
        bearer(&app, &headers).map(|(_, who)| who)
    } else {
        webui_session::authenticate(&app, &headers)?
    }
    .ok_or_else(|| {
        ApiError(
            StatusCode::UNAUTHORIZED,
            "bearer credential required".into(),
        )
    })?;
    let body = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice::<Value>(&bytes).map_err(|_| bad("invalid JSON body"))?
    };
    if !body.is_object() {
        return Err(bad("expected JSON object"));
    }
    let path = path
        .strip_prefix("/api/")
        .ok_or(ApiError(StatusCode::NOT_FOUND, "unknown route".into()))?;
    let decoded = path
        .trim_end_matches('/')
        .split('/')
        .map(|part| {
            let part = percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .map_err(|_| bad("invalid UTF-8 in path"))?;
            if part.contains(['/', '\\', '\0']) {
                return Err(bad("invalid path component"));
            }
            Ok(part)
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let parts = decoded
        .iter()
        .map(|part| part.as_ref())
        .collect::<Vec<&str>>();
    let q: HashMap<String, String> = serde_urlencoded::from_str(uri.query().unwrap_or(""))
        .map_err(|_| bad("invalid query parameters"))?;
    let key = headers.get("idempotency-key").and_then(|h| h.to_str().ok());
    if method == Method::GET
        && let ["runs", run, "stream"] = parts.as_slice()
    {
        return stream::open(&app, who, run, &headers, q.get("after"));
    }
    let response = route(&app, who, method.as_str(), &parts, &q, key, body).await?;
    let status =
        if method == Method::POST && matches!(parts.as_slice(), ["events", _, "deliveries"]) {
            StatusCode::ACCEPTED
        } else {
            StatusCode::OK
        };
    let mut out = (status, Json(response)).into_response();
    if matches!(
        parts.as_slice(),
        ["chat"]
            | ["connected-accounts", ..]
            | ["access-requests"]
            | ["agents", _, "access", ..]
            | ["oi", "device-invitations", ..]
            | ["agents", _, "device-apps", ..]
    ) {
        out.headers_mut()
            .insert("cache-control", "no-store".parse().unwrap());
    }
    Ok(out)
}
async fn route(
    app: &App,
    who: &Identity,
    method: &str,
    p: &[&str],
    q: &HashMap<String, String>,
    key: Option<&str>,
    mut body: Value,
) -> ApiResult {
    let o = who.owner.as_str();
    let db = &app.db;
    // Another process sharing this HOME may have changed the routes since
    // the last request; agent and Run validation read the refreshed catalog.
    app.refresh_model_routes()?;
    if let ["connected-accounts", "github", rest @ ..] = p {
        if who.source {
            return Err(deny());
        }
        if !q.is_empty() {
            return Err(bad("GitHub account operations take no query parameters"));
        }
        return github_account::handle(&app.http, who, method, rest, &body).await;
    }
    if p == ["chat"] {
        if who.source {
            return Err(deny());
        }
        if app.catalog.chat_gateway(o).is_none() {
            return if method == "GET" {
                Ok(json!({"enabled":false}))
            } else {
                Err(deny())
            };
        }
        return crate::chat::api(app, who, method, &body)
            .await
            .map_err(|err| {
                if crate::chat::is_direct_conflict(&err) {
                    return ApiError(
                        StatusCode::CONFLICT,
                        "请在 RA 的单聊中联系这位 Agent".into(),
                    );
                }
                eprintln!("Chat request: {err}");
                ApiError(
                    StatusCode::BAD_GATEWAY,
                    "Chat 请求失败，请检查权限、成员和网关状态".into(),
                )
            });
    }
    if let ["agents", agent, "device-apps", rest @ ..] = p {
        if !who.admin {
            return Err(deny());
        }
        return oi_connect::devices::apps::handle(app, who, method, agent, rest, &body).await;
    }
    if let ["oi", "device-invitations", rest @ ..] = p {
        if !who.admin {
            return Err(deny());
        }
        return oi_connect::devices::handle(app, who, method, rest, &body).await;
    }
    if let ["oi", rest @ ..] = p {
        if !who.admin {
            return Err(deny());
        }
        return oi_connect::handle(app, who, method, rest, &body).await;
    }
    if let ("POST", ["replies", id, "retry"]) = (method, p) {
        if !who.admin {
            return Err(deny());
        }
        if !body.as_object().is_some_and(|o| o.is_empty()) {
            return Err(bad("retry uses the original reply and takes no parameters"));
        }
        return Ok(db.retry_reply(o, id, key)?);
    }
    if matches!(p.first(), Some(&"dispatches") | Some(&"replies"))
        && let Some(v) = crate::dispatch::routes(app, who, method, p, body.clone(), key).await?
    {
        return Ok(v);
    }
    match (method, p) {
        ("GET", ["console", "overview"]) => Ok(db.console_overview(o)?),
        ("GET", ["agents", agent, "access"]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            Ok(db.access_rows(o, agent)?)
        }
        ("POST", ["agents", agent, "access"] | ["agents", agent, "access", _, "remove"]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            Ok(db.edit_behavior(
                o,
                agent,
                p.get(3).copied(),
                &body,
                key.ok_or_else(|| bad("behavior change requires Idempotency-Key"))?,
            )?)
        }
        (
            "POST",
            [
                "agents",
                agent,
                "access",
                rid,
                decision @ ("allow" | "deny" | "ban" | "ask"),
            ],
        ) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            let result = db.decide_access(
                o,
                agent,
                rid,
                decision,
                &body,
                key.ok_or_else(|| bad("access decision requires Idempotency-Key"))?,
            )?;
            app.ready.notify_one();
            Ok(result)
        }
        ("GET", ["access-requests"]) => {
            if !who.admin {
                return Err(deny());
            }
            if q.keys()
                .any(|k| !matches!(k.as_str(), "agent_id" | "chat_scope"))
            {
                return Err(bad("expected agent_id or chat_scope"));
            }
            Ok(db.access_requests(
                o,
                q.get("agent_id").map(String::as_str),
                q.get("chat_scope").map(String::as_str),
            )?)
        }
        ("GET", ["identity"]) => Ok(
            json!({"chat_enabled":!who.source && app.catalog.chat_gateway(o).is_some(),"owner":o,"subject":who.subject.as_deref().unwrap_or(o),"admin":who.admin,"approve":who.approve,"source":who.source}),
        ),
        ("GET", ["catalog", "packages"]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog.package_index().map_err(catalog_err)
        }
        ("GET", ["catalog", group @ ("tools" | "toolsets")]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .catalog_entries(if *group == "tools" { "tool" } else { "toolset" })
                .map_err(catalog_err)
        }
        ("POST", ["catalog", group @ ("tools" | "toolsets")])
        | ("PATCH", ["catalog", group @ ("tools" | "toolsets"), _]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .write_home_entry(
                    if *group == "tools" { "tool" } else { "toolset" },
                    p.get(2).copied(),
                    &body,
                )
                .map_err(catalog_err)
        }
        ("GET", ["sessions", session, "notes"]) => {
            db.get(o, "session", session)?;
            let limit = numeric_query(q, "limit")?.unwrap_or(30).min(200);
            let page = app
                .notes
                .search(
                    session,
                    q.get("keyword").map(String::as_str),
                    q.get("cursor").map(String::as_str),
                    limit,
                )
                .map_err(note_error)?;
            Ok(json!(page))
        }
        ("GET", ["sessions", session, "notes", id]) => {
            db.get(o, "session", session)?;
            let note = app
                .notes
                .read(
                    session,
                    &format!("note:{session}:{id}"),
                    numeric_query(q, "start_line")?,
                    numeric_query(q, "end_line")?,
                    usize::MAX,
                )
                .map_err(note_error)?;
            Ok(json!(note))
        }
        ("GET", ["openapi.json"]) => Ok(openapi::document(
            app.catalog
                .plugin_routes(o, who.admin)
                .map_err(catalog_err)?,
            who,
        )),
        ("GET", ["plugins", instance, "subscriptions", sub, "events", event]) => {
            db.get(o, "event", event)?;
            let group = crate::bus::subscription_group(o, instance, sub);
            Ok(db
                .subscription_result(&group, event)?
                .unwrap_or(Value::Null))
        }
        ("GET", ["models"]) => Ok(json!(
            app.model_ids()?
                .into_iter()
                .filter_map(|id| {
                    app.model(&id).ok().flatten().map(|route| {
                        json!({
                            "id":id,"model":route.model,"images":route.images,
                            "replay_reasoning":route.route().requires_reasoning()
                        })
                    })
                })
                .collect::<Vec<_>>()
        )),
        ("GET", ["model-routes"]) => {
            if !who.admin {
                return Err(deny());
            }
            Ok(json!(
                app.db
                    .list_model_routes()
                    .map_err(StoreError::from)?
                    .into_iter()
                    .map(|(id, route, secret)| route_json(&id, &route, secret))
                    .collect::<Vec<_>>()
            ))
        }
        ("POST", ["model-routes"]) => {
            if !who.admin {
                return Err(deny());
            }
            let id = body["id"].as_str().unwrap_or_default();
            let (route, api_key) = route_input(app, id, &body)?;
            app.db
                .save_model_route(id, &route, api_key.as_deref())
                .map_err(StoreError::from)?;
            app.refresh_model_routes()?;
            let saved = app
                .model(id)?
                .ok_or_else(|| bad("model route was not saved"))?;
            Ok(route_json(id, &saved, saved.api_key.is_some()))
        }
        ("PATCH", ["model-routes", id]) => {
            if !who.admin {
                return Err(deny());
            }
            let (route, api_key) = route_input(app, id, &body)?;
            app.db
                .save_model_route(id, &route, api_key.as_deref())
                .map_err(StoreError::from)?;
            app.refresh_model_routes()?;
            let saved = app
                .model(id)?
                .ok_or_else(|| bad("model route was not saved"))?;
            Ok(route_json(id, &saved, saved.api_key.is_some()))
        }
        ("DELETE", ["model-routes", id]) => {
            if !who.admin {
                return Err(deny());
            }
            if app.cfg.default_model.as_deref() == Some(id) {
                return Err(bad("the default model route cannot be removed"));
            }
            app.db.delete_model_route(id).map_err(StoreError::from)?;
            app.refresh_model_routes()?;
            Ok(json!({"id":id,"deleted":true}))
        }
        ("GET", ["agent-templates"] | ["templates"]) => {
            app.catalog.templates_for(o, who.admin).map_err(catalog_err)
        }
        ("POST", ["attachments"]) => {
            crate::attachments::put(&app.cfg.home, o, &body).map_err(|e| bad(e.to_string()))
        }
        ("GET", ["attachments", id, "content"]) => crate::attachments::read(&app.cfg.home, o, id)
            .map_err(|_| ApiError(StatusCode::NOT_FOUND, "attachment not accessible".into())),
        ("DELETE", ["attachments", id]) => {
            crate::attachments::remove(&app.cfg.home, o, id)
                .map_err(|_| ApiError(StatusCode::NOT_FOUND, "attachment not accessible".into()))?;
            Ok(json!({"id":id,"deleted":true}))
        }
        ("GET", ["management-candidates"]) => {
            let action = q.get("action").ok_or_else(|| bad("missing action"))?;
            if !matches!(
                action.as_str(),
                "inspect" | "access" | "preview" | "apply" | "dispatch" | "track" | "control"
            ) {
                return Err(bad("unknown remote-agent action"));
            }
            let resource = q.get("resource").map(String::as_str);
            let operation = q.get("operation").map(String::as_str);
            let target = q
                .get("agent_id")
                .or_else(|| q.get("instance_id"))
                .map(String::as_str);
            let field = q.get("field").map(String::as_str);
            let mut matches = vec![];
            for a in app
                .catalog
                .list_agents(o, false)
                .map_err(catalog_err)?
                .as_array()
                .unwrap()
            {
                let id = a["id"].as_str().unwrap();
                let local = if target == Some(id) && resource == Some("agent") {
                    action == "inspect"
                        || matches!(action.as_str(), "preview" | "apply")
                            && matches!(operation, Some("update" | "restore"))
                            && app
                                .catalog
                                .can_edit_self(a, field, action)
                                .map_err(catalog_err)?
                } else {
                    app.catalog
                        .elevated(a, &format!("remote_agent.{action}"))
                        .map_err(catalog_err)?
                };
                let allowed = if local {
                    app.catalog.tools(o, false, id).ok().is_some_and(|tools| {
                        tools.as_array().is_some_and(|rows| {
                            rows.iter().any(|tool| {
                                tool["source"] == "builtin"
                                    && tool["id"] == format!("remote_agent.{action}")
                            })
                        })
                    })
                } else {
                    app.catalog
                        .preview_selection(a, None, &json!({}))
                        .ok()
                        .is_some_and(|tools| {
                            tools.as_array().is_some_and(|rows| {
                                rows.iter().any(|tool| {
                                    tool["source"] == "oi"
                                        && db.can_manage(
                                            o, id, action, resource, operation, target, field, tool,
                                        )
                                })
                            })
                        })
                };
                if allowed {
                    matches.push(json!({"id":id,"name":a["name"]}));
                }
            }
            Ok(json!(matches))
        }
        ("GET", ["agents"]) => app.catalog.list_agents(o, who.admin).map_err(catalog_err),
        ("POST", ["agents"]) => app
            .catalog
            .create_agent(o, who.admin, body)
            .map_err(catalog_err),
        ("GET", ["agents", id]) => app
            .catalog
            .agent_details(o, who.admin, id)
            .map_err(catalog_err),
        ("POST", ["agents", id, "interpret"]) => interpret::run(app, who, id, body).await,
        ("POST", ["agents", id, "docs"]) => crate::engine::oi_docs::browse(app, o, id, body)
            .await
            .map_err(catalog_err),
        ("DELETE", ["agents", id]) => app
            .catalog
            .delete_agent(o, who.admin, id, &body)
            .map_err(catalog_err),
        ("PATCH", ["agents", id]) => app
            .catalog
            .patch_agent(o, who.admin, id, body)
            .map_err(catalog_err),
        ("GET", ["agents", id, "tool-options"]) => app
            .catalog
            .tool_options(o, who.admin, id)
            .map_err(catalog_err),
        ("GET", ["agents", id, "tools"]) => {
            if !q.is_empty() {
                return Err(bad(
                    "use POST tools/preview with selection to preview a Session",
                ));
            }
            app.catalog.tools(o, who.admin, id).map_err(catalog_err)
        }
        ("GET", ["agents", id, "workspaces"]) => app
            .catalog
            .workspaces_for(o, who.admin, id, q.get("all").is_some_and(|s| s == "true"))
            .map_err(catalog_err),
        ("GET", ["agents", id, "capabilities"]) => app
            .catalog
            .capabilities_for(o, who.admin, id, q.get("all").is_some_and(|s| s == "true"))
            .map_err(catalog_err),
        ("POST", ["agents", id, "tools", "preview"]) => {
            let agent = app
                .catalog
                .get_agent(o, who.admin, id)
                .map_err(catalog_err)?;
            let previous = if let Some(sid) = body.get("session_id") {
                let session = db.get(
                    o,
                    "session",
                    sid.as_str().ok_or_else(|| bad("invalid Session ID"))?,
                )?;
                if session["agent_id"] != *id {
                    return Err(deny());
                }
                Some(session)
            } else {
                None
            };
            app.catalog
                .preview_selection(&agent, previous.as_ref(), &body)
                .map_err(catalog_err)
        }
        ("GET", ["workspace-managers"]) => {
            if !who.admin {
                return Err(deny());
            }
            app.catalog
                .workspace_managers(o, &db.list(o, "session", None)?)
                .map_err(catalog_err)
        }
        ("POST", ["workspace-managers", instance, instance_ref, action]) => {
            if !who.admin {
                return Err(deny());
            }
            let mut result = app
                .catalog
                .manager_action(o, instance, instance_ref, action, body, key)
                .await
                .map_err(catalog_err)?;
            if *action == "list_workspaces" {
                // Stopped projects have no execution instance. The Host still
                // lists them, and deletion must show affected local Sessions.
                crate::catalog::Catalog::link_sessions(
                    instance,
                    &mut result,
                    &db.list(o, "session", None)?,
                );
            }
            Ok(result)
        }
        ("POST", ["sessions"]) => {
            if ["parent_session_id", "cut_seq", "prefix_hash", "branch_at"]
                .iter()
                .any(|key| body.get(key).is_some())
            {
                return Err(bad("Session ancestry is assigned by the host"));
            }
            let explicit = body.get("selection").is_some();
            prepare_choices(app, o, None, &mut body)?;
            if explicit {
                body["_selection_version"] = json!("explicit");
            }
            Ok(crate::store::native::session_doc(
                &db.create_session(o, body)?,
            ))
        }
        ("PATCH", ["sessions", sid]) => {
            let session = db.get(o, "session", sid)?;
            if !body.as_object().is_some_and(|b| {
                !b.is_empty()
                    && b.keys()
                        .all(|k| matches!(k.as_str(), "selection" | "title" | "expected_revision"))
            }) {
                return Err(bad("Session PATCH expects title or selection"));
            }
            if body.get("selection").is_some() && !body["expected_revision"].is_string() {
                return Err(bad("Session selection requires expected_revision"));
            }
            // A title-only edit must not pin the inherited Chat selection.
            if body.get("selection").is_some() {
                prepare_choices(app, o, Some(&session), &mut body)?;
            }
            Ok(crate::store::native::session_doc(
                &db.select_resources(o, sid, &session, &body)?,
            ))
        }
        ("GET", ["context", "joins", jid]) if !who.source || who.admin => {
            Ok(db.context_join(o, jid)?)
        }
        ("POST", ["context", "joins", jid, "release"]) if !who.source || who.admin => {
            let result = db.release_join(o, jid, &body, app.cfg.max_rounds)?;
            app.ready.notify_one();
            Ok(result)
        }
        ("GET", ["agents", agent, "usage"]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            if let Some(ids) = q.get("run_ids") {
                if q.len() != 1 {
                    return Err(bad("run_ids cannot be combined with other usage scopes"));
                }
                return Ok(db.feed_usage(o, agent, &ids.split(',').collect::<Vec<_>>())?);
            }
            if q.keys()
                .any(|k| !matches!(k.as_str(), "matter_id" | "from_ms" | "to_ms"))
            {
                return Err(bad("unexpected usage parameter"));
            }
            let millis = |key: &str| {
                q.get(key)
                    .map(|v| v.parse::<i64>().map_err(|_| bad(format!("invalid {key}"))))
                    .transpose()
            };
            Ok(db.agent_usage(
                o,
                agent,
                q.get("matter_id").map(String::as_str),
                millis("from_ms")?,
                millis("to_ms")?,
            )?)
        }
        ("GET", ["agents", agent, "event-sources"]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            let actor = app
                .catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            let mut opts =
                json!({"limit":q.get("limit").and_then(|s|s.parse::<u64>().ok()).unwrap_or(100)});
            for k in ["cursor", "query", "connection"] {
                if let Some(value) = q.get(k) {
                    opts[k] = json!(value)
                }
            }
            app.catalog
                .event_sources(&actor, &opts)
                .await
                .map_err(catalog_err)
        }
        ("POST" | "GET", ["agents", agent, "initiative"]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            Ok(db.initiative(o, agent, (method == "POST").then_some(&body))?)
        }
        ("GET", ["direct-inbox"]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            // A delegated user may share a catalog with the principal, but
            // has their own Chat identity. Never mix in the principal's DMs.
            if who.subject.as_deref().is_some_and(|subject| subject != o) {
                return Ok(json!({"items":[]}));
            }
            Ok(db.direct_inbox(o)?)
        }
        ("POST", ["agents", agent, "work", "read"]) => {
            if who.source && !who.admin
                || who.subject.as_deref().is_some_and(|subject| subject != o)
            {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            let id = body["message_id"]
                .as_str()
                .ok_or_else(|| bad("message_id required"))?;
            Ok(db.read_direct_messages(o, agent, id)?)
        }
        ("POST" | "GET", ["agents", agent, "work"]) => {
            if who.source && !who.admin
                || who.subject.as_deref().is_some_and(|subject| subject != o)
            {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            if method == "GET" {
                return Ok(db.work_page(
                    o,
                    agent,
                    q.get("matter_id").map(String::as_str),
                    q.get("summary").is_some_and(|v| v == "1"),
                    q.get("before").map(String::as_str),
                )?);
            }
            let result = db.post_work(
                o,
                agent,
                &body,
                key.ok_or_else(|| bad("work requires Idempotency-Key"))?,
                app.cfg.max_rounds,
            )?;
            app.ready.notify_one();
            Ok(result)
        }
        ("POST" | "GET", ["agents", agent, "matters", rest @ ..]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            app.catalog
                .get_agent(o, false, agent)
                .map_err(catalog_err)?;
            match (method, rest) {
                ("POST", []) => Ok(db.bind_matter(o, agent, &body)?),
                ("POST", ["promote"]) => Ok(db.promote_context(o, agent, &body)?),
                ("GET", []) => Ok(db.matters(o, agent, None)?),
                ("GET", [mid]) => Ok(db.matters(o, agent, Some(mid))?),
                ("GET", [mid, "watches"]) => Ok(db.watches(o, agent, mid)?),
                ("POST", [mid, "watches", wid]) => Ok(db.control_watch(
                    o,
                    agent,
                    mid,
                    wid,
                    body["operation"]
                        .as_str()
                        .ok_or_else(|| bad("operation required"))?,
                    body["expected_revision"]
                        .as_i64()
                        .ok_or_else(|| bad("expected_revision required"))?,
                )?),
                ("POST", [mid, "handoff"]) => Ok(db.handoff_matter(o, agent, mid, &body)?),
                ("POST", [mid, "status"]) => {
                    let result = db.set_matter_status(
                        o,
                        agent,
                        mid,
                        body["status"]
                            .as_str()
                            .ok_or_else(|| bad("status required"))?,
                        body["expected_revision"]
                            .as_i64()
                            .ok_or_else(|| bad("expected_revision required"))?,
                    )?;
                    app.ready.notify_one();
                    Ok(result)
                }
                ("POST", [mid, "model"]) => Ok(db.set_matter_model(o, agent, mid, &body)?),
                ("POST", [mid, "inbox"]) => {
                    let result = db.post_matter_input(o, agent, mid, &body, app.cfg.max_rounds)?;
                    app.ready.notify_one();
                    Ok(result)
                }
                ("GET", [mid, "inbox"]) => Ok(db.matter_receipt(
                    o,
                    agent,
                    mid,
                    q.get("event_id").ok_or_else(|| bad("missing event_id"))?,
                )?),
                _ => Err(bad("unknown Matter operation")),
            }
        }
        ("POST" | "GET", ["sessions", sid, "wakeups"]) => {
            if who.source && !who.admin {
                return Err(deny());
            }
            if method == "GET" {
                let name = q.get("key").ok_or_else(|| bad("missing wakeup key"))?;
                Ok(db.wakeup(o, sid, name)?)
            } else {
                Ok(db.set_wakeup(o, sid, &body)?)
            }
        }
        ("POST", ["sessions", sid, "control"]) => {
            let key = key.ok_or_else(|| bad("session control requires Idempotency-Key"))?;
            let result = db.control_session(o, sid, &body, key, app.cfg.max_rounds)?;
            app.ready.notify_one();
            Ok(result)
        }
        ("POST", ["events"]) => {
            if body.get("host_observation_gate").is_some() || body.get("host_turn_scope").is_some()
            {
                if who.source {
                    return Err(deny());
                }
                if body
                    .get("host_observation_gate")
                    .is_some_and(|gate| gate != true)
                    || !body["type"].as_str().is_some_and(|t| t.starts_with("one."))
                    || !body["host_context"]["data"].is_object()
                    || body.get("source").is_some_and(|s| s != "user")
                {
                    return Err(bad("host controls require an owner-provided host snapshot"));
                }
                body["source"] = json!("user");
            }
            if body.get("type").and_then(Value::as_str).is_some_and(|t| {
                matches!(
                    t,
                    "agent.system_prompt_updated"
                        | "agent.revision_applied"
                        | "external.operation_finished"
                ) || matches!(t, "context.task" | "context.joined")
                    || t.split('.').next().is_some_and(|s| {
                        matches!(
                            s,
                            "run" | "tool" | "model" | "delivery" | "goal" | "approval" | "wakeup"
                        )
                    })
            }) || body["source"] == "loom"
            {
                return Err(bad("reserved internal event"));
            }
            if !who.source && !who.admin {
                if body["source"].as_str().is_some_and(|s| s != "user") {
                    return Err(deny());
                }
                body["source"] = json!("user");
            }
            if who.source
                && let Some(id) = who.source_id.as_deref()
            {
                if body["source"].as_str().is_some_and(|name| name != id) {
                    return Err(deny());
                }
                body["source"] = json!(id);
            }
            // Server-stamped, derived from credentials, never from rendered message text.
            body.as_object_mut().unwrap().remove("_trusted_origin");
            body.as_object_mut().unwrap().remove("_behavior_input");
            if !who.source
                && body["source"].as_str().is_none_or(|v| v == "user")
                && body["type"]
                    .as_str()
                    .is_none_or(|v| matches!(v, "message" | "user.message" | "one.message"))
                && body["host_context"].is_null()
                && body["source_session_id"].is_null()
            {
                body["_behavior_input"] = json!(true);
            }
            if let Some(source) = body["source"].as_str()
                && !matches!(source, "" | "user" | "loom" | "chat")
                && (who.admin || (who.source && who.source_id.as_deref() == Some(source)))
                && body["metadata"]["conversation_id"]
                    .as_str()
                    .is_some_and(|id| !id.trim().is_empty())
            {
                body["_trusted_origin"] = json!(source);
            }
            Ok(db.post_event(o, body, key)?)
        }
        ("POST", ["events", eid, "deliveries"]) => {
            body.as_object_mut().unwrap().remove("agent_snapshot");
            let session = body["target"]["session_id"]
                .as_str()
                .map(|s| db.get(o, "session", s))
                .transpose()?;
            let target = body["target"]["agent_id"]
                .as_str()
                .or_else(|| session.as_ref()?.get("agent_id")?.as_str())
                .or(body["agent_id"].as_str());
            if let Some(id) = target {
                let mut agent = app.catalog.get_agent(o, false, id).map_err(catalog_err)?;
                if body["action"] == "start_run" {
                    agent["_max_rounds"] = json!(app.cfg.max_rounds);
                    body["agent_snapshot"] = agent;
                }
            }
            if !body["goal"].is_null()
                && body["goal"]["objective"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .is_none()
            {
                return Err(bad("goal requires an objective"));
            }
            if let Some(url) = body["delivery_contract"]["target"].as_str()
                && !app.cfg.notification_targets.iter().any(|t| t == url)
            {
                return Err(deny());
            }
            let result = if body["action"] == "route" {
                if who.source && !who.admin {
                    return Err(deny());
                }
                db.route_event(o, eid, &body, app.cfg.max_rounds)?
            } else {
                db.deliver(o, eid, body, key)?
            };
            app.ready.notify_one();
            Ok(result)
        }
        ("GET", ["events"] | ["runs"] | ["sessions"]) => {
            let mut v = match (p[0], q.get("system_prompt_event_id")) {
                ("sessions", _) if q.get("include").is_some_and(|value| value == "preview") => {
                    db.sessions_with_previews(o, q.get("agent_id").map(String::as_str))?
                }
                ("runs", Some(id)) => db.runs_for_prompt(o, id)?,
                _ => db.list(o, p[0], None)?,
            };
            if let Some(items) = v.as_array_mut() {
                items.retain(|i| {
                    ["type", "source", "run_id", "session_id", "agent_id"]
                        .iter()
                        .all(|k| {
                            q.get(*k)
                                .is_none_or(|expected| i[*k].as_str() == Some(expected.as_str()))
                        })
                });
            }
            Ok(v)
        }
        (
            "GET",
            ["events", id]
            | ["runs", id]
            | ["sessions", id]
            | ["model-calls", id]
            | ["tool-calls", id]
            | ["event-deliveries", id],
        ) => {
            let mut item = db.get(o, p[0], id)?;
            if p[0] == "sessions" {
                item = crate::store::native::session_doc(&item);
                item["version"] = json!(db.history(o, id)?.as_array().map(Vec::len));
            }
            Ok(item)
        }
        ("POST", ["runs", r, "host-observation"]) => {
            if who.source {
                return Err(deny());
            }
            Ok(db.publish_observation(o, r, &body)?)
        }
        ("GET", ["runs", r, "usage"]) => Ok(db.run_usage(o, r)?),
        ("GET", ["sessions", s, "usage"]) => {
            let session = db.get(o, "session", s)?;
            let agent = session["agent_id"]
                .as_str()
                .and_then(|id| app.catalog.get_agent(o, who.admin, id).ok())
                .unwrap_or(Value::Null);
            Ok(db.session_usage(o, &session, &agent)?)
        }
        ("GET", ["sessions", s, "runs"]) => {
            db.get(o, "session", s)?;
            Ok(db.list(o, "run", Some(s))?)
        }
        ("GET", ["sessions", s, "operation-state"]) => Ok(db.operation_state(o, s)?),
        ("GET", ["sessions", s, "context", "items"]) => Ok(db.history(o, s)?),
        ("POST", ["sessions", s, "branches"]) => {
            let source = db.get(o, "session", s)?;
            let explicit =
                body.get("selection").is_some() || source.get("_selection_version").is_some();
            prepare_choices(app, o, Some(&source), &mut body)?;
            if explicit {
                body["_selection_version"] = json!("explicit");
            }
            let at = body["at"]
                .as_u64()
                .or_else(|| body["at"].as_str()?.parse().ok())
                .ok_or_else(|| bad("at must be a history cursor"))?;
            Ok(db.branch(o, s, at as usize, body)?)
        }
        ("POST", ["sessions", s, "context", "previews"]) => {
            db.ensure_independent_session(o, s)?;
            let session = db.get(o, "session", s)?;
            crate::engine::preview(
                app,
                o,
                s,
                session["agent_id"]
                    .as_str()
                    .ok_or_else(|| bad("session has no agent"))?,
            )
            .map_err(|e| bad(e.to_string()))
        }
        ("GET", ["runs", r, kind @ ("model-calls" | "tool-calls")]) => {
            db.get(o, "run", r)?;
            let mut entries = db.list(o, kind, Some(r))?;
            if *kind == "model-calls"
                && let Some(id) = q.get("system_prompt_event_id")
                && let Some(items) = entries.as_array_mut()
            {
                items.retain(|call| call["system_prompt_event_id"].as_str() == Some(id.as_str()));
            }
            Ok(entries)
        }
        ("GET", ["runs", r, "steps"]) => Ok(db.run_steps(o, r)?),
        ("GET", ["runs", r, "tools"]) => {
            let run = db.get(o, "run", r)?;
            let first = db.run_tool_directory(o, r)?;
            if run["context_branch"].is_object()
                || (first.is_some() && !run["refresh_base_call_id"].is_string())
            {
                return Ok(json!(first.unwrap_or_default()));
            }
            let (mut tools, _) = app
                .catalog
                .run_tools(o, false, run["agent_id"].as_str().unwrap_or(""), &run)
                .map_err(catalog_err)?;
            if let (Some(first), Some(list)) = (first, tools.as_array_mut()) {
                list.retain(|t| t["source"] == "oi");
                list.extend(first.into_iter().filter(|t| t["source"] != "oi"));
            }
            Ok(tools)
        }
        ("GET", ["events", e, "deliveries"]) => {
            db.get(o, "event", e)?;
            Ok(db.list(o, "delivery", Some(e))?)
        }
        ("POST", ["tool-calls", cid, "results"]) => {
            if !who.source {
                return Err(deny());
            }
            let key = key.ok_or_else(|| bad("tool receipt requires Idempotency-Key"))?;
            let call = db.get(o, "tool_call", cid)?;
            let bound_source = call["directory"]
                .as_array()
                .and_then(|items| items.iter().find(|t| t["id"] == call["tool_id"]))
                .and_then(|tool| tool["receipt_source"].as_str());
            if bound_source != who.source_id.as_deref() {
                return Err(deny());
            }
            let tool = call["directory"]
                .as_array()
                .and_then(|a| a.iter().find(|t| t["id"] == call["tool_id"]));
            let dispatched = call["external_dispatch"].is_object()
                && tool.is_some_and(|t| t["source"] == "mcp" || t["effectful"] == true);
            if !dispatched
                && call["job_id"].is_null()
                && call.get("receipt_event_id").is_none()
                && !matches!(
                    call["status"].as_str(),
                    Some("accepted" | "progress" | "running")
                )
            {
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    "tool has no external receipt pending".into(),
                ));
            }
            if call["job_id"]
                .as_str()
                .zip(body["job_id"].as_str())
                .is_some_and(|(a, b)| a != b)
            {
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    "receipt refers to another job".into(),
                ));
            }
            if matches!(
                call["status"].as_str(),
                Some("awaiting_approval" | "pending_approval" | "awaiting_input")
            ) {
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    "call is awaiting approval or user input".into(),
                ));
            }
            let terminal = matches!(
                body["status"].as_str().unwrap_or("completed"),
                "completed" | "success" | "succeeded" | "final" | "failed" | "error" | "cancelled"
            );
            let result_key = if body.get("result").is_some() {
                "result"
            } else {
                "output"
            };
            if terminal && let Some(result) = body.get_mut(result_key) {
                *result = crate::engine::store_parts(app, &call, result.take())
                    .map_err(|e| bad(e.to_string()))?;
            }
            let v = db.receive_tool_result(o, cid, body, key)?;
            app.ready.notify_one();
            Ok(v)
        }
        ("POST", ["tool-calls", cid, "approval"]) => {
            let call = db.get(o, "tool_call", cid)?;
            let needs_admin = call["tool_id"] == "remote_agent.access"
                || call["access_review"].is_object()
                || call["install_review"]["needs_admin"] == true;
            if (needs_admin && !who.admin) || (!needs_admin && !who.approve) {
                return Err(deny());
            }
            let allow = body["allow"]
                .as_bool()
                .ok_or_else(|| bad("allow must be boolean"))?;
            let reason = body
                .get("reason")
                .map(|v| v.as_str().ok_or_else(|| bad("reason must be a string")))
                .transpose()?
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(text) = reason {
                if allow {
                    return Err(bad("reason is for denials only"));
                }
                if text.chars().count() > 240
                    || text
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                {
                    return Err(bad("reason must be one line of at most 240 characters"));
                }
            }
            let v = db.decide_approval(
                o,
                cid,
                o,
                allow,
                reason,
                &body["arguments"],
                key.ok_or_else(|| bad("approval requires Idempotency-Key"))?,
            )?;
            app.ready.notify_one();
            Ok(v)
        }
        ("GET", ["tool-calls", cid, "results", part, "content"]) => {
            let index = part
                .parse::<usize>()
                .map_err(|_| bad("invalid result part"))?;
            let call = db.get(o, "tool_call", cid)?;
            let data = &call["result"];
            let data = if let Some(blocks) = data["content"].as_array() {
                blocks.get(index)
            } else if index == 0 {
                Some(data)
            } else {
                None
            }
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "unknown result part".into()))?;
            if let Some(reference) = data["note_ref"].as_str() {
                let read = app
                    .notes
                    .read(
                        call["session_id"].as_str().unwrap_or(""),
                        reference,
                        None,
                        None,
                        usize::MAX,
                    )
                    .map_err(|e| bad(e.to_string()))?;
                return Ok(json!(read));
            }
            Ok(data.clone())
        }
        ("POST", ["sessions", s, "suggestions"]) => suggestion(app, who, s, &body).await,
        _ => app
            .catalog
            .manage(o, who.admin, method, &format!("/api/{}", p.join("/")), body)
            .await
            .map_err(catalog_err),
    }
}
fn numeric_query(q: &HashMap<String, String>, name: &str) -> Result<Option<usize>, ApiError> {
    q.get(name)
        .map(|value| {
            value
                .parse::<usize>()
                .map_err(|_| bad(format!("invalid {name}")))
        })
        .transpose()
}

fn note_error(error: std::io::Error) -> ApiError {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => ApiError(StatusCode::NOT_FOUND, "note not found".into()),
        ErrorKind::PermissionDenied => deny(),
        ErrorKind::InvalidInput => bad(error.to_string()),
        _ => ApiError(StatusCode::INTERNAL_SERVER_ERROR, "cannot read note".into()),
    }
}

// Automatic suggestions run on every eligible turn. Keep only recent dialogue
// text, including the beginning and conclusion of a long answer.
fn recent_suggestion_text(item: &Value) -> Option<Value> {
    let role = item["role"].as_str()?;
    if !matches!(role, "user" | "assistant") {
        return None;
    }
    let content = &item["content"];
    let text = content
        .as_str()
        .or_else(|| {
            content
                .as_array()?
                .iter()
                .find(|part| part["type"] == "text")?["text"]
                .as_str()
        })?
        .trim();
    if text.is_empty() {
        return None;
    }
    let clipped;
    let text = if text.chars().nth(1024).is_some() {
        let end = text.char_indices().rev().nth(510)?.0;
        clipped = format!(
            "{}…{}",
            text.chars().take(512).collect::<String>(),
            &text[end..]
        );
        &clipped
    } else {
        text
    };
    Some(json!({"role":role,"content":text}))
}

async fn suggestion(app: &App, who: &Identity, s: &str, body: &Value) -> ApiResult {
    let owner = who.owner.as_str();
    app.db.ensure_independent_session(owner, s)?;
    let subject = who.subject.as_deref().unwrap_or(owner);
    let history = app.db.history(owner, s)?;
    let items = history
        .as_array()
        .ok_or_else(|| bad("invalid session history"))?;
    let version = items.len();
    let empty = json!({"based_on_version":version,"suggestion":null});
    if body["expected_version"] != json!(version)
        || !items.last().is_some_and(|m| {
            m["role"] == "assistant"
                && !body["after_reply_id"].is_null()
                && m["run_id"] == body["after_reply_id"]
        })
    {
        return Ok(empty);
    }
    let Ok(Some(plugin)) = app.catalog.suggestion_prompt() else {
        return Ok(empty);
    };
    let Ok(access) = app.catalog.suggestion_access(owner, subject) else {
        return Ok(empty);
    };
    if access["enabled"] != true {
        return Ok(empty);
    }
    let Ok(_slot) = app.suggestion_slots.try_acquire() else {
        return Ok(empty);
    };
    let model = match app.cfg.default_model.as_deref() {
        Some(name) => app.model(name)?,
        None => None,
    };
    let Some(model) = model else {
        return Ok(empty);
    };
    let Some(prompt) = plugin["prompt"].as_str().filter(|p| !p.trim().is_empty()) else {
        return Ok(empty);
    };
    let automatic = body["automatic"] == true;
    let Some(sample_id) = app.db.start_suggestion_usage(
        owner,
        s,
        subject,
        access["max_samples_per_minute"].as_u64().unwrap_or(0),
        if automatic {
            body["after_reply_id"].as_str()
        } else {
            None
        },
    )?
    else {
        return Ok(empty);
    };
    let visible = items.iter().filter(|m| {
        (m["event"]["visibility"] != "agent" || access["read_private"] == true)
            && m["role"] != "tool"
    });
    let messages = if automatic {
        let mut recent: Vec<_> = visible
            .rev()
            .filter_map(recent_suggestion_text)
            .take(6)
            .collect();
        recent.reverse();
        recent
    } else {
        crate::engine::chat_history(&Value::Array(visible.cloned().collect()))
    };
    let route = model.route();
    let timeout =
        std::time::Duration::from_millis(access["timeout_ms"].as_u64().unwrap_or(15000).min(60000));
    let sample = tokio::time::timeout(
        timeout,
        context::suggest(
            &app.http,
            &route,
            &messages,
            prompt,
            json!({"owner":owner,"session":s,"call":sample_id,"number":0,"kind":"suggestion"}),
        ),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .flatten();
    let (guess, usage, timing) = match sample {
        Some(sample) => (sample.text, sample.usage, json!(sample.timing)),
        None => (None, Value::Null, Value::Null),
    };
    app.db
        .finish_suggestion_usage(owner, &sample_id, usage, timing)?;
    let fresh = app
        .db
        .history(owner, s)?
        .as_array()
        .is_some_and(|a| a.len() == version)
        && app
            .catalog
            .suggestion_prompt()
            .ok()
            .flatten()
            .is_some_and(|p| p["revision"] == plugin["revision"])
        && app.catalog.suggestion_access(owner, subject).ok().as_ref() == Some(&access);
    Ok(json!({"based_on_version":version,"suggestion":guess.filter(|_|fresh)}))
}
