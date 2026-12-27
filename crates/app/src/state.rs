use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ai_usage_dock_core::antigravity::{
    format_pair, from_group, resolve_windows, AntigravityAdapter, AntigravityProcessDiscovery,
    ANTIGRAVITY_PROVIDER_ID,
};
use ai_usage_dock_core::deepseek::{calculate_today_spend, DeepSeekAdapter, DEEPSEEK_PROVIDER_ID};
use ai_usage_dock_core::http::WinHttpTransport;
use ai_usage_dock_core::models::{
    AntigravitySnapshot, BalanceHistoryPoint, ModelQuotaGroup, ProviderHealth, ProviderResult,
    ProviderSnapshot, QuotaGroupSummary,
};
use ai_usage_dock_core::scheduling::{
    compute_backoff_delay, overall_health_from_state, UsageSnapshotState, UsageStore,
};
use ai_usage_dock_core::storage::{
    AppSettings, CacheStore, FileSecretStore, HistoryStore, SettingsStore,
};
use chrono::{Duration as ChronoDuration, Local, Utc};
use rust_decimal::Decimal;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW, WM_APP};

pub const WM_APP_DATA_UPDATED: u32 = WM_APP + 1;
pub const WM_APP_TRAY: u32 = WM_APP + 2;
pub const WM_APP_BALLOON: u32 = WM_APP + 3;
pub const WM_APP_RECREATE_DOCK: u32 = WM_APP + 4;
pub const WM_APP_CLOSE_FLYOUT: u32 = WM_APP + 5;
pub const WM_APP_SETTINGS_SAVED: u32 = WM_APP + 6;

#[derive(Debug, Clone)]
pub struct TileViewModel {
    pub label: String,
    pub value: String,
    pub percent: f64,
    pub bar_color_rgb: u32,
}

#[derive(Debug, Clone)]
pub struct DockViewModel {
    pub deepseek_text: String,
    pub visible_tiles: usize,
    pub tiles: [TileViewModel; 3],
    pub target_width_dip: i32,
    pub status_dot_rgb: u32,
    pub has_error_border: bool,
    pub tooltip: String,
}

struct AlertRuntime {
    balance_alert_armed: bool,
    alerted_families: HashSet<String>,
}

pub struct AppState {
    pub settings_store: SettingsStore,
    pub secret_store: Arc<FileSecretStore>,
    pub history_store: HistoryStore,
    pub cache_store: CacheStore,
    pub usage_store: UsageStore,
    pub deepseek: DeepSeekAdapter,
    pub antigravity: AntigravityAdapter,
    pub settings: Mutex<AppSettings>,
    refreshing_deepseek: AtomicBool,
    refreshing_antigravity: AtomicBool,
    ds_consecutive_failures: AtomicU32,
    ds_next_interval_ms: AtomicU32,
    alerts: Mutex<AlertRuntime>,
    pending_balloons: Mutex<Vec<(String, String)>>,
    pub update_queued: AtomicBool,
    pub ui_hwnd: AtomicIsize,
    pub exiting: AtomicBool,
}

impl AppState {
    pub fn new(app_dir: PathBuf) -> Arc<Self> {
        let settings_store = SettingsStore::new(&app_dir);
        let secret_store = Arc::new(FileSecretStore::new(&app_dir));
        let history_store = HistoryStore::new(&app_dir);
        let cache_store = CacheStore::new(&app_dir);
        let settings = settings_store.load();

        let transport = Arc::new(WinHttpTransport);
        let deepseek = DeepSeekAdapter::new(transport.clone(), secret_store.clone());
        let discovery = Arc::new(AntigravityProcessDiscovery::new(transport.clone()));
        let antigravity = AntigravityAdapter::new(transport, discovery);

        let ds_interval = clamp_deepseek_secs(settings.poll_seconds.deep_seek) * 1000;

        Arc::new(Self {
            settings_store,
            secret_store,
            history_store,
            cache_store,
            usage_store: UsageStore::new(),
            deepseek,
            antigravity,
            settings: Mutex::new(settings),
            refreshing_deepseek: AtomicBool::new(false),
            refreshing_antigravity: AtomicBool::new(false),
            ds_consecutive_failures: AtomicU32::new(0),
            ds_next_interval_ms: AtomicU32::new(ds_interval),
            alerts: Mutex::new(AlertRuntime {
                balance_alert_armed: true,
                alerted_families: HashSet::new(),
            }),
            pending_balloons: Mutex::new(Vec::new()),
            update_queued: AtomicBool::new(false),
            ui_hwnd: AtomicIsize::new(0),
            exiting: AtomicBool::new(false),
        })
    }

