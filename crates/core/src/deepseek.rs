use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Utc};
use rust_decimal::Decimal;
use serde_json::Value;

use crate::http::{HttpRequest, HttpTransport};
use crate::models::{
    BalanceHistoryPoint, BalanceInfo, DeepSeekSnapshot, ProviderHealth, ProviderResult,
    ProviderSnapshot,
};
use crate::storage::SecretStore;

pub const DEEPSEEK_PROVIDER_ID: &str = "deepseek";
const BALANCE_ENDPOINT: &str = "https://api.deepseek.com/user/balance";

pub struct DeepSeekAdapter {
    transport: Arc<dyn HttpTransport>,
    secret_store: Arc<dyn SecretStore>,
}

impl DeepSeekAdapter {
    pub fn new(transport: Arc<dyn HttpTransport>, secret_store: Arc<dyn SecretStore>) -> Self {
        Self {
            transport,
            secret_store,
        }
    }

    pub fn fetch(&self) -> ProviderResult {
        self.fetch_at(Utc::now())
    }

    pub fn fetch_at(&self, fetched_at: DateTime<Utc>) -> ProviderResult {
        let api_key = match self.secret_store.get_deepseek_api_key() {
            Ok(Some(k)) if !k.trim().is_empty() => k.trim().to_string(),
            Ok(_) => {
                return ProviderResult::fail(
                    ProviderHealth::AuthFailed,
                    "key_missing",
                    Some("DeepSeek API key is not configured.".to_string()),
                );
            }
            Err(err) => {
                return ProviderResult::fail(
                    ProviderHealth::AuthFailed,
                    "key_unreadable",
                    Some(err),
                );
            }
        };

        let request = HttpRequest {
            method: "GET".to_string(),
            url: BALANCE_ENDPOINT.to_string(),
            headers: vec![
                ("Authorization".to_string(), format!("Bearer {api_key}")),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            body: None,
            timeout: Duration::from_secs(20),
            allow_loopback_insecure: false,
            bypass_proxy: false,
        };

        let response = match self.transport.send(&request) {
            Ok(resp) => resp,
            Err(err) => {
                return ProviderResult::fail(
                    ProviderHealth::NetworkFailed,
                    "exception",
                    Some(err.message),
                );
            }
        };

        match response.status {
            401 | 403 => ProviderResult::fail(
                ProviderHealth::AuthFailed,
                format!("http_{}", response.status),
                Some("DeepSeek rejected the API key.".to_string()),
            ),
            429 => ProviderResult::fail(
                ProviderHealth::NetworkFailed,
                "http_429",
                Some("DeepSeek rate limit reached.".to_string()),
            ),
            500..=599 => ProviderResult::fail(
                ProviderHealth::NetworkFailed,
                "http_5xx",
                Some(format!("DeepSeek server error ({}).", response.status)),
            ),
            200..=299 => parse_response(&response.body, fetched_at, None, None),
            code => ProviderResult::fail(
                ProviderHealth::NetworkFailed,
                format!("http_{code}"),
                Some(format!("Unexpected DeepSeek response ({code}).")),
            ),
        }
    }
}

pub fn parse_response(
    json: &str,
    fetched_at: DateTime<Utc>,
    today_spend: Option<Decimal>,
    history: Option<Vec<BalanceHistoryPoint>>,
) -> ProviderResult {
    let root: Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(err) => {
            return ProviderResult::fail(
                ProviderHealth::ParseFailed,
                "parse_error",
                Some(err.to_string()),
            );
        }
    };

    let is_available = root
        .get("is_available")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let Some(balance_infos) = root.get("balance_infos").and_then(Value::as_array) else {
        return ProviderResult::fail(
            ProviderHealth::ParseFailed,
            "schema_changed",
            Some("balance_infos is missing or empty.".to_string()),
        );
    };

    if balance_infos.is_empty() {
        return ProviderResult::fail(
            ProviderHealth::ParseFailed,
            "schema_changed",
            Some("balance_infos is missing or empty.".to_string()),
        );
    }

