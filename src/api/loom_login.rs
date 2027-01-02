//! Loom Login authenticates a person. Only the local credential grants access to RA.
use super::*;
use anyhow::ensure;
use axum::http::{HeaderValue, Uri, header};
use axum::response::Redirect;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use loom_core::wire::ActorRef;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Deserializer, Serialize, de};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, env, time::Duration};

const COOKIE: &str = "__Host-loom-ra-login";
const TTL: i64 = 300;
const CALLBACK: &str = "/api/loom-login/callback";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    issuer: String,
    origin: String,
    client_id: String,
    client_secret: String,
    #[serde(deserialize_with = "unique_users")]
    users: BTreeMap<String, String>,
    #[serde(skip)]
    actors: BTreeMap<String, ActorRef>,
}

// The ordinary map deserializer silently keeps the last of two mappings.
fn unique_users<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Users;
    impl<'de> de::Visitor<'de> for Users {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("one mapping per Loom Login subject")
        }
        fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut users = BTreeMap::new();
            while let Some((subject, local)) = map.next_entry()? {
                if users.insert(subject, local).is_some() {
                    return Err(de::Error::custom("duplicate Loom Login subject"));
                }
            }
            Ok(users)
        }
    }
    d.deserialize_map(Users)
}

impl Login {
    pub fn from_env(tokens: &BTreeMap<String, Identity>) -> anyhow::Result<Option<Self>> {
        let raw = match env::var("LOOM_LOGIN_JSON") {
            Ok(raw) => raw,
            Err(env::VarError::NotPresent) => return Ok(None),
            Err(_) => anyhow::bail!("invalid LOOM_LOGIN_JSON"),
        };
        let mut login: Self =
            serde_json::from_str(&raw).map_err(|_| anyhow::anyhow!("invalid LOOM_LOGIN_JSON"))?;
        for value in [&login.issuer, &login.origin] {
            let url = oi_connect::origin(value)?;
            ensure!(
                oi_connect::secure_token_transport(&url)
                    && url.origin().ascii_serialization() == *value,
                "Loom Login requires canonical HTTPS origins (HTTP allowed on loopback)"
            );
        }
        ensure!(
            !login.client_id.trim().is_empty()
                && !login.client_secret.trim().is_empty()
                && !login.users.is_empty(),
            "Loom Login requires a client ID, secret and explicit user mappings"
        );
        for (subject, local) in &login.users {
            let mut matches = tokens
                .values()
                .filter(|v| v.subject.as_ref() == Some(local));
            ensure!(
                !local.trim().is_empty()
                    && matches.next().is_some_and(|v| !v.source)
                    && matches.next().is_none(),
                "each Loom Login user must map to exactly one explicit non-source subject"
            );
            let actor = ActorRef::new(&login.issuer, subject)?;
            ensure!(
                login.actors.insert(local.clone(), actor).is_none(),
                "two Loom Login actors cannot share a local subject"
            );
        }
        Ok(Some(login))
    }

    pub fn actor(&self, who: &Identity) -> Option<ActorRef> {
        if who.source {
            return None;
        }
        self.actors.get(who.subject.as_ref()?).cloned()
    }

    fn redirect_uri(&self) -> String {
        format!("{}{CALLBACK}", self.origin)
    }

    // Bind the flow to the browser and the issuer selected at start. A new
    // configuration must not redeem an old code at a different endpoint.
    fn pending_id(&self, state: &str, cookie: &str) -> String {
        let fields = json!([
            state,
            cookie,
            self.issuer,
            self.origin,
            self.client_id,
            self.users
        ]);
        format!("loom-login:{:x}", Sha256::digest(fields.to_string()))
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    verifier: String,
    // The normal Strict cookie can be absent on the cross-site return.
    previous: Option<String>,
    remember: bool,
}

fn random() -> String {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    format!("{:x}", Sha256::digest(bytes))
}

fn flow_cookie(value: &str, age: i64) -> HeaderValue {
    format!("{COOKIE}={value}; Max-Age={age}; Path=/; HttpOnly; Secure; SameSite=Lax")
        .parse()
        .expect("hex login cookie")
}

fn start(app: &App, login: &Login, uri: &Uri, headers: &HeaderMap) -> Result<Response, ApiError> {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none")
    {
        return Err(deny());
    }
    let state = random();
    let cookie = random();
    let pending = Pending {
        verifier: random(),
        previous: webui_session::previous_id(headers),
        remember: uri.query() != Some("remember=0"),
    };
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&pending.verifier));
    let mut url = reqwest::Url::parse(&login.issuer).expect("validated issuer");
    url.set_path("/loom-login/authorize");
    url.query_pairs_mut()
        .append_pair("client_id", &login.client_id)
        .append_pair("redirect_uri", &login.redirect_uri())
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    app.db.save_webui_login(
        None,
        &login.pending_id(&state, &cookie),
        &serde_json::to_vec(&pending).expect("serializable flow"),
        TTL,
    )?;
    let mut response = Redirect::to(url.as_str()).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, flow_cookie(&cookie, TTL));
    Ok(response)
}