    pub fn settings(&self) -> AppSettings {
        self.settings.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn reload_settings(&self) -> AppSettings {
        let loaded = self.settings_store.load();
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = loaded.clone();
        self.ds_next_interval_ms
            .store(clamp_deepseek_secs(loaded.poll_seconds.deep_seek) * 1000, Ordering::SeqCst);
        loaded
    }

    pub fn preferred_currency(&self) -> String {
        let c = self.settings().currency;
        if c.trim().is_empty() {
            "USD".to_string()
        } else {
            c
        }
    }

    pub fn antigravity_interval(&self) -> Duration {
        Duration::from_secs(clamp_antigravity_secs(self.settings().poll_seconds.antigravity) as u64)
    }

    pub fn deepseek_interval(&self) -> Duration {
        Duration::from_secs(clamp_deepseek_secs(self.settings().poll_seconds.deep_seek) as u64)
    }

    pub fn deepseek_timer_ms(&self) -> u32 {
        self.ds_next_interval_ms.load(Ordering::SeqCst).max(30_000)
    }

    pub fn restore_cached_snapshots(&self) {
        let cached = self.cache_store.load();
        let pref_currency = self.preferred_currency();

        if let Some(mut ds) = cached.deepseek {
            if let Some(selected) = ds.get_by_currency(&pref_currency) {
                let history = self
                    .history_store
                    .load_recent(Utc::now() - ChronoDuration::days(7));
                let spend = calculate_today_spend(&history, Local::now().fixed_offset(), &selected.currency);
                ds.today_spend_estimate = Some(spend);
            }
            let fetched_at = ds.fetched_at;
            self.usage_store.apply(
                DEEPSEEK_PROVIDER_ID,
                ProviderResult {
                    snapshot: Some(ProviderSnapshot {
                        provider_id: DEEPSEEK_PROVIDER_ID.to_string(),
                        deepseek: Some(ds),
                        antigravity: None,
                        fetched_at,
                    }),
                    health: ProviderHealth::Stale,
                    error_code: None,
                    error_detail: None,
                },
            );
        }

        if let Some(ag) = cached.antigravity {
            let fetched_at = ag.fetched_at;
            self.usage_store.apply(
                ANTIGRAVITY_PROVIDER_ID,
                ProviderResult {
                    snapshot: Some(ProviderSnapshot {
                        provider_id: ANTIGRAVITY_PROVIDER_ID.to_string(),
                        deepseek: None,
                        antigravity: Some(ag),
                        fetched_at,
                    }),
                    health: ProviderHealth::Stale,
                    error_code: None,
                    error_detail: None,
                },
            );
        }
    }

    pub fn spawn_prune_history(self: &Arc<Self>) {
        let state = Arc::clone(self);
        std::thread::spawn(move || {
            state
                .history_store
                .prune_older_than(Utc::now() - ChronoDuration::days(30));
        });
    }

    pub fn spawn_refresh_all(self: &Arc<Self>) {
        self.ds_consecutive_failures.store(0, Ordering::SeqCst);
        self.ds_next_interval_ms.store(
            self.deepseek_interval().as_millis() as u32,
            Ordering::SeqCst,
        );
        self.spawn_refresh_deepseek();
        self.spawn_refresh_antigravity();
    }

    pub fn spawn_refresh_deepseek(self: &Arc<Self>) {
        if self
            .refreshing_deepseek
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let state = Arc::clone(self);
        std::thread::spawn(move || {
            let mut result = state.deepseek.fetch();
            let pref = state.preferred_currency();

            if let Some(ref mut snap) = result.snapshot {
                if let Some(ref mut ds) = snap.deepseek {
                    if let Some(selected) = ds.get_by_currency(&pref) {
                        let _ = state.history_store.append(&BalanceHistoryPoint {
                            timestamp: ds.fetched_at,
                            currency: selected.currency.clone(),
                            total: selected.total,
                        });
                        let history = state
                            .history_store
                            .load_recent(Utc::now() - ChronoDuration::days(7));
                        let spend = calculate_today_spend(
                            &history,
                            Local::now().fixed_offset(),
                            &selected.currency,
                        );
                        ds.today_spend_estimate = Some(spend);
                    }
                    state.ds_consecutive_failures.store(0, Ordering::SeqCst);
                    state.ds_next_interval_ms.store(
                        state.deepseek_interval().as_millis() as u32,
                        Ordering::SeqCst,
                    );
                }
            } else if result.health == ProviderHealth::NetworkFailed {
                let fails = state.ds_consecutive_failures.fetch_add(1, Ordering::SeqCst) + 1;
                let delay = compute_backoff_delay(
                    fails,
                    state.deepseek_interval(),
                    Duration::from_secs(30),
                    Duration::from_secs(1800),
                );
                state
                    .ds_next_interval_ms
                    .store(delay.as_millis() as u32, Ordering::SeqCst);
            }

            state.usage_store.apply(DEEPSEEK_PROVIDER_ID, result);
            let snap = state.usage_store.snapshot();
            state.cache_store.save(
                snap.last_good_deepseek.as_ref(),
                snap.last_good_antigravity.as_ref(),
            );
            state.evaluate_alerts(&snap);
            state.refreshing_deepseek.store(false, Ordering::SeqCst);
            state.notify_ui(WM_APP_DATA_UPDATED);
        });
    }

    pub fn spawn_refresh_antigravity(self: &Arc<Self>) {
        if self
            .refreshing_antigravity
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let state = Arc::clone(self);
        std::thread::spawn(move || {
            let res = state.antigravity.fetch();
            state.usage_store.apply(ANTIGRAVITY_PROVIDER_ID, res);
            let snap = state.usage_store.snapshot();
            state.cache_store.save(
                snap.last_good_deepseek.as_ref(),
                snap.last_good_antigravity.as_ref(),
            );
            state.evaluate_alerts(&snap);
            state.refreshing_antigravity.store(false, Ordering::SeqCst);
            state.notify_ui(WM_APP_DATA_UPDATED);
        });
    }

    pub fn is_refreshing(&self) -> bool {
        self.refreshing_deepseek.load(Ordering::SeqCst)
            || self.refreshing_antigravity.load(Ordering::SeqCst)
    }

    pub fn drain_balloons(&self) -> Vec<(String, String)> {
        let mut q = self
            .pending_balloons
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *q)
    }