    let mut infos = Vec::with_capacity(balance_infos.len());
    for item in balance_infos {
        let currency = get_string(item, "currency").unwrap_or_default();
        let total = get_decimal(item, "total_balance");
        let granted = get_decimal(item, "granted_balance");
        let topped_up = get_decimal(item, "topped_up_balance");
        infos.push(BalanceInfo {
            currency,
            total,
            granted,
            topped_up,
        });
    }

    let snapshot = DeepSeekSnapshot {
        balances: infos,
        is_available,
        fetched_at,
        today_spend_estimate: today_spend,
        recent_history: history,
    };

    ProviderResult::ok(ProviderSnapshot {
        provider_id: DEEPSEEK_PROVIDER_ID.to_string(),
        deepseek: Some(snapshot),
        antigravity: None,
        fetched_at,
    })
}

pub fn calculate_today_spend(
    history: &[BalanceHistoryPoint],
    now_local: DateTime<FixedOffset>,
    currency: &str,
) -> Decimal {
    if history.len() < 2 {
        return Decimal::ZERO;
    }

    let target_date = now_local.date_naive();
    let offset = *now_local.offset();

    let mut points: Vec<&BalanceHistoryPoint> = history
        .iter()
        .filter(|p| p.currency.eq_ignore_ascii_case(currency))
        .filter(|p| p.timestamp.with_timezone(&offset).date_naive() == target_date)
        .collect();

    if points.len() < 2 {
        return Decimal::ZERO;
    }

    points.sort_by_key(|p| p.timestamp);

    let mut spend = Decimal::ZERO;
    for pair in points.windows(2) {
        let diff = pair[0].total - pair[1].total;
        if diff > Decimal::ZERO {
            spend += diff;
        }
    }
    spend
}

