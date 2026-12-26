//! Personal GitHub sign-in is a WebUI operation. The model and OI discovery
//! never receive this control-plane credential or the device authorization.
use super::oi_connect::{origin, secure_token_transport};
use super::{ApiError, ApiResult, Identity, StatusCode, bad};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, env, time::Duration};

const DEVICE_URL: &str = "https://github.com/login/device";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    owner: String,
    subject: Option<String>,
    base_url: String,
    token_env: String,
}

fn config_error() -> ApiError {
    ApiError(
        StatusCode::SERVICE_UNAVAILABLE,
        "此账户的 GitHub 登录配置不可用。".into(),
    )
}

fn unavailable() -> ApiError {
    ApiError(
        StatusCode::BAD_GATEWAY,
        "GitHub 登录服务暂时不可用，请稍后刷新。".into(),
    )
}

// An administrator gets only their own connection, even inside a shared owner.
fn account(
    raw: &str,
    who: &Identity,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<(Url, String)>, ApiError> {
    let accounts: Vec<Account> = serde_json::from_str(raw).map_err(|_| config_error())?;
    let mut identities = HashSet::new();
    let mut tokens = HashSet::new();
    let mut result = None;
    for a in &accounts {
        let subject = a.subject.as_ref().unwrap_or(&a.owner);
        if a.owner.is_empty()
            || subject.is_empty()
            || a.token_env.is_empty()
            || !a
                .token_env
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            || !identities.insert((&a.owner, subject))
        {
            return Err(config_error());
        }
        let token = lookup(&a.token_env).filter(|s| !s.trim().is_empty());
        if a.owner == who.owner && subject == who.subject.as_ref().unwrap_or(&who.owner) {
            let url = origin(&a.base_url).map_err(|_| config_error())?;
            if !secure_token_transport(&url) {
                return Err(config_error());
            }
            result = Some((url, token.clone().ok_or_else(config_error)?));
        }
        if let Some(token) = token
            && !tokens.insert(token)
        {
            return Err(config_error());
        }
    }
    Ok(result)
}

fn operation(method: &str, rest: &[&str], body: &Value) -> Result<&'static str, ApiError> {
    let empty = body.as_object().is_some_and(|o| o.is_empty());
    match (method, rest) {
        ("GET", []) if empty => Ok("status"),
        ("POST", ["logout"]) if empty => Ok("logout"),
        ("POST", ["poll"]) if empty => Ok("poll"),
        ("POST", ["login"])
            if body == &json!({"method":"device"})
                || body == &json!({"method":"gh_cli","confirm":true}) =>
        {
            Ok("login")
        }
        _ => Err(bad("无效的 GitHub 账号操作或参数。")),
    }
}

fn broker_error(data: &Value) -> ApiError {
    let (status, message) = match data["code"].as_str() {
        Some("LOGIN_EXPIRED") => (StatusCode::GONE, "验证码已过期，请重新登录。"),
        Some("LOGIN_DENIED") => (StatusCode::GONE, "GitHub 授权已取消。"),
        Some("RATE_LIMITED") => (StatusCode::TOO_MANY_REQUESTS, "请求过于频繁，请稍后刷新。"),
        Some("AUTH_REQUIRED" | "ACCESS_DENIED") => (
            StatusCode::FORBIDDEN,
            "此账户无法使用该登录方式，请检查授权。",
        ),
        _ => return unavailable(),
    };
    ApiError(status, message.into())
}

