use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::antigravity::discovery::{AntigravityDiscovery, AntigravityEndpoint};
use crate::antigravity::grouper::{extract_family, group_models};
use crate::http::{HttpRequest, HttpTransport};
use crate::models::{
    AntigravitySnapshot, ModelQuota, ProviderHealth, ProviderResult, ProviderSnapshot, QuotaBucket,
    QuotaGroupSummary,
};

pub const ANTIGRAVITY_PROVIDER_ID: &str = "antigravity";

const SERVICE_PATH: &str = "/exa.language_server_pb.LanguageServerService/GetUserStatus";
const QUOTA_SUMMARY_PATH: &str =
    "/exa.language_server_pb.LanguageServerService/RetrieveUserQuotaSummary";
const REQUEST_BODY: &str =
    r#"{"metadata":{"ideName":"antigravity","extensionName":"antigravity","ideVersion":"unknown","locale":"en"}}"#;

pub struct AntigravityAdapter {
    transport: Arc<dyn HttpTransport>,
    discovery: Arc<dyn AntigravityDiscovery>,
    cached_endpoint: Mutex<Option<AntigravityEndpoint>>,
}

impl AntigravityAdapter {
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        discovery: Arc<dyn AntigravityDiscovery>,
    ) -> Self {
        Self {
            transport,
            discovery,
            cached_endpoint: Mutex::new(None),
        }
    }

    pub fn fetch(&self) -> ProviderResult {
        self.fetch_at(Utc::now())
    }

    pub fn fetch_at(&self, fetched_at: DateTime<Utc>) -> ProviderResult {
        let mut endpoint = self
            .cached_endpoint
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if endpoint.is_none() {
            let discovered = self.discovery.discover();
            if !discovered.is_success() {
                return ProviderResult::fail(
                    ProviderHealth::AppDown,
                    discovered.error_code.unwrap_or_else(|| "ls_not_found".into()),
                    discovered.error_detail,
                );
            }
            let ep = discovered.endpoint.unwrap();
            *self
                .cached_endpoint
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(ep.clone());
            endpoint = Some(ep);
        }

        let mut ep = endpoint.unwrap();
        let mut outcome = self.send_get_user_status(&ep);

        if outcome.status == Some(401) || outcome.error.is_some() {
            *self
                .cached_endpoint
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;

            let rediscovery = self.discovery.discover();
            if !rediscovery.is_success() {
                return ProviderResult::fail(
                    ProviderHealth::AppDown,
                    rediscovery
                        .error_code
                        .unwrap_or_else(|| "ls_not_found".into()),
                    rediscovery.error_detail,
                );
            }

            ep = rediscovery.endpoint.unwrap();
            *self
                .cached_endpoint
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(ep.clone());
            outcome = self.send_get_user_status(&ep);

            if outcome.status == Some(401) {
                return ProviderResult::fail(
                    ProviderHealth::AuthFailed,
                    "csrf_invalid",
                    Some("Antigravity CSRF token rejected.".to_string()),
                );
            }
            if let Some(err) = outcome.error {
                return ProviderResult::fail(ProviderHealth::AppDown, "port_closed", Some(err));
            }
        }

        if outcome.status == Some(200) {
            if let Some(body) = outcome.body {
                let mut result = parse_response(&body, fetched_at);
                if let Some(ref mut snap) = result.snapshot {
                    if let Some(ref mut ag) = snap.antigravity {
                        let groups = self.try_fetch_quota_summary(&ep);
                        if !groups.is_empty() {
                            ag.quota_groups = Some(groups);
                        }
                    }
                }
                return result;
            }
        }

        if outcome.status == Some(401) {
            return ProviderResult::fail(
                ProviderHealth::AuthFailed,
                "csrf_invalid",
                Some("Antigravity CSRF token rejected.".to_string()),
            );
        }

        ProviderResult::fail(
            ProviderHealth::AppDown,
            "port_closed",
            Some(format!(
                "Unexpected Antigravity response status: {:?}.",
                outcome.status
            )),
        )
    }

    fn send_get_user_status(&self, endpoint: &AntigravityEndpoint) -> SendOutcome {
        let req = HttpRequest {
            method: "POST".to_string(),
            url: format!("{}{SERVICE_PATH}", endpoint.base_url()),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connect-Protocol-Version".to_string(), "1".to_string()),
                (
                    "x-codeium-csrf-token".to_string(),
                    endpoint.csrf_token.clone(),
                ),
            ],
            body: Some(REQUEST_BODY.as_bytes().to_vec()),
            timeout: Duration::from_secs(20),
            allow_loopback_insecure: endpoint.scheme.eq_ignore_ascii_case("https"),
            bypass_proxy: true,
        };

        match self.transport.send(&req) {
            Ok(resp) => SendOutcome {
                status: Some(resp.status),
                body: if resp.status == 200 {
                    Some(resp.body)
                } else {
                    None
                },
                error: None,
            },
            Err(err) => SendOutcome {
                status: None,
                body: None,
                error: Some(err.message),
            },
        }
    }

    fn try_fetch_quota_summary(&self, endpoint: &AntigravityEndpoint) -> Vec<QuotaGroupSummary> {
        let req = HttpRequest {
            method: "POST".to_string(),
            url: format!("{}{QUOTA_SUMMARY_PATH}", endpoint.base_url()),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Connect-Protocol-Version".to_string(), "1".to_string()),
                (
                    "x-codeium-csrf-token".to_string(),
                    endpoint.csrf_token.clone(),
                ),
            ],
            body: Some(b"{}".to_vec()),
            timeout: Duration::from_secs(20),
            allow_loopback_insecure: endpoint.scheme.eq_ignore_ascii_case("https"),
            bypass_proxy: true,
        };

        match self.transport.send(&req) {
            Ok(resp) if resp.status == 200 => parse_quota_summary(&resp.body),
            _ => Vec::new(),
        }
    }
}