    fn push_balloon(&self, title: impl Into<String>, text: impl Into<String>) {
        self.pending_balloons
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((title.into(), text.into()));
        self.post_to_ui(WM_APP_BALLOON);
    }

    pub fn notify_ui(&self, msg: u32) {
        if msg == WM_APP_DATA_UPDATED
            && self
                .update_queued
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        self.post_to_ui(msg);
    }

    fn post_to_ui(&self, msg: u32) {
        let raw = self.ui_hwnd.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut _);
            unsafe {
                if IsWindow(hwnd).as_bool() {
                    let _ = PostMessageW(hwnd, msg, WPARAM(0), LPARAM(0));
                } else if msg == WM_APP_DATA_UPDATED {
                    self.update_queued.store(false, Ordering::SeqCst);
                }
            }
        } else if msg == WM_APP_DATA_UPDATED {
            self.update_queued.store(false, Ordering::SeqCst);
        }
    }

    fn evaluate_alerts(&self, snap: &UsageSnapshotState) {
        let settings = self.settings();
        if !settings.alerts.enabled {
            return;
        }
        let pref = self.preferred_currency();
        let mut runtime = self.alerts.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(ds) = &snap.last_good_deepseek {
            if let Some(bal) = ds.get_by_currency(&pref) {
                let rearm = settings.alerts.low_balance * Decimal::new(12, 1);
                if bal.total < settings.alerts.low_balance && runtime.balance_alert_armed {
                    runtime.balance_alert_armed = false;
                    self.push_balloon("DeepSeek 잔액 부족", format!("현재 잔액 {}", bal.format_total()));
                } else if bal.total > rearm {
                    runtime.balance_alert_armed = true;
                }
            }
        }

        if let Some(ag) = &snap.last_good_antigravity {
            if let Some(qgroups) = ag.quota_groups.as_deref().filter(|g| !g.is_empty()) {
                for g in qgroups {
                    if let Some(val) = from_group(Some(g)).effective() {
                        let key = g.display_name.to_ascii_lowercase();
                        if val < settings.alerts.low_quota && runtime.alerted_families.insert(key.clone()) {
                            self.push_balloon(
                                "안티그래비티 쿼터 부족",
                                format!("{} {:.0}% 남음", g.display_name, val * 100.0),
                            );
                        } else if val > settings.alerts.low_quota * 1.2 {
                            runtime.alerted_families.remove(&key);
                        }
                    }
                }
            } else {
                for g in &ag.family_groups {
                    if let Some(val) = g.remaining_fraction {
                        let key = g.family.to_ascii_lowercase();
                        if val < settings.alerts.low_quota && runtime.alerted_families.insert(key.clone()) {
                            self.push_balloon(
                                "안티그래비티 쿼터 부족",
                                format!("{} {:.0}% 남음", g.display_name, val * 100.0),
                            );
                        } else if val > settings.alerts.low_quota * 1.2 {
                            runtime.alerted_families.remove(&key);
                        }
                    }
                }
            }
        }
    }

    pub fn build_dock_view_model(&self) -> DockViewModel {
        let snap = self.usage_store.snapshot();
        let pref = self.preferred_currency();

        let deepseek_text = snap
            .last_good_deepseek
            .as_ref()
            .and_then(|d| d.get_by_currency(&pref))
            .map(|b| b.format_total())
            .unwrap_or_else(|| match snap.deepseek_result.as_ref().and_then(|r| r.error_code.as_deref()) {
                Some("key_missing") => "키 설정".to_string(),
                Some("http_401") => "키 오류".to_string(),
                _ => "$--.--".to_string(),
            });

        let quota_groups = snap
            .last_good_antigravity
            .as_ref()
            .and_then(|a| a.quota_groups.as_deref())
            .filter(|g| !g.is_empty());

        const SLOT_COUNT: usize = 3;
        const TILE_WIDTH: i32 = 98;
        const BASE_WIDTH: i32 = 428;

        let (visible_tiles, tiles) = if let Some(qgroups) = quota_groups {
            let vis = qgroups.len().clamp(1, SLOT_COUNT);
            let t = [
                bind_quota_group_tile(qgroups.first()),
                bind_quota_group_tile(qgroups.get(1)),
                bind_quota_group_tile(qgroups.get(2)),
            ];
            (vis, t)
        } else {
            let fgroups = snap
                .last_good_antigravity
                .as_ref()
                .map(|a| a.family_groups.as_slice());
            let vis = match fgroups {
                Some(g) if !g.is_empty() => g.len().clamp(1, SLOT_COUNT),
                _ => 2,
            };
            let t = [
                bind_legacy_tile(fgroups.and_then(|g| g.first()), snap.last_good_antigravity.as_ref()),
                bind_legacy_tile(fgroups.and_then(|g| g.get(1)), snap.last_good_antigravity.as_ref()),
                bind_legacy_tile(fgroups.and_then(|g| g.get(2)), snap.last_good_antigravity.as_ref()),
            ];
            (vis, t)
        };

        let target_width_dip = BASE_WIDTH - TILE_WIDTH * ((SLOT_COUNT - visible_tiles) as i32);

        let mut tip_parts = vec![deepseek_text.clone(), tiles[0].value.clone()];
        if visible_tiles >= 2 {
            tip_parts.push(tiles[1].value.clone());
        }
        if visible_tiles >= 3 {
            tip_parts.push(tiles[2].value.clone());
        }
        let tooltip = format!("AI Usage Dock · {}", tip_parts.join(" · "));

        let ag_working = snap.last_good_antigravity.is_some();
        let ds_key_missing = snap
            .deepseek_result
            .as_ref()
            .and_then(|r| r.error_code.as_deref())
            == Some("key_missing");

        let health = if ds_key_missing && ag_working {
            snap.antigravity_result
                .as_ref()
                .map(|r| r.health)
                .unwrap_or(ProviderHealth::Ok)
        } else {
            overall_health_from_state(
                &snap,
                Utc::now(),
                self.deepseek_interval(),
                self.antigravity_interval(),
            )
        };

        let status_dot_rgb = match health {
            ProviderHealth::Ok => 0x3FB950,
            ProviderHealth::Stale => 0xE3A028,
            ProviderHealth::AppDown => 0xF0763A,
            _ => 0xF85149,
        };

        let has_error_border = matches!(
            health,
            ProviderHealth::AuthFailed | ProviderHealth::ParseFailed | ProviderHealth::NetworkFailed
        );

        DockViewModel {
            deepseek_text,
            visible_tiles,
            tiles,
            target_width_dip,
            status_dot_rgb,
            has_error_border,
            tooltip,
        }
    }
}

