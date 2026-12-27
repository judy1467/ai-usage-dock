use crate::models::{AntigravitySnapshot, QuotaBucket, QuotaGroupSummary};

#[derive(Debug, Clone, Default)]
pub struct QuotaWindowPair {
    pub session: Option<QuotaBucket>,
    pub weekly: Option<QuotaBucket>,
}

impl QuotaWindowPair {
    pub fn has_any(&self) -> bool {
        self.session.is_some() || self.weekly.is_some()
    }

    pub fn effective(&self) -> Option<f64> {
        match (
            self.session.as_ref().and_then(|b| b.remaining_fraction),
            self.weekly.as_ref().and_then(|b| b.remaining_fraction),
        ) {
            (Some(s), Some(w)) => Some(s.min(w)),
            (None, Some(w)) => Some(w),
            (Some(s), None) => Some(s),
            (None, None) => None,
        }
    }

    /// Returns the 5-hour session remaining fraction for progress bars,
    /// falling back to weekly only when no 5-hour bucket exists.
    pub fn session_primary(&self) -> Option<f64> {
        self.session
            .as_ref()
            .and_then(|b| b.remaining_fraction)
            .or_else(|| self.weekly.as_ref().and_then(|b| b.remaining_fraction))
    }
}

pub fn resolve_windows(
    snapshot: Option<&AntigravitySnapshot>,
    family: Option<&str>,
) -> QuotaWindowPair {
    let Some(groups) = snapshot.and_then(|s| s.quota_groups.as_deref()) else {
        return QuotaWindowPair::default();
    };
    let Some(family) = family.filter(|f| !f.trim().is_empty()) else {
        return QuotaWindowPair::default();
    };
    if groups.is_empty() {
        return QuotaWindowPair::default();
    }

    let key = family.to_ascii_lowercase();
    let group = if key.contains("argon") {
        groups.iter().find(|g| {
            g.buckets
                .iter()
                .any(|b| b.bucket_id.to_ascii_lowercase().contains("argon"))
        })
    } else if key.starts_with("gemini") {
        groups.iter().find(|g| {
            g.buckets.iter().any(|b| {
                let id = b.bucket_id.to_ascii_lowercase();
                id.starts_with("gemini-") && !id.contains("argon")
            })
        })
    } else {
        groups.iter().find(|g| {
            g.buckets
                .iter()
                .any(|b| b.bucket_id.to_ascii_lowercase().starts_with("3p-"))
        })
    };

    from_group(group)
}

pub fn from_group(group: Option<&QuotaGroupSummary>) -> QuotaWindowPair {
    let Some(group) = group else {
        return QuotaWindowPair::default();
    };

    let session = group
        .buckets
        .iter()
        .find(|b| b.window.eq_ignore_ascii_case("5h"))
        .cloned();
    let weekly = group
        .buckets
        .iter()
        .find(|b| b.window.eq_ignore_ascii_case("weekly"))
        .cloned();

    QuotaWindowPair { session, weekly }
}

pub fn format_percent(fraction: Option<f64>) -> String {
    match fraction {
        Some(v) => format!("{:.0}%", v * 100.0),
        None => "–".to_string(),
    }
}