fn get_string(value: &Value, key: &str) -> Option<String> {
    let field = value.get(key)?;
    match field {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn get_decimal(value: &Value, key: &str) -> Decimal {
    let Some(field) = value.get(key) else {
        return Decimal::ZERO;
    };

    match field {
        Value::Number(n) => Decimal::from_str(&n.to_string()).unwrap_or(Decimal::ZERO),
        Value::String(s) => Decimal::from_str(s.trim()).unwrap_or(Decimal::ZERO),
        _ => Decimal::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::{Local, TimeZone};

    use super::*;
    use crate::http::{HttpError, HttpResponse};
    use crate::storage::InMemorySecretStore;

    struct StubTransport {
        status: u16,
        body: String,
        calls: AtomicUsize,
    }

    impl StubTransport {
        fn new(status: u16, body: &str) -> Self {
            Self {
                status,
                body: body.to_string(),
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl HttpTransport for StubTransport {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(request.url, BALANCE_ENDPOINT);
            assert!(request
                .headers
                .iter()
                .any(|(k, v)| k == "Authorization" && v.starts_with("Bearer ")));
            Ok(HttpResponse {
                status: self.status,
                body: self.body.clone(),
            })
        }
    }

    #[test]
    fn parse_response_parses_string_decimals_and_formats_usd() {
        let fetched_at = Utc.with_ymd_and_hms(2026, 11, 15, 0, 0, 0).unwrap();
        let json = r#"{
          "is_available": true,
          "balance_infos": [
            {
              "currency": "USD",
              "total_balance": "12.34",
              "granted_balance": "2.34",
              "topped_up_balance": "10.00"
            }
          ]
        }"#;

        let result = parse_response(json, fetched_at, None, None);
        assert_eq!(result.health, ProviderHealth::Ok);
        let primary = result.snapshot.unwrap().deepseek.unwrap().primary().unwrap().clone();
        assert_eq!(primary.total, Decimal::from_str("12.34").unwrap());
        assert_eq!(primary.format_total(), "$12.34");
    }

    #[test]
    fn parse_response_empty_balance_infos_returns_schema_changed() {
        let result = parse_response(r#"{"is_available":true,"balance_infos":[]}"#, Utc::now(), None, None);
        assert_eq!(result.health, ProviderHealth::ParseFailed);
        assert_eq!(result.error_code.as_deref(), Some("schema_changed"));
        assert!(result.snapshot.is_none());
    }

    #[test]
    fn calculate_today_spend_sums_drops_and_ignores_topups() {
        let offset = *Local::now().offset();
        let base_date = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).unwrap();
        let mk = |h, m| {
            offset
                .from_local_datetime(&base_date.and_hms_opt(h, m, 0).unwrap())
                .unwrap()
                .with_timezone(&Utc)
        };
        let next_day = offset
            .from_local_datetime(
                &base_date
                    .succ_opt()
                    .unwrap()
                    .and_hms_opt(0, 1, 0)
                    .unwrap(),
            )
            .unwrap()
            .with_timezone(&Utc);

        let now_local = offset
            .from_local_datetime(&base_date.and_hms_opt(23, 59, 0).unwrap())
            .unwrap();

        let history = vec![
            BalanceHistoryPoint { timestamp: mk(9, 0), currency: "USD".into(), total: Decimal::from_str("20.00").unwrap() },
            BalanceHistoryPoint { timestamp: mk(18, 0), currency: "USD".into(), total: Decimal::from_str("17.66").unwrap() },
            BalanceHistoryPoint { timestamp: mk(20, 0), currency: "USD".into(), total: Decimal::from_str("19.00").unwrap() },
            BalanceHistoryPoint { timestamp: mk(19, 0), currency: "CNY".into(), total: Decimal::from_str("10.00").unwrap() },
            BalanceHistoryPoint { timestamp: mk(21, 0), currency: "CNY".into(), total: Decimal::from_str("12.00").unwrap() },
            BalanceHistoryPoint { timestamp: next_day, currency: "USD".into(), total: Decimal::from_str("1.00").unwrap() },
        ];

        let spend = calculate_today_spend(&history, now_local, "USD");
        assert_eq!(spend, Decimal::from_str("2.34").unwrap());
    }

    #[test]
    fn fetch_401_returns_auth_failed() {
        let transport = Arc::new(StubTransport::new(401, r#"{"error":"bad key"}"#));
        let store = Arc::new(InMemorySecretStore::new(Some("sk-test".into())));
        let adapter = DeepSeekAdapter::new(transport.clone(), store);

        let result = adapter.fetch();
        assert_eq!(result.health, ProviderHealth::AuthFailed);
        assert_eq!(result.error_code.as_deref(), Some("http_401"));
        assert!(result.snapshot.is_none());
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn fetch_200_parses_balance() {
        let body = r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"12.34","granted_balance":"2.34","topped_up_balance":"10.00"}]}"#;
        let transport = Arc::new(StubTransport::new(200, body));
        let store = Arc::new(InMemorySecretStore::new(Some("sk-test".into())));
        let adapter = DeepSeekAdapter::new(transport, store);

        let result = adapter.fetch();
        assert_eq!(result.health, ProviderHealth::Ok);
        let snap = result.snapshot.unwrap().deepseek.unwrap();
        assert_eq!(snap.primary().unwrap().total, Decimal::from_str("12.34").unwrap());
        assert_eq!(snap.primary().unwrap().format_total(), "$12.34");
        assert!(snap.is_available);
    }

    #[test]
    fn fetch_without_key_returns_key_missing_and_skips_http() {
        let transport = Arc::new(StubTransport::new(200, "{}"));
        let store = Arc::new(InMemorySecretStore::new(None));
        let adapter = DeepSeekAdapter::new(transport.clone(), store);

        let result = adapter.fetch();
        assert_eq!(result.health, ProviderHealth::AuthFailed);
        assert_eq!(result.error_code.as_deref(), Some("key_missing"));
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    }
}