fn clamp_deepseek_secs(v: u32) -> u32 {
    v.clamp(30, 86400)
}

fn clamp_antigravity_secs(v: u32) -> u32 {
    v.clamp(5, 3600)
}

pub fn shorten_display_name(name: &str) -> &str {
    match name {
        "Claude and GPT models" => "Claude & GPT",
        "Gemini 4 Argon" | "gemini-4-argon" => "Gemini 4",
        "Gemini 3.8 Flash" | "gemini-3.8-flash" => "Flash 3.8",
        "Claude Opus 5.5" | "claude-opus-5-5" => "Claude Opus",
        "Claude Sonnet 5.5" | "claude-sonnet-5-5" => "Claude Sonnet",
        "GPT-OSS 120B" | "gpt-oss-120b" => "GPT-OSS",
        _ => name,
    }
}

pub fn color_for_percent(pct: f64) -> u32 {
    if pct < 15.0 {
        0xF85149
    } else if pct < 40.0 {
        0xE3A028
    } else {
        0x3FB950
    }
}

fn bind_quota_group_tile(group: Option<&QuotaGroupSummary>) -> TileViewModel {
    let Some(g) = group else {
        return TileViewModel {
            label: "—".to_string(),
            value: "—".to_string(),
            percent: 0.0,
            bar_color_rgb: 0xF85149,
        };
    };

    let pair = from_group(Some(g));
    let value = if pair.has_any() {
        format_pair(&pair)
    } else {
        "—".to_string()
    };

    let (percent, bar_color_rgb) = match pair.session_primary() {
        Some(f) => {
            let p = (f * 100.0).clamp(0.0, 100.0);
            (p, color_for_percent(p))
        }
        None => (0.0, 0xF85149),
    };

    TileViewModel {
        label: shorten_display_name(&g.display_name).to_string(),
        value,
        percent,
        bar_color_rgb,
    }
}

fn bind_legacy_tile(
    group: Option<&ModelQuotaGroup>,
    snapshot: Option<&AntigravitySnapshot>,
) -> TileViewModel {
    let display = group.map(|g| g.display_name.as_str()).unwrap_or("—");
    let pair = resolve_windows(snapshot, group.map(|g| g.family.as_str()));

    let (value, primary) = if pair.has_any() {
        (format_pair(&pair), pair.session_primary())
    } else if let Some(legacy) = group.and_then(|g| g.remaining_fraction) {
        (format!("{:.0}% / –", legacy * 100.0), Some(legacy))
    } else {
        ("—".to_string(), None)
    };

    let (percent, bar_color_rgb) = match primary {
        Some(f) => {
            let p = (f * 100.0).clamp(0.0, 100.0);
            (p, color_for_percent(p))
        }
        None => (0.0, 0xF85149),
    };

    TileViewModel {
        label: shorten_display_name(display).to_string(),
        value,
        percent,
        bar_color_rgb,
    }
}
