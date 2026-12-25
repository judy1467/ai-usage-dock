use chrono::{DateTime, Local, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderHealth {
    Ok,
    Stale,
    AppDown,
    AuthFailed,
    NetworkFailed,
    ParseFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceInfo {
    pub currency: String,
    #[serde(with = "crate::decimal_serde")]
    pub total: Decimal,
    #[serde(with = "crate::decimal_serde")]
    pub granted: Decimal,
    #[serde(with = "crate::decimal_serde")]
    pub topped_up: Decimal,
}

impl BalanceInfo {
    pub fn symbol(&self) -> String {
        match self.currency.to_ascii_uppercase().as_str() {
            "USD" => "$".to_string(),
            "CNY" | "RMB" => "¥".to_string(),
            "EUR" => "€".to_string(),
            _ => format!("{} ", self.currency),
        }
    }

    pub fn format_total(&self) -> String {
        format!("{}{:.2}", self.symbol(), self.total)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BalanceHistoryPoint {
    pub timestamp: DateTime<Utc>,
    pub currency: String,
    pub total: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekSnapshot {
    pub balances: Vec<BalanceInfo>,
    pub is_available: bool,
    pub fetched_at: DateTime<Utc>,
    pub today_spend_estimate: Option<Decimal>,
    pub recent_history: Option<Vec<BalanceHistoryPoint>>,
}

impl DeepSeekSnapshot {
    pub fn primary(&self) -> Option<&BalanceInfo> {
        self.balances
            .iter()
            .find(|b| b.currency.eq_ignore_ascii_case("USD"))
            .or_else(|| self.balances.first())
    }

    pub fn get_by_currency(&self, preferred: &str) -> Option<&BalanceInfo> {
        self.balances
            .iter()
            .find(|b| b.currency.eq_ignore_ascii_case(preferred))
            .or_else(|| self.primary())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelQuota {
    pub model_id: String,
    pub family: String,
    pub label: String,
    pub remaining_fraction: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
}

impl ModelQuota {
    pub fn remaining_percent(&self) -> Option<f64> {
        self.remaining_fraction.map(|v| v * 100.0)
    }

    pub fn format_reset_time(&self, now: DateTime<Utc>) -> String {
        format_reset_time(self.reset_at, now)
    }
}

pub fn format_reset_time(reset_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(reset) = reset_at else {
        return "-".to_string();
    };

    let diff = reset.signed_duration_since(now);
    if diff.num_seconds() <= 0 {
        return "곧 리셋".to_string();
    }

    if diff < chrono::Duration::hours(24) {
        let total_minutes = diff.num_minutes();
        if total_minutes < 60 {
            return format!("{total_minutes}분 후");
        }
        let hours = total_minutes / 60;
        let mins = total_minutes % 60;
        return format!("{hours}시간 {mins}분 후");
    }

    let local: DateTime<Local> = reset.with_timezone(&Local);
    local.format("%m/%d %H:%M 리셋").to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaBucket {
    pub bucket_id: String,
    pub display_name: String,
    pub window: String,
    pub remaining_fraction: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
}

impl QuotaBucket {
    pub fn remaining_percent(&self) -> Option<f64> {
        self.remaining_fraction.map(|v| v * 100.0)
    }

    pub fn format_reset_time(&self, now: DateTime<Utc>) -> String {
        format_reset_time(self.reset_at, now)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaGroupSummary {
    pub display_name: String,
    pub buckets: Vec<QuotaBucket>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelQuotaGroup {
    pub family: String,
    pub display_name: String,
    pub remaining_fraction: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub models: Vec<ModelQuota>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AntigravitySnapshot {
    pub plan_name: String,
    pub tier_id: Option<String>,
    pub models: Vec<ModelQuota>,
    pub family_groups: Vec<ModelQuotaGroup>,
    pub pool_count: usize,
    pub fetched_at: DateTime<Utc>,
    pub quota_groups: Option<Vec<QuotaGroupSummary>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderSnapshot {
    pub provider_id: String,
    pub deepseek: Option<DeepSeekSnapshot>,
    pub antigravity: Option<AntigravitySnapshot>,
    pub fetched_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderResult {
    pub snapshot: Option<ProviderSnapshot>,
    pub health: ProviderHealth,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
}

impl ProviderResult {
    pub fn ok(snapshot: ProviderSnapshot) -> Self {
        Self {
            snapshot: Some(snapshot),
            health: ProviderHealth::Ok,
            error_code: None,
            error_detail: None,
        }
    }

    pub fn fail(
        health: ProviderHealth,
        error_code: impl Into<String>,
        detail: Option<String>,
    ) -> Self {
        Self {
            snapshot: None,
            health,
            error_code: Some(error_code.into()),
            error_detail: detail,
        }
    }
}
