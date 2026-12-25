use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::models::{AntigravitySnapshot, DeepSeekSnapshot, ProviderHealth, ProviderResult};

#[derive(Debug, Default, Clone)]
pub struct UsageSnapshotState {
    pub deepseek_result: Option<ProviderResult>,
    pub last_good_deepseek: Option<DeepSeekSnapshot>,
    pub antigravity_result: Option<ProviderResult>,
    pub last_good_antigravity: Option<AntigravitySnapshot>,
}

pub struct UsageStore {
    inner: Mutex<UsageSnapshotState>,
}

impl Default for UsageStore {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageStore {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(UsageSnapshotState::default()),
        }
    }

    pub fn snapshot(&self) -> UsageSnapshotState {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn apply(&self, provider_id: &str, result: ProviderResult) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if provider_id.eq_ignore_ascii_case("deepseek") {
            if let Some(ds) = result.snapshot.as_ref().and_then(|s| s.deepseek.clone()) {
                guard.last_good_deepseek = Some(ds);
            }
            guard.deepseek_result = Some(result);
            true
        } else if provider_id.eq_ignore_ascii_case("antigravity") {
            if let Some(ag) = result.snapshot.as_ref().and_then(|s| s.antigravity.clone()) {
                guard.last_good_antigravity = Some(ag);
            }
            guard.antigravity_result = Some(result);
            true
        } else {
            false
        }
    }

    pub fn is_deepseek_stale(&self, now: DateTime<Utc>, interval: Duration) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        is_stale(
            guard.last_good_deepseek.as_ref().map(|d| d.fetched_at),
            now,
            interval,
        )
    }

    pub fn is_antigravity_stale(&self, now: DateTime<Utc>, interval: Duration) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        is_stale(
            guard.last_good_antigravity.as_ref().map(|a| a.fetched_at),
            now,
            interval,
        )
    }

    pub fn get_overall_health(
        &self,
        now: DateTime<Utc>,
        deepseek_interval: Duration,
        antigravity_interval: Duration,
    ) -> ProviderHealth {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        overall_health_from_state(&guard, now, deepseek_interval, antigravity_interval)
    }
}

pub fn overall_health_from_state(
    state: &UsageSnapshotState,
    now: DateTime<Utc>,
    deepseek_interval: Duration,
    antigravity_interval: Duration,
) -> ProviderHealth {
    let mut worst = ProviderHealth::Ok;
    let mut has_active = false;

    if state.deepseek_result.is_some() || state.last_good_deepseek.is_some() {
        has_active = true;
        let h = provider_health(
            state.deepseek_result.as_ref(),
            is_stale(
                state.last_good_deepseek.as_ref().map(|d| d.fetched_at),
                now,
                deepseek_interval,
            ),
        );
        worst = worse(worst, h);
    }

    if state.antigravity_result.is_some() || state.last_good_antigravity.is_some() {
        has_active = true;
        let h = provider_health(
            state.antigravity_result.as_ref(),
            is_stale(
                state.last_good_antigravity.as_ref().map(|a| a.fetched_at),
                now,
                antigravity_interval,
            ),
        );
        worst = worse(worst, h);
    }

    if has_active {
        worst
    } else {
        ProviderHealth::Ok
    }
}

fn provider_health(result: Option<&ProviderResult>, stale: bool) -> ProviderHealth {
    let health = result.map(|r| r.health).unwrap_or(ProviderHealth::Ok);
    if stale {
        worse(health, ProviderHealth::Stale)
    } else {
        health
    }
}

fn is_stale(fetched_at: Option<DateTime<Utc>>, now: DateTime<Utc>, interval: Duration) -> bool {
    let Some(ts) = fetched_at else {
        return false;
    };
    if interval.is_zero() {
        return false;
    }
    let elapsed = now.signed_duration_since(ts);
    let doubled = interval.checked_mul(2).unwrap_or(Duration::MAX);
    let threshold = chrono::Duration::from_std(doubled).unwrap_or(chrono::Duration::MAX);
    elapsed > threshold
}

fn worse(left: ProviderHealth, right: ProviderHealth) -> ProviderHealth {
    if severity(right) > severity(left) {
        right
    } else {
        left
    }
}

fn severity(health: ProviderHealth) -> u8 {
    match health {
        ProviderHealth::AuthFailed
        | ProviderHealth::ParseFailed
        | ProviderHealth::NetworkFailed => 4,
        ProviderHealth::AppDown => 3,
        ProviderHealth::Stale => 2,
        ProviderHealth::Ok => 0,
    }
}

pub fn compute_backoff_delay(
    consecutive_failures: u32,
    normal_interval: Duration,
    base_backoff: Duration,
    max_backoff: Duration,
) -> Duration {
    if consecutive_failures == 0 || base_backoff.is_zero() || max_backoff.is_zero() {
        return normal_interval;
    }
    let shift = (consecutive_failures - 1).min(30);
    let mult = 1u64 << shift;
    let secs = base_backoff.as_secs_f64() * (mult as f64);
    let max_secs = max_backoff.as_secs_f64();
    if !secs.is_finite() || secs >= max_secs {
        max_backoff
    } else {
        Duration::from_secs_f64(secs)
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use chrono::TimeZone;
    use rust_decimal::Decimal;

    use super::*;
    use crate::deepseek;

    #[test]
    fn usage_store_preserves_last_good_deepseek_after_network_failure() {
        let fetched_at = Utc.with_ymd_and_hms(2026, 11, 15, 0, 0, 0).unwrap();
        let ok = deepseek::parse_response(
            r#"{"is_available":true,"balance_infos":[{"currency":"USD","total_balance":"12.34"}]}"#,
            fetched_at,
            None,
            None,
        );

        let store = UsageStore::new();
        store.apply("deepseek", ok);
        assert_eq!(
            store
                .snapshot()
                .last_good_deepseek
                .unwrap()
                .primary()
                .unwrap()
                .total,
            Decimal::from_str("12.34").unwrap()
        );

        store.apply(
            "deepseek",
            ProviderResult::fail(ProviderHealth::NetworkFailed, "http_5xx", None),
        );

        assert_eq!(
            store
                .snapshot()
                .last_good_deepseek
                .unwrap()
                .primary()
                .unwrap()
                .total,
            Decimal::from_str("12.34").unwrap()
        );
    }

    #[test]
    fn backoff_policy_doubles_and_clamps() {
        let normal = Duration::from_secs(300);
        let base = Duration::from_secs(30);
        let max = Duration::from_secs(1800);
        assert_eq!(compute_backoff_delay(0, normal, base, max), normal);
        assert_eq!(compute_backoff_delay(1, normal, base, max), Duration::from_secs(30));
        assert_eq!(compute_backoff_delay(2, normal, base, max), Duration::from_secs(60));
        assert_eq!(compute_backoff_delay(3, normal, base, max), Duration::from_secs(120));
        assert_eq!(compute_backoff_delay(10, normal, base, max), max);
    }
}
