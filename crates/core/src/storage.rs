use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::antigravity::grouper::group_models;
use crate::models::{
    AntigravitySnapshot, BalanceHistoryPoint, BalanceInfo, DeepSeekSnapshot, ModelQuota,
    QuotaBucket, QuotaGroupSummary,
};

// -----------------------------------------------------------------------------
// Settings
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollSettings {
    #[serde(default = "default_deepseek_poll")]
    pub deep_seek: u32,
    #[serde(default = "default_antigravity_poll")]
    pub antigravity: u32,
}

fn default_deepseek_poll() -> u32 {
    300
}
fn default_antigravity_poll() -> u32 {
    30
}

impl Default for PollSettings {
    fn default() -> Self {
        Self {
            deep_seek: 300,
            antigravity: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockSettings {
    #[serde(default = "default_monitor")]
    pub monitor: String,
    #[serde(default)]
    pub offset_x: i32,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_true")]
    pub hide_on_fullscreen: bool,
}

fn default_monitor() -> String {
    "primary".to_string()
}
fn default_opacity() -> f64 {
    0.96
}
fn default_theme() -> String {
    "dark".to_string()
}
fn default_true() -> bool {
    true
}

impl Default for DockSettings {
    fn default() -> Self {
        Self {
            monitor: "primary".to_string(),
            offset_x: 0,
            opacity: 0.96,
            theme: "dark".to_string(),
            hide_on_fullscreen: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertSettings {
    #[serde(default = "default_low_balance", with = "crate::decimal_serde")]
    pub low_balance: Decimal,
    #[serde(default = "default_low_quota")]
    pub low_quota: f64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_low_balance() -> Decimal {
    Decimal::new(20, 1) // 2.0
}
fn default_low_quota() -> f64 {
    0.15
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            low_balance: default_low_balance(),
            low_quota: 0.15,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_schema")]
    pub schema: i32,
    #[serde(default)]
    pub poll_seconds: PollSettings,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default)]
    pub dock: DockSettings,
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default)]
    pub alerts: AlertSettings,
}

fn default_schema() -> i32 {
    1
}
fn default_currency() -> String {
    "USD".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema: 1,
            poll_seconds: PollSettings::default(),
            currency: "USD".to_string(),
            dock: DockSettings::default(),
            start_with_windows: false,
            alerts: AlertSettings::default(),
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        let dir = directory.as_ref();
        let _ = fs::create_dir_all(dir);
        Self {
            path: dir.join("settings.json"),
        }
    }

    pub fn load(&self) -> AppSettings {
        if let Some(s) = Self::try_load_file(&self.path) {
            return s;
        }
        let bak = backup_path(&self.path);
        if let Some(s) = Self::try_load_file(&bak) {
            return s;
        }
        AppSettings::default()
    }

    fn try_load_file(path: &Path) -> Option<AppSettings> {
        let content = fs::read_to_string(path).ok()?;
        if content.trim().is_empty() {
            return None;
        }
        serde_json::from_str(&content).ok()
    }

    pub fn save(&self, settings: &AppSettings) -> Result<(), String> {
        let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
        if self.path.exists() {
            let _ = fs::copy(&self.path, backup_path(&self.path));
        }
        atomic_write(&self.path, json.as_bytes()).map_err(|e| e.to_string())
    }
}

// -----------------------------------------------------------------------------
// Secret Store (DPAPI CurrentUser + legacy XOR migration)
// -----------------------------------------------------------------------------

pub trait SecretStore: Send + Sync {
    fn get_deepseek_api_key(&self) -> Result<Option<String>, String>;
    fn set_deepseek_api_key(&self, api_key: Option<&str>) -> Result<(), String>;
    fn clear(&self);
}

pub struct InMemorySecretStore {
    key: Mutex<Option<String>>,
}

impl InMemorySecretStore {
    pub fn new(initial: Option<String>) -> Self {
        Self {
            key: Mutex::new(initial),
        }
    }
}

impl SecretStore for InMemorySecretStore {
    fn get_deepseek_api_key(&self) -> Result<Option<String>, String> {
        Ok(self.key.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn set_deepseek_api_key(&self, api_key: Option<&str>) -> Result<(), String> {
        *self.key.lock().unwrap_or_else(|e| e.into_inner()) = api_key.map(ToString::to_string);
        Ok(())
    }

    fn clear(&self) {
        *self.key.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

const LEGACY_XOR_KEY: &[u8] = b"ai-usage-dock.v1.secret";

pub struct FileSecretStore {
    path: PathBuf,
}

impl FileSecretStore {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        let dir = directory.as_ref();
        let _ = fs::create_dir_all(dir);
        Self {
            path: dir.join("secret.dat"),
        }
    }

    fn try_legacy_unxor(blob: &[u8]) -> Option<String> {
        let out: Vec<u8> = blob
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ LEGACY_XOR_KEY[i % LEGACY_XOR_KEY.len()])
            .collect();
        let text = String::from_utf8(out).ok()?;
        if text.starts_with("sk-") {
            Some(text)
        } else {
            None
        }
    }
}

impl SecretStore for FileSecretStore {
    fn get_deepseek_api_key(&self) -> Result<Option<String>, String> {
        if let Ok(bytes) = fs::read(&self.path) {
            if !bytes.is_empty() {
                if let Some(plain) = dpapi_unprotect(&bytes) {
                    if !plain.trim().is_empty() {
                        return Ok(Some(plain));
                    }
                }
                if let Some(legacy) = Self::try_legacy_unxor(&bytes) {
                    let _ = self.set_deepseek_api_key(Some(&legacy));
                    return Ok(Some(legacy));
                }
            }
        }

        if let Ok(env_key) = std::env::var("DEEPSEEK_API_KEY") {
            if !env_key.trim().is_empty() {
                return Ok(Some(env_key));
            }
        }
        Ok(None)
    }

    fn set_deepseek_api_key(&self, api_key: Option<&str>) -> Result<(), String> {
        let Some(key) = api_key.filter(|s| !s.is_empty()) else {
            self.clear();
            return Ok(());
        };
        let protected = dpapi_protect(key.as_bytes())?;
        atomic_write(&self.path, &protected).map_err(|e| e.to_string())
    }

    fn clear(&self) {
        if let Ok(meta) = fs::metadata(&self.path) {
            let len = meta.len().min(1024 * 1024) as usize;
            let _ = fs::write(&self.path, vec![0u8; len]);
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("CryptProtectData failed: {e}"))?;
    }

    if output.pbData.is_null() || output.cbData == 0 {
        if !output.pbData.is_null() {
            unsafe {
                let _ = LocalFree(HLOCAL(output.pbData as *mut _));
            }
        }
        return Err("CryptProtectData returned empty blob".to_string());
    }

    let result = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let v = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        v
    };
    Ok(result)
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8]) -> Option<String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
    }