#[derive(Deserialize)]
struct Callback {
    code: String,
    state: String,
}

#[derive(Deserialize)]
struct Profile {
    actor: ActorRef,
}

async fn exchange(
    app: &App,
    login: &Login,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<HeaderValue, ApiError> {
    let callback: Callback =
        serde_urlencoded::from_str(uri.query().unwrap_or_default()).map_err(|_| deny())?;
    if callback.state.len() != 64
        || !callback.state.bytes().all(|b| b.is_ascii_hexdigit())
        || callback.code.is_empty()
    {
        return Err(deny());
    }
    let cookie = webui_session::cookie_value(headers, COOKIE).ok_or_else(deny)?;
    let saved = app
        .db
        .consume_loom_login(&login.pending_id(&callback.state, cookie))?
        .ok_or_else(deny)?;
    let pending: Pending = serde_json::from_slice(&saved).map_err(|_| deny())?;
    // The application HTTP client disables redirects. Never forward the
    // client secret to a location nominated by an exchange response.
    let mut result = app.http.post(format!("{}/loom-login/exchange", login.issuer))
        .timeout(Duration::from_secs(10))
        .json(&json!({
            "client_id":login.client_id, "client_secret":login.client_secret,
            "redirect_uri":login.redirect_uri(), "code":callback.code, "code_verifier":pending.verifier
        }))
        .send().await.map_err(|_| deny())?;
    if !result.status().is_success() {
        return Err(deny());
    }
    let mut body = Vec::new();
    while let Some(chunk) = result.chunk().await.map_err(|_| deny())? {
        if body.len() + chunk.len() > 65536 {
            return Err(deny());
        }
        body.extend_from_slice(&chunk);
    }
    let profile: Profile = serde_json::from_slice(&body).map_err(|_| deny())?;
    if profile.actor.issuer() != login.issuer {
        return Err(deny());
    }
    let local = login.users.get(profile.actor.subject()).ok_or_else(deny)?;
    let (token, who) = app
        .cfg
        .tokens
        .iter()
        .find(|(_, who)| !who.source && who.subject.as_ref() == Some(local))
        .ok_or_else(deny)?;
    let (_, cookie) = webui_session::issue(
        app,
        pending.previous.as_deref(),
        token,
        who,
        pending.remember,
    )?;
    Ok(cookie)
}

pub(super) async fn handle(
    app: &App,
    uri: &Uri,
    headers: &HeaderMap,
    method: Method,
) -> Result<Response, ApiError> {
    if method != Method::GET {
        return Err(ApiError(
            StatusCode::METHOD_NOT_ALLOWED,
            "expected GET".into(),
        ));
    }
    let enabled = app.cfg.loom_login.is_some()
        && app
            .catalog
            .webui_asset("index.html")
            .map_err(catalog_err)?
            .is_some();
    let mut response = match (uri.path(), app.cfg.loom_login.as_ref().filter(|_| enabled)) {
        ("/api/loom-login/status", Some(login)) => {
            Json(json!({"enabled":true,"origin":login.origin})).into_response()
        }
        ("/api/loom-login/status", None) => Json(json!({"enabled":false})).into_response(),
        ("/api/loom-login/start", Some(login)) => start(app, login, uri, headers)?,
        (CALLBACK, Some(login)) => {
            let mut response = match exchange(app, login, uri, headers).await {
                Ok(cookie) => {
                    let mut r = Redirect::to("/webui/?loom_login=ok").into_response();
                    r.headers_mut().insert(header::SET_COOKIE, cookie);
                    r
                }
                Err(_) => Redirect::to("/webui/?loom_login=failed").into_response(),
            };
            response
                .headers_mut()
                .append(header::SET_COOKIE, flow_cookie("", 0));
            response
        }
        _ => return Err(ApiError(StatusCode::NOT_FOUND, "unknown route".into())),
    };
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}
