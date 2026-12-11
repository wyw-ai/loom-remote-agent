use super::*;
use crate::api::oi_connect::{origin, paired_token, secure_token_transport, verify_identity};
use reqwest::{Method, RequestBuilder, Response, StatusCode};

const MAX_RESPONSE: usize = 8 * 1024 * 1024;

impl Catalog {
    async fn oi_request(&self, settings: &Value, method: Method, path: &str) -> R<RequestBuilder> {
        let base = origin(string(settings, "base_url")?).map_err(err)?;
        let instance = string(settings, "ois_instance_id")?;
        let token = paired_token(&self.home, &base.origin().ascii_serialization(), instance)
            .map_err(err)?;
        let mut request = self
            .http
            .request(method, base.join(path).map_err(err)?)
            .header("Loom-Expected-Instance", instance);
        if let Some(token) = token {
            if !secure_token_transport(&base) {
                return Err("forbidden: paired OIS requires HTTPS or loopback".into());
            }
            verify_identity(&self.http, &base, instance)
                .await
                .map_err(err)?;
            request = request.bearer_auth(token);
        }
        Ok(request)
    }

    pub(super) async fn oi_http_services(&self, settings: &Value) -> R<Vec<Value>> {
        let response = self
            .oi_request(settings, Method::GET, "/api/v1/consumer/services")
            .await?
            .send()
            .await
            .map_err(|e| format!("OI catalog: {}", e.without_url()))?;
        if !response.status().is_success() {
            return Err(format!("OI catalog HTTP status {}", response.status()));
        }
        let mut data = response_json(response).await?;
        match data.get_mut("services").map(Value::take) {
            Some(Value::Array(services)) => Ok(services),
            _ => Err("invalid: OIS consumer catalog requires services".into()),
        }
    }

    pub(super) async fn oi_http_call(
        &self,
        tool: &Value,
        args: &Value,
        tracking: &Value,
        reauthorize: impl FnOnce() -> R<()>,
    ) -> R<Value> {
        let settings = self.oi_settings(tool)?;
        let binding = &tool["binding"];
        let request = self
            .oi_request(&settings, Method::POST, "/api/v1/exec")
            .await?
            .header("Idempotency-Key", string(tracking, "idempotency_key")?)
            .json(
                &json!({"service":binding["service"],"action":binding["member"],
                "expected_source":binding["source"],"arguments":args}),
            );
        // A dropped response after OIS received the request cannot authorize a replay.
        reauthorize()?;
        let response = request.send().await.map_err(|e| unknown(e.without_url()))?;
        let status = response.status();
        let data = response_json(response).await.map_err(unknown)?;
        receipt(status, data).map_err(unknown)
    }
}

fn unknown(cause: impl std::fmt::Display) -> String {
    format!("external outcome unknown: OIS HTTP: {cause}")
}

async fn response_json(mut response: Response) -> R<Value> {
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| err(e.without_url()))? {
        if data.len() + chunk.len() > MAX_RESPONSE {
            return Err("OI response too large".into());
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).map_err(err)
}

// Use the same OI result shape for model history, Code Mode, and image attachments.
// Only an explicit format marker promotes business JSON into native content blocks.
fn receipt(status: StatusCode, mut data: Value) -> R<Value> {
    let call_id = data
        .get("call_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut out = if !status.is_success() {
        if !status.is_client_error() && !status.is_server_error() {
            return Err(format!("unexpected status {status}"));
        }
        if data["error"]["code"].as_str().is_none() || data["error"]["message"].as_str().is_none() {
            return Err(format!("invalid error response, status {status}"));
        }
        let error = json!({"error": data["error"].take()});
        json!({"isError":true,"content":[{"type":"text","text":error.to_string()}],"structuredContent":error})
    } else {
        if call_id.as_deref().is_none_or(str::is_empty) || data.get("result").is_none() {
            return Err("invalid exec receipt".into());
        }
        let mut result = data["result"].take();
        match data["result_format"].as_str() {
            Some("content.v1") if result["content"].is_array() => {
                let mut out = json!({"isError":false,"content":result["content"].take()});
                if result["structuredContent"].is_object() {
                    out["structuredContent"] = result["structuredContent"].take();
                }
                out
            }
            None | Some("json") => {
                let mut out =
                    json!({"isError":false,"content":[{"type":"text","text":result.to_string()}]});
                if result.is_object() {
                    out["structuredContent"] = result;
                }
                out
            }
            _ => return Err("unsupported OI result format".into()),
        }
    };
    if let Some(id) = call_id {
        out["_meta"] = json!({"call_id":id});
    }
    Ok(out)
}
