use std::collections::{HashMap, HashSet};

use crate::models::{ModelQuota, ModelQuotaGroup};

const TIERS: [&str; 4] = ["xhigh", "high", "medium", "low"];

fn strip_trailing_tier_id(s: &str) -> &str {
    let lower = s.to_ascii_lowercase();
    for tier in TIERS {
        let suffix = format!("-{tier}");
        if lower.ends_with(&suffix) {
            return &s[..s.len() - suffix.len()];
        }
    }
    s
}

fn strip_trailing_tier_label(s: &str) -> &str {
    let trimmed = s.trim_end();
    if !trimmed.ends_with(')') {
        return s;
    }
    let Some(open) = trimmed.rfind('(') else {
        return s;
    };
    let inside = trimmed[open + 1..trimmed.len() - 1].to_ascii_lowercase();
    if TIERS.contains(&inside.as_str()) {
        trimmed[..open].trim_end()
    } else {
        s
    }
}

fn extract_tier(value: Option<&str>) -> Option<&'static str> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    for tier in TIERS {
        if lower.ends_with(&format!("-{tier}")) || lower.ends_with(&format!("({tier})")) {
            return Some(tier);
        }
    }
    None
}

pub fn extract_family(model_id: Option<&str>, label: Option<&str>) -> String {
    let trimmed_id = model_id.map(str::trim).unwrap_or("");
    if !trimmed_id.is_empty() && !trimmed_id.to_ascii_uppercase().starts_with("MODEL_") {
        let lower = trimmed_id.to_ascii_lowercase();
        return strip_trailing_tier_id(&lower).to_string();
    }

    let Some(lbl) = label.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };

    let no_paren = strip_trailing_tier_label(lbl);
    let no_id = strip_trailing_tier_id(no_paren);
    let mut slug = no_id
        .trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");

    if slug.starts_with("claude-") {
        slug = slug.replace('.', "-");
    }

    slug
}

pub fn clean_family_display_name(label: &str, fallback_family: &str) -> String {
    if label.trim().is_empty() {
        return fallback_family.to_string();
    }
    let cleaned = strip_trailing_tier_label(label).trim();
    if cleaned.is_empty() {
        fallback_family.to_string()
    } else {
        cleaned.to_string()
    }
}

fn tier_order(model: &ModelQuota) -> u8 {
    let tier = extract_tier(Some(&model.model_id)).or_else(|| extract_tier(Some(&model.label)));
    match tier {
        Some("xhigh") => 0,
        Some("high") => 1,
        Some("medium") => 2,
        Some("low") => 3,
        _ => 4,
    }
}

pub fn group_models(models: &[ModelQuota]) -> (Vec<ModelQuotaGroup>, usize) {
    if models.is_empty() {
        return (Vec::new(), 0);
    }

    let mut pool_keys: HashSet<(i64, Option<i64>)> = HashSet::new();
    for m in models {
        if let Some(remaining) = m.remaining_fraction {
            let rounded = (remaining * 1_000_000.0).round() as i64;
            let reset_nanos = m.reset_at.map(|r| r.timestamp_millis());
            pool_keys.insert((rounded, reset_nanos));
        }
    }

    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, (String, Vec<ModelQuota>)> = HashMap::new();

    for m in models {
        let lower_key = m.family.to_ascii_lowercase();
        let entry = grouped.entry(lower_key.clone()).or_insert_with(|| {
            order.push(lower_key);
            (m.family.clone(), Vec::new())
        });
        entry.1.push(m.clone());
    }

    let mut groups = Vec::with_capacity(order.len());
    for key in order {
        let (family_key, mut family_models) = grouped.remove(&key).unwrap();
        family_models.sort_by_key(tier_order);

        let representative = family_models
            .iter()
            .find(|m| m.remaining_fraction.is_some())
            .unwrap_or(&family_models[0])
            .clone();

        let display_name = clean_family_display_name(&representative.label, &family_key);

        groups.push(ModelQuotaGroup {
            family: family_key,
            display_name,
            remaining_fraction: representative.remaining_fraction,
            reset_at: representative.reset_at,
            models: family_models,
        });
    }

    (groups, pool_keys.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_xhigh_variants_into_same_family() {
        let models = vec![
            ModelQuota {
                model_id: "gemini-4-neon-low".into(),
                family: extract_family(Some("gemini-4-neon-low"), Some("Gemini Neon (Low)")),
                label: "Gemini Neon (Low)".into(),
                remaining_fraction: Some(0.9),
                reset_at: None,
            },
            ModelQuota {
                model_id: "gemini-4-neon-high".into(),
                family: extract_family(Some("gemini-4-neon-high"), Some("Gemini Neon (High)")),
                label: "Gemini Neon (High)".into(),
                remaining_fraction: Some(0.9),
                reset_at: None,
            },
            ModelQuota {
                model_id: "gemini-4-neon-xhigh".into(),
                family: extract_family(Some("gemini-4-neon-xhigh"), Some("Gemini Neon (XHigh)")),
                label: "Gemini Neon (XHigh)".into(),
                remaining_fraction: Some(0.9),
                reset_at: None,
            },
        ];

        let (groups, _) = group_models(&models);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].family, "gemini-4-neon");
        assert_eq!(groups[0].display_name, "Gemini Neon");
        assert_eq!(groups[0].models[0].model_id, "gemini-4-neon-xhigh");
    }
}