pub fn format_pair(pair: &QuotaWindowPair) -> String {
    format!(
        "{} / {}",
        format_percent(pair.session.as_ref().and_then(|b| b.remaining_fraction)),
        format_percent(pair.weekly.as_ref().and_then(|b| b.remaining_fraction)),
    )
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;
    use crate::antigravity::adapter::parse_quota_summary;

    const SUMMARY_JSON: &str = r#"
    {"response":{"groups":[
      {"displayName":"Gemini Models","buckets":[
         {"bucketId":"gemini-weekly","displayName":"Weekly Limit Remaining","window":"weekly","remainingFraction":0.8161635,"resetTime":"2026-11-15T13:55:18Z"},
         {"bucketId":"gemini-5h","displayName":"Five Hour Limit Remaining","window":"5h","remainingFraction":1,"resetTime":"2026-11-10T16:23:25Z"}]},
      {"displayName":"Claude and GPT models","buckets":[
         {"bucketId":"3p-weekly","displayName":"Weekly Limit Remaining","window":"weekly","remainingFraction":0.4947604,"resetTime":"2026-11-16T13:09:18Z"},
         {"bucketId":"3p-5h","displayName":"Five Hour Limit Remaining","window":"5h","remainingFraction":1,"resetTime":"2026-11-10T16:23:25Z"}]},
      {"displayName":"Gemini 4 Argon","buckets":[
         {"bucketId":"gemini-argon-wtu-weekly","displayName":"Gemini 4 Argon Weekly Limit","window":"weekly","remainingFraction":0.0027796,"resetTime":"2026-11-15T13:54:57Z"}]}
    ]}}
    "#;

    #[test]
    fn parse_quota_summary_reads_groups_and_buckets() {
        let groups = parse_quota_summary(SUMMARY_JSON);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].buckets.len(), 2);
        assert_eq!(groups[0].buckets[0].bucket_id, "gemini-weekly");
        assert_eq!(groups[0].buckets[0].window, "weekly");
        assert!((groups[0].buckets[0].remaining_fraction.unwrap() - 0.8161635).abs() < 1e-6);
        assert_eq!(
            groups[0].buckets[0].reset_at.unwrap(),
            Utc.with_ymd_and_hms(2026, 11, 15, 13, 55, 18).unwrap()
        );
    }

    #[test]
    fn parse_quota_summary_malformed_returns_empty() {
        assert!(parse_quota_summary("{ not json").is_empty());
        assert!(parse_quota_summary("{}").is_empty());
    }

    #[test]
    fn resolve_maps_families_to_pools() {
        let snapshot = AntigravitySnapshot {
            plan_name: "Pro".into(),
            tier_id: None,
            models: vec![],
            family_groups: vec![],
            pool_count: 0,
            fetched_at: Utc::now(),
            quota_groups: Some(parse_quota_summary(SUMMARY_JSON)),
        };

        let flash = resolve_windows(Some(&snapshot), Some("gemini-3.8-flash"));
        assert!((flash.session.as_ref().unwrap().remaining_fraction.unwrap() - 1.0).abs() < 1e-6);
        assert!((flash.weekly.as_ref().unwrap().remaining_fraction.unwrap() - 0.8161635).abs() < 1e-6);
        assert_eq!(format_pair(&flash), "100% / 82%");
        assert!((flash.effective().unwrap() - 0.8161635).abs() < 1e-6);
        assert!((flash.session_primary().unwrap() - 1.0).abs() < 1e-6);

        let claude = resolve_windows(Some(&snapshot), Some("claude-opus-5-5"));
        assert_eq!(format_pair(&claude), "100% / 49%");
        assert!((claude.session_primary().unwrap() - 1.0).abs() < 1e-6);

        let argon = resolve_windows(Some(&snapshot), Some("gemini-4-argon"));
        assert!(argon.session.is_none());
        assert_eq!(format_pair(&argon), "– / 0%");
        assert!((argon.effective().unwrap() - 0.0027796).abs() < 1e-6);
        assert!((argon.session_primary().unwrap() - 0.0027796).abs() < 1e-6);
    }

    #[test]
    fn resolve_without_summary_returns_empty_pair() {
        let snapshot = AntigravitySnapshot {
            plan_name: "Pro".into(),
            tier_id: None,
            models: vec![],
            family_groups: vec![],
            pool_count: 0,
            fetched_at: Utc::now(),
            quota_groups: None,
        };
        let pair = resolve_windows(Some(&snapshot), Some("gemini-4-argon"));
        assert!(!pair.has_any());
        assert!(pair.effective().is_none());
        assert_eq!(format_pair(&pair), "– / –");
    }

    #[test]
    fn from_group_extracts_windows() {
        let groups = parse_quota_summary(SUMMARY_JSON);
        let gemini = from_group(Some(&groups[0]));
        assert!(gemini.has_any());
        assert_eq!(format_pair(&gemini), "100% / 82%");

        let empty = from_group(None);
        assert!(!empty.has_any());
        assert!(empty.effective().is_none());
        assert!(empty.session_primary().is_none());
    }
}
