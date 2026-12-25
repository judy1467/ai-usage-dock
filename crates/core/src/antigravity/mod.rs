pub mod adapter;
pub mod discovery;
pub mod grouper;
pub mod windows;

pub use adapter::{parse_quota_summary, parse_response, AntigravityAdapter, ANTIGRAVITY_PROVIDER_ID};
pub use discovery::{
    AntigravityDiscovery, AntigravityDiscoveryResult, AntigravityEndpoint,
    AntigravityProcessDiscovery,
};
pub use grouper::{clean_family_display_name, extract_family, group_models};
pub use windows::{format_pair, format_percent, from_group, resolve_windows, QuotaWindowPair};