struct SendOutcome {
    status: Option<u16>,
    body: Option<String>,
    error: Option<String>,
}

pub fn parse_response(json: &str, fetched_at: DateTime<Utc>) -> ProviderResult {
    let root: Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => {
            return ProviderResult::fail(
                ProviderHealth::ParseFailed,
                "schema_changed",
                Some("Invalid Antigravity JSON response.".to_string()),
            );
        }
    };

    let Some(user_status) = root.get("userStatus").and_then(Value::as_object) else {
        return ProviderResult::fail(
            ProviderHealth::ParseFailed,
            "schema_changed",
            Some("userStatus missing.".to_string()),
        );
    };

    let plan_name = user_status
        .get("planStatus")
        .and_then(|v| v.get("planInfo"))
        .and_then(|v| v.get("planName"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Unknown")
        .to_string();

    let tier_id = user_status
        .get("userTier")
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let Some(configs) = user_status
        .get("cascadeModelConfigData")
        .and_then(|v| v.get("clientModelConfigs"))
        .and_then(Value::as_array)
    else {
        return ProviderResult::fail(
            ProviderHealth::ParseFailed,
            "schema_changed",
            Some("clientModelConfigs missing.".to_string()),
        );
    };

    let mut models = Vec::with_capacity(configs.len());
    for item in configs {
        if !item.is_object() {
            continue;
        }
        let mut model_id = item
            .get("modelId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let raw_label = item.get("label").and_then(Value::as_str);
        let family = extract_family(Some(&model_id), raw_label);

        if model_id.trim().is_empty() && raw_label.is_some_and(|l| !l.trim().is_empty()) {
            model_id = family.clone();
        }
        let label = raw_label
            .filter(|l| !l.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| model_id.clone());

        let quota_info = item.get("quotaInfo");
        let remaining_fraction = quota_info
            .and_then(|q| q.get("remainingFraction"))
            .and_then(Value::as_f64);
        let reset_at = quota_info
            .and_then(|q| q.get("resetTime"))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        models.push(ModelQuota {
            model_id,
            family,
            label,
            remaining_fraction,
            reset_at,
        });
    }

    let (family_groups, pool_count) = group_models(&models);

    ProviderResult::ok(ProviderSnapshot {
        provider_id: ANTIGRAVITY_PROVIDER_ID.to_string(),
        deepseek: None,
        antigravity: Some(AntigravitySnapshot {
            plan_name,
            tier_id,
            models,
            family_groups,
            pool_count,
            fetched_at,
            quota_groups: None,
        }),
        fetched_at,
    })
}

pub fn parse_quota_summary(json: &str) -> Vec<QuotaGroupSummary> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let root = root
        .get("response")
        .filter(|v| v.is_object())
        .unwrap_or(&root);

    let Some(groups) = root.get("groups").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut result = Vec::new();
    for group in groups {
        if !group.is_object() {
            continue;
        }
        let name = group
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("Quota")
            .to_string();

        let mut buckets = Vec::new();
        if let Some(arr) = group.get("buckets").and_then(Value::as_array) {
            for b in arr {
                let Some(id) = b
                    .get("bucketId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                let display_name = b
                    .get("displayName")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string();
                let window = b
                    .get("window")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let remaining_fraction = b.get("remainingFraction").and_then(Value::as_f64);
                let reset_at = b
                    .get("resetTime")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));

                buckets.push(QuotaBucket {
                    bucket_id: id.to_string(),
                    display_name,
                    window,
                    remaining_fraction,
                    reset_at,
                });
            }
        }

        if !buckets.is_empty() {
            result.push(QuotaGroupSummary {
                display_name: name,
                buckets,
            });
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn parse_response_groups_models_and_keeps_utc_reset_times() {
        let fetched_at = Utc.with_ymd_and_hms(2026, 11, 15, 0, 0, 0).unwrap();
        let json = r#"{
          "userStatus": {
            "planStatus": { "planInfo": { "planName": "Pro" } },
            "userTier": { "id": "g1-pro-tier" },
            "cascadeModelConfigData": {
              "clientModelConfigs": [
                {
                  "label": "Gemini 4 Argon (High)",
                  "modelId": "gemini-4-argon-high",
                  "quotaInfo": { "remainingFraction": 0.8723, "resetTime": "2026-11-15T13:54:57Z" }
                },
                {
                  "label": "Gemini 3.8 Flash (High)",
                  "modelId": "gemini-3.8-flash-high",
                  "quotaInfo": { "remainingFraction": 0.9954, "resetTime": "2026-11-09T03:55:00Z" }
                }
              ]
            }
          }
        }"#;

        let result = parse_response(json, fetched_at);
        assert_eq!(result.health, ProviderHealth::Ok);
        let ag = result.snapshot.unwrap().antigravity.unwrap();
        assert_eq!(ag.plan_name, "Pro");
        assert_eq!(ag.pool_count, 2);
        assert_eq!(ag.family_groups.len(), 2);
        assert_eq!(
            ag.models[0].reset_at.unwrap(),
            Utc.with_ymd_and_hms(2026, 11, 15, 13, 54, 57).unwrap()
        );
    }

    #[test]
    fn parse_response_without_model_id_derives_families_from_labels() {
        let fetched_at = Utc.with_ymd_and_hms(2026, 11, 15, 0, 0, 0).unwrap();
        let json = r#"{
          "userStatus": {
            "planStatus": { "planInfo": { "planName": "Pro" } },
            "cascadeModelConfigData": {
              "clientModelConfigs": [
                {
                  "label": "Gemini 4 Argon (High)",
                  "modelOrAlias": "MODEL_1",
                  "quotaInfo": { "remainingFraction": 0.8723, "resetTime": "2026-11-15T13:54:57Z" }
                },
                {
                  "label": "Gemini 3.8 Flash (High)",
                  "modelOrAlias": "MODEL_2",
                  "quotaInfo": { "remainingFraction": 0.9954, "resetTime": "2026-11-09T03:55:00Z" }
                },
                {
                  "label": "Claude Opus 5.5 (Low)",
                  "modelOrAlias": "MODEL_3",
                  "quotaInfo": { "remainingFraction": 0.2500, "resetTime": "2026-11-10T08:00:00Z" }
                }
              ]
            }
          }
        }"#;

        let result = parse_response(json, fetched_at);
        assert_eq!(result.health, ProviderHealth::Ok);
        let ag = result.snapshot.unwrap().antigravity.unwrap();
        assert_eq!(ag.family_groups.len(), 3);
        let families: Vec<&str> = ag.family_groups.iter().map(|g| g.family.as_str()).collect();
        assert!(families.contains(&"gemini-4-argon"));
        assert!(families.contains(&"gemini-3.8-flash"));
        assert!(families.contains(&"claude-opus-5-5"));
    }
}