fn login_name(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

// Never forward an arbitrary broker response, authorization URL or error text.
fn project(data: &Value, action: &str) -> ApiResult {
    if data["mode"] == "installation" {
        return Err(config_error());
    }
    if data["pending"] == true || (action == "login" && data.get("user_code").is_some()) {
        let interval = data["interval"]
            .as_u64()
            .filter(|v| (1..=900).contains(v))
            .ok_or_else(unavailable)?;
        if action == "poll" {
            return Ok(json!({"pending":true,"interval":interval}));
        }
        let user_code = data["user_code"]
            .as_str()
            .filter(|s| {
                (4..=32).contains(&s.len())
                    && s.bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
            })
            .ok_or_else(unavailable)?;
        let expires_in = data["expires_in"]
            .as_u64()
            .filter(|v| (1..=3600).contains(v))
            .ok_or_else(unavailable)?;
        if data["verification_uri"] != DEVICE_URL {
            return Err(unavailable());
        }
        return Ok(
            json!({"configured":true,"pending":true,"interval":interval,"expires_in":expires_in,
            "user_code":user_code,"verification_uri":DEVICE_URL}),
        );
    }
    let authenticated = match data["mode"].as_str() {
        Some("anonymous") => false,
        Some("github_app" | "gh_cli") => true,
        _ => return Err(unavailable()),
    };
    if data["authenticated"] != authenticated {
        return Err(unavailable());
    }
    let login = if authenticated {
        login_name(&data["login"]).ok_or_else(unavailable)?
    } else {
        ""
    };
    let methods = data["methods"].as_array().ok_or_else(unavailable)?;
    let mut allowed = Vec::new();
    if methods.contains(&json!("device")) {
        allowed.push("device");
    }
    let gh_login = login_name(&data["gh_login"]).filter(|_| methods.contains(&json!("gh_cli")));
    if gh_login.is_some() {
        allowed.push("gh_cli");
    }
    let mut result = json!({"configured":true,"authenticated":authenticated,"mode":data["mode"],
        "pending":false,"login":login,"methods":allowed});
    if let Some(name) = gh_login {
        result["gh_login"] = json!(name);
    }
    Ok(result)
}

pub(super) async fn handle(
    client: &Client,
    who: &Identity,
    method: &str,
    rest: &[&str],
    body: &Value,
) -> ApiResult {
    let action = operation(method, rest, body)?;
    let raw = match env::var("LOOM_GITHUB_ACCOUNTS") {
        Ok(raw) => raw,
        Err(env::VarError::NotPresent) => "[]".into(),
        Err(_) => return Err(config_error()),
    };
    let Some((mut base, token)) = account(&raw, who, |name| env::var(name).ok())? else {
        if action == "status" {
            return Ok(
                json!({"configured":false,"mode":"anonymous","authenticated":false,
                "login":"","methods":[],"pending":false}),
            );
        }
        return Err(config_error());
    };
    base.set_path(&format!("/v1/{action}"));
    let mut response = client
        .post(base)
        .timeout(Duration::from_secs(20))
        .bearer_auth(&token)
        .json(body)
        .send()
        .await
        .map_err(|_| unavailable())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 16 * 1024 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if !response.status().is_success() {
        return Err(broker_error(&data));
    }
    let view = project(&data, action)?;
    if view.to_string().contains(&token) {
        return Err(unavailable());
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_mapping_checks_the_complete_principal_and_transport() {
        let mut actor: Identity =
            serde_json::from_value(json!({"owner":"qa","admin":true})).unwrap();
        let first = json!({"owner":"qa","base_url":"http://127.0.0.1:7000","token_env":"ONE"});
        let mut second = json!({"owner":"qa","subject":"guest","base_url":"https://two.invalid","token_env":"TWO"});
        let rows = json!([first, second]).to_string();
        let lookup = |name: &str| Some(format!("fake-{name}"));
        let read =
            |who: &Identity| account(&rows, who, lookup).unwrap_or_else(|e| panic!("{}", e.1));
        assert_eq!(read(&actor).unwrap().1, "fake-ONE");
        actor.subject = Some("guest".into());
        assert_eq!(read(&actor).unwrap().1, "fake-TWO");
        assert!(account(&rows, &actor, |_| Some("same-value".into())).is_err());
        assert!(account(&rows, &actor, |_| None).is_err());
        assert!(account(&json!([second, second]).to_string(), &actor, lookup).is_err());
        for invalid in [
            "http://external.invalid",
            "https://u:p@two.invalid",
            "https://two.invalid/?a=b",
        ] {
            second["base_url"] = json!(invalid);
            assert!(account(&json!([second]).to_string(), &actor, lookup).is_err());
        }
        actor.owner = "another".into();
        assert!(read(&actor).is_none());
    }

    #[test]
    fn only_supported_account_actions_and_exact_payloads_are_accepted() {
        assert!(operation("GET", &[], &json!({})).is_ok());
        assert!(
            operation(
                "POST",
                &["login"],
                &json!({"method":"gh_cli","confirm":true})
            )
            .is_ok()
        );
        for action in ["poll", "login", "logout"] {
            assert!(operation("POST", &[action], &json!({"owner":"other"})).is_err());
        }
        for data in [
            json!({"method":"gh_cli"}),
            json!({"method":"gh_cli","confirm":false}),
            json!({"method":"device","token":"ignored"}),
            json!({"method":"installation"}),
        ] {
            assert!(operation("POST", &["login"], &data).is_err());
        }
        assert!(operation("POST", &["inspect"], &json!({})).is_err());
    }

    #[test]
    fn broker_fields_are_projected_and_installation_grants_are_separate() {
        let mut data = json!({"authenticated":false,"mode":"anonymous","login":"","methods":["device","extra","gh_cli"],
            "device_code":"server-private","token":"server-private"});
        let status = project(&data, "status").unwrap_or_else(|e| panic!("{}", e.1));
        assert_eq!(status["methods"], json!(["device"]));
        assert!(!status.to_string().contains("server-private"));
        data["mode"] = json!("installation");
        data["authenticated"] = json!(true);
        assert!(project(&data, "status").is_err());

        let mut pending = json!({"pending":true,"user_code":"AUTH-CODE","interval":5,"expires_in":300,
            "verification_uri":DEVICE_URL,"device_code":"server-private"});
        let view = project(&pending, "login").unwrap_or_else(|e| panic!("{}", e.1));
        assert_eq!(view["user_code"], "AUTH-CODE");
        assert!(!view.to_string().contains("server-private"));
        assert_eq!(
            project(&pending, "poll").ok(),
            Some(json!({"pending":true,"interval":5}))
        );
        pending["verification_uri"] = json!("https://other.invalid/login/device");
        assert!(project(&pending, "status").is_err());
        pending["interval"] = json!(0);
        assert!(project(&pending, "poll").is_err());
        for code in [
            "LOGIN_EXPIRED",
            "LOGIN_DENIED",
            "AUTH_REQUIRED",
            "server-private",
        ] {
            let error = broker_error(&json!({"code":code,"message":"server-private"}));
            assert!(!error.1.contains("server-private"));
        }
    }
}