    if output.pbData.is_null() {
        return None;
    }
    if output.cbData == 0 {
        unsafe {
            let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        }
        return Some(String::new());
    }

    let bytes = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let v = slice.to_vec();
        let _ = LocalFree(HLOCAL(output.pbData as *mut _));
        v
    };
    String::from_utf8(bytes).ok()
}

#[cfg(not(windows))]
fn dpapi_protect(_plain: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI secret storage is only supported on Windows".to_string())
}

#[cfg(not(windows))]
fn dpapi_unprotect(_blob: &[u8]) -> Option<String> {
    None
}

// -----------------------------------------------------------------------------
// Cache Store
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct CachedUsage {
    pub deepseek: Option<DeepSeekSnapshot>,
    pub antigravity: Option<AntigravitySnapshot>,
}

impl CachedUsage {
    pub fn has_any(&self) -> bool {
        self.deepseek.is_some() || self.antigravity.is_some()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFile {
    schema: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    deep_seek: Option<CachedDeepSeek>,
    #[serde(skip_serializing_if = "Option::is_none")]
    antigravity: Option<CachedAntigravity>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedDeepSeek {
    fetched_at: DateTime<Utc>,
    is_available: bool,
    balances: Vec<BalanceInfo>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedModel {
    model_id: String,
    family: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_fraction: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reset_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedAntigravity {
    fetched_at: DateTime<Utc>,
    plan_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tier_id: Option<String>,
    models: Vec<CachedModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_groups: Option<Vec<QuotaGroupSummary>>,
}

pub struct CacheStore {
    path: PathBuf,
    gate: Mutex<()>,
}

impl CacheStore {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        let dir = directory.as_ref();
        let _ = fs::create_dir_all(dir);
        Self {
            path: dir.join("cache.json"),
            gate: Mutex::new(()),
        }
    }

    pub fn load(&self) -> CachedUsage {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(content) = fs::read_to_string(&self.path) else {
            return CachedUsage::default();
        };
        if content.trim().is_empty() {
            return CachedUsage::default();
        }
        let Ok(file) = serde_json::from_str::<CacheFile>(&content) else {
            return CachedUsage::default();
        };
        if file.schema != 1 {
            return CachedUsage::default();
        }

        let deepseek = file.deep_seek.and_then(|c| {
            if c.balances.is_empty() {
                None
            } else {
                Some(DeepSeekSnapshot {
                    balances: c.balances,
                    is_available: c.is_available,
                    fetched_at: c.fetched_at,
                    today_spend_estimate: None,
                    recent_history: None,
                })
            }
        });

        let antigravity = file.antigravity.and_then(|c| {
            if c.models.is_empty() {
                return None;
            }
            let models: Vec<ModelQuota> = c
                .models
                .into_iter()
                .map(|m| ModelQuota {
                    model_id: m.model_id,
                    family: m.family,
                    label: m.label,
                    remaining_fraction: m.remaining_fraction,
                    reset_at: m.reset_at,
                })
                .collect();
            let (family_groups, pool_count) = group_models(&models);
            let quota_groups = c.quota_groups.filter(|g| !g.is_empty()).map(|groups| {
                groups
                    .into_iter()
                    .map(|g| QuotaGroupSummary {
                        display_name: g.display_name,
                        buckets: g
                            .buckets
                            .into_iter()
                            .map(|b| QuotaBucket {
                                bucket_id: b.bucket_id,
                                display_name: b.display_name,
                                window: b.window,
                                remaining_fraction: b.remaining_fraction,
                                reset_at: b.reset_at,
                            })
                            .collect(),
                    })
                    .collect()
            });
            Some(AntigravitySnapshot {
                plan_name: c.plan_name,
                tier_id: c.tier_id,
                models,
                family_groups,
                pool_count,
                fetched_at: c.fetched_at,
                quota_groups,
            })
        });

        CachedUsage {
            deepseek,
            antigravity,
        }
    }

    pub fn save(
        &self,
        deepseek: Option<&DeepSeekSnapshot>,
        antigravity: Option<&AntigravitySnapshot>,
    ) {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let file = CacheFile {
            schema: 1,
            deep_seek: deepseek.map(|ds| CachedDeepSeek {
                fetched_at: ds.fetched_at,
                is_available: ds.is_available,
                balances: ds.balances.clone(),
            }),
            antigravity: antigravity.map(|ag| CachedAntigravity {
                fetched_at: ag.fetched_at,
                plan_name: ag.plan_name.clone(),
                tier_id: ag.tier_id.clone(),
                models: ag
                    .models
                    .iter()
                    .map(|m| CachedModel {
                        model_id: m.model_id.clone(),
                        family: m.family.clone(),
                        label: m.label.clone(),
                        remaining_fraction: m.remaining_fraction,
                        reset_at: m.reset_at,
                    })
                    .collect(),
                quota_groups: ag.quota_groups.clone(),
            }),
        };

        if let Ok(json) = serde_json::to_string(&file) {
            let _ = atomic_write(&self.path, json.as_bytes());
        }
    }
}

// -----------------------------------------------------------------------------
// History Store
// -----------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct HistoryLine {
    ts: DateTime<Utc>,
    currency: String,
    #[serde(with = "crate::decimal_serde")]
    total: Decimal,
}

pub struct HistoryStore {
    path: PathBuf,
    gate: Mutex<()>,
}

impl HistoryStore {
    pub fn new(directory: impl AsRef<Path>) -> Self {
        let dir = directory.as_ref();
        let _ = fs::create_dir_all(dir);
        Self {
            path: dir.join("history.jsonl"),
            gate: Mutex::new(()),
        }
    }

    pub fn append(&self, point: &BalanceHistoryPoint) -> Result<(), String> {
        let dto = HistoryLine {
            ts: point.timestamp,
            currency: point.currency.clone(),
            total: point.total,
        };
        let line = serde_json::to_string(&dto).map_err(|e| e.to_string())?;
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| e.to_string())
    }

    pub fn load_recent(&self, cutoff_utc: DateTime<Utc>) -> Vec<BalanceHistoryPoint> {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(file) = File::open(&self.path) else {
            return Vec::new();
        };

        let reader = BufReader::new(file);
        let mut results = Vec::new();
        for line in reader.lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(dto) = serde_json::from_str::<HistoryLine>(&line) {
                if dto.ts >= cutoff_utc {
                    results.push(BalanceHistoryPoint {
                        timestamp: dto.ts,
                        currency: dto.currency,
                        total: dto.total,
                    });
                }
            }
        }
        results
    }

    pub fn prune_older_than(&self, cutoff_utc: DateTime<Utc>) {
        let _guard = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(content) = fs::read_to_string(&self.path) else {
            return;
        };

        let mut kept = Vec::new();
        let mut removed_any = false;
        for line in content.lines() {
            if line.trim().is_empty() {
                removed_any = true;
                continue;
            }
            match serde_json::from_str::<HistoryLine>(line) {
                Ok(dto) if dto.ts >= cutoff_utc => kept.push(line),
                _ => removed_any = true,
            }
        }

        if !removed_any {
            return;
        }

        let mut out = kept.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = atomic_write(&self.path, out.as_bytes());
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".bak");
    PathBuf::from(s)
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp_path = PathBuf::from(tmp);

    {
        let mut f = File::create(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
    }

    if let Err(err) = replace_file_atomic(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(std::iter::once(0)).collect();

    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
    }
}

#[cfg(not(windows))]
fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::Arc;
    use std::thread;

    use chrono::{Duration, TimeZone};

    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir()
            .join("ai-usage-dock-rust-tests")
            .join(format!("{tag}-{}", std::process::id()))
            .join(format!("{}", Utc::now().timestamp_nanos_opt().unwrap_or(0)));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn cache_load_without_file_returns_empty() {
        let dir = temp_dir("cache-empty");
        let store = CacheStore::new(&dir);
        let cached = store.load();
        assert!(!cached.has_any());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_save_and_load_deepseek_roundtrips() {
        let dir = temp_dir("cache-ds");
        let store = CacheStore::new(&dir);
        let fetched_at = Utc.with_ymd_and_hms(2026, 11, 9, 1, 5, 0).unwrap();
        let snap = DeepSeekSnapshot {
            balances: vec![BalanceInfo {
                currency: "USD".into(),
                total: Decimal::from_str("12.34").unwrap(),
                granted: Decimal::from_str("2.34").unwrap(),
                topped_up: Decimal::from_str("10.00").unwrap(),
            }],
            is_available: true,
            fetched_at,
            today_spend_estimate: None,
            recent_history: None,
        };

        store.save(Some(&snap), None);
        let loaded = store.load();
        let ds = loaded.deepseek.unwrap();
        assert_eq!(ds.primary().unwrap().total, Decimal::from_str("12.34").unwrap());
        assert!(ds.is_available);
        assert_eq!(ds.fetched_at, fetched_at);
        assert!(loaded.antigravity.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_save_and_load_antigravity_recomputes_groups() {
        let dir = temp_dir("cache-ag");
        let store = CacheStore::new(&dir);
        let reset = Utc.with_ymd_and_hms(2026, 11, 15, 13, 54, 57).unwrap();
        let reset2 = Utc.with_ymd_and_hms(2026, 11, 9, 21, 0, 0).unwrap();
        let models = vec![
            ModelQuota {
                model_id: "gemini-4-argon-high".into(),
                family: "gemini-4-argon".into(),
                label: "Gemini 4 Argon (High)".into(),
                remaining_fraction: Some(0.87),
                reset_at: Some(reset),
            },
            ModelQuota {
                model_id: "gemini-4-argon-low".into(),
                family: "gemini-4-argon".into(),
                label: "Gemini 4 Argon (Low)".into(),
                remaining_fraction: Some(0.87),
                reset_at: Some(reset),
            },
            ModelQuota {
                model_id: "claude-opus-5-5-high".into(),
                family: "claude-opus-5-5".into(),
                label: "Claude Opus 5.5 (High)".into(),
                remaining_fraction: Some(1.0),
                reset_at: Some(reset2),
            },
        ];
        let (groups, pools) = group_models(&models);
        let quota_groups = vec![QuotaGroupSummary {
            display_name: "Gemini Models".into(),
            buckets: vec![
                QuotaBucket {
                    bucket_id: "gemini-weekly".into(),
                    display_name: "Weekly Limit Remaining".into(),
                    window: "weekly".into(),
                    remaining_fraction: Some(0.82),
                    reset_at: Some(reset),
                },
                QuotaBucket {
                    bucket_id: "gemini-5h".into(),
                    display_name: "Five Hour Limit Remaining".into(),
                    window: "5h".into(),
                    remaining_fraction: Some(1.0),
                    reset_at: Some(reset2),
                },
            ],
        }];
        let snap = AntigravitySnapshot {
            plan_name: "Pro".into(),
            tier_id: Some("g1-pro-tier".into()),
            models,
            family_groups: groups,
            pool_count: pools,
            fetched_at: Utc::now(),
            quota_groups: Some(quota_groups),
        };

        store.save(None, Some(&snap));
        let loaded = store.load();
        let ag = loaded.antigravity.unwrap();
        assert_eq!(ag.plan_name, "Pro");
        assert_eq!(ag.models.len(), 3);
        assert_eq!(ag.family_groups.len(), 2);
        assert_eq!(ag.pool_count, 2);
        assert_eq!(ag.family_groups[0].reset_at.unwrap(), reset);
        let qg = ag.quota_groups.unwrap();
        assert_eq!(qg.len(), 1);
        assert_eq!(qg[0].buckets[0].bucket_id, "gemini-weekly");
        assert!((qg[0].buckets[0].remaining_fraction.unwrap() - 0.82).abs() < 1e-6);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_load_corrupt_file_returns_empty() {
        let dir = temp_dir("cache-corrupt");
        fs::write(dir.join("cache.json"), "{ not json").unwrap();
        let store = CacheStore::new(&dir);
        assert!(!store.load().has_any());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_save_concurrent_calls_remain_valid_json() {
        let dir = temp_dir("cache-conc");
        let store = Arc::new(CacheStore::new(&dir));
        let handles: Vec<_> = (0..12)
            .map(|i| {
                let s = store.clone();
                thread::spawn(move || {
                    let amt = Decimal::from(10 + i);
                    let ds = DeepSeekSnapshot {
                        balances: vec![BalanceInfo {
                            currency: "USD".into(),
                            total: amt,
                            granted: Decimal::ZERO,
                            topped_up: amt,
                        }],
                        is_available: true,
                        fetched_at: Utc::now(),
                        today_spend_estimate: None,
                        recent_history: None,
                    };
                    s.save(Some(&ds), None);
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let loaded = store.load();
        let total = loaded.deepseek.unwrap().primary().unwrap().total;
        assert!(total >= Decimal::from(10) && total <= Decimal::from(21));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_store_prune_older_than_removes_expired() {
        let dir = temp_dir("history");
        let store = HistoryStore::new(&dir);
        let now = Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0).unwrap();
        store
            .append(&BalanceHistoryPoint {
                timestamp: now - Duration::days(45),
                currency: "USD".into(),
                total: Decimal::from_str("20.00").unwrap(),
            })
            .unwrap();
        store
            .append(&BalanceHistoryPoint {
                timestamp: now - Duration::days(10),
                currency: "USD".into(),
                total: Decimal::from_str("15.00").unwrap(),
            })
            .unwrap();
        store
            .append(&BalanceHistoryPoint {
                timestamp: now - Duration::days(1),
                currency: "USD".into(),
                total: Decimal::from_str("12.00").unwrap(),
            })
            .unwrap();

        store.prune_older_than(now - Duration::days(30));
        let remaining = store.load_recent(now - Duration::days(60));
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].total, Decimal::from_str("15.00").unwrap());
        assert_eq!(remaining[1].total, Decimal::from_str("12.00").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_secret_store_dpapi_roundtrip_and_clear() {
        let dir = temp_dir("secret");
        let store = FileSecretStore::new(&dir);
        store.set_deepseek_api_key(Some("sk-test-dpapi-12345")).unwrap();
        // Verify raw file is NOT plaintext
        let raw = fs::read(dir.join("secret.dat")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("sk-test-dpapi-12345"));
        assert_eq!(
            store.get_deepseek_api_key().unwrap().as_deref(),
            Some("sk-test-dpapi-12345")
        );
        store.clear();
        assert!(!dir.join("secret.dat").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_deserializes_csharp_format() {
        let csharp_json = r#"{
          "schema": 1,
          "pollSeconds": { "deepSeek": 300, "antigravity": 30 },
          "pinned": [],
          "currency": "USD",
          "dock": { "monitor": "primary", "offsetX": -250, "opacity": 0.96, "theme": "dark", "hideOnFullscreen": true },
          "startWithWindows": true,
          "alerts": { "lowBalance": 2.0, "lowQuota": 0.15, "enabled": true }
        }"#;
        let parsed: AppSettings = serde_json::from_str(csharp_json).unwrap();
        assert_eq!(parsed.poll_seconds.deep_seek, 300);
        assert_eq!(parsed.dock.offset_x, -250);
        assert!(parsed.start_with_windows);
        assert_eq!(parsed.alerts.low_balance, Decimal::from_str("2.0").unwrap());
    }
}
