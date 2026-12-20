using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Media;
using AiUsageDock.App.Interop;
using AiUsageDock.Core.Models;
using AiUsageDock.Core.Providers.Antigravity;
using AiUsageDock.Core.Providers.DeepSeek;

namespace AiUsageDock.App
{
    public partial class MainWindow
    {
        private static readonly Brush LowBrush = Freeze(new SolidColorBrush(Color.FromRgb(0xF8, 0x51, 0x49)));
        private static readonly Brush MidBrush = Freeze(new SolidColorBrush(Color.FromRgb(0xE3, 0xA0, 0x28)));
        private static readonly Brush HighBrush = Freeze(new SolidColorBrush(Color.FromRgb(0x3F, 0xB9, 0x50)));
        private static readonly Brush DockBgNormalBrush = Freeze(new SolidColorBrush(Color.FromRgb(0x15, 0x18, 0x21)));
        private static readonly Brush DockBgHoverBrush = Freeze(new SolidColorBrush(Color.FromRgb(0x1C, 0x21, 0x2E)));
        private static readonly Brush DockBorderNormalBrush = Freeze(new SolidColorBrush(Color.FromRgb(0x30, 0x38, 0x4A)));
        private static readonly Brush DockBorderHoverBrush = Freeze(new SolidColorBrush(Color.FromRgb(0x43, 0x4F, 0x68)));
        private static readonly Brush DockBorderErrorBrush = Freeze(new SolidColorBrush(Color.FromRgb(0xF8, 0x51, 0x49)));
        private static readonly Brush StatusDownBrush = Freeze(new SolidColorBrush(Color.FromRgb(0xF0, 0x76, 0x3A)));
        private DateTimeOffset _flyoutClosedUtc;

        private static SolidColorBrush Freeze(SolidColorBrush brush)
        {
            brush.Freeze();
            return brush;
        }

        public Task RefreshAllAsync()
        {
            _dsConsecutiveFailures = 0;
            _dsTimer.Interval = DeepSeekPollInterval;
            return Task.WhenAll(RefreshDeepSeekAsync(), RefreshAntigravityAsync());
        }

        private async Task RefreshDeepSeekAsync()
        {
            if (Interlocked.Exchange(ref _refreshingDeepSeek, 1) == 1)
            {
                return;
            }

            try
            {
                var result = await _deepSeek.FetchAsync();
                if (result.Snapshot?.DeepSeek is { } ds)
                {
                    var selected = ds.GetByCurrency(PreferredCurrency);
                    try
                    {
                        _historyStore.Append(new BalanceHistoryPoint(ds.FetchedAt, selected.Currency, selected.Total));
                    }
                    catch
                    {
                        // History persistence is best effort.
                    }

                    var spend = DeepSeekAdapter.CalculateTodaySpend(
                        _historyStore.LoadRecent(DateTimeOffset.UtcNow.AddDays(-7)),
                        DateTimeOffset.Now,
                        selected.Currency);
                    result = ProviderResult.Ok(result.Snapshot with { DeepSeek = ds with { TodaySpendEstimate = spend } });
                    _dsConsecutiveFailures = 0;
                    _dsTimer.Interval = DeepSeekPollInterval;
                }
                else if (result.Health == ProviderHealth.NetworkFailed)
                {
                    _dsConsecutiveFailures++;
                    _dsTimer.Interval = AiUsageDock.Core.Scheduling.BackoffPolicy.ComputeDelay(
                        _dsConsecutiveFailures,
                        DeepSeekPollInterval,
                        TimeSpan.FromSeconds(30),
                        TimeSpan.FromMinutes(30));
                }

                _store.Apply(DeepSeekAdapter.ProviderId, result);
                _cacheStore.Save(_store.LastGoodDeepSeek, _store.LastGoodAntigravity);
                EvaluateAlerts();
            }
            finally
            {
                Interlocked.Exchange(ref _refreshingDeepSeek, 0);
            }
        }

        private async Task RefreshAntigravityAsync()
        {
            if (Interlocked.Exchange(ref _refreshingAntigravity, 1) == 1)
            {
                return;
            }

            try
            {
                var res = await _antigravity.FetchAsync();
                _store.Apply(AntigravityAdapter.ProviderId, res);
                _cacheStore.Save(_store.LastGoodDeepSeek, _store.LastGoodAntigravity);
                EvaluateAlerts();
            }
            finally
            {
                Interlocked.Exchange(ref _refreshingAntigravity, 0);
            }
        }

        private void UpdateDockUi()
        {
            DeepSeekValueText.Text = _store.LastGoodDeepSeek?.GetByCurrency(PreferredCurrency).FormatTotal()
                ?? (_store.DeepSeekResult?.ErrorCode switch
                {
                    "key_missing" => "키 설정",
                    "http_401" => "키 오류",
                    _ => "$--.--"
                });

            var quotaGroups = _store.LastGoodAntigravity?.QuotaGroups;
            var hasUnifiedGroups = quotaGroups is { Count: > 0 };

            const int SlotCount = 3;
            const double TileWidthDip = 98;
            const double BaseWidthDip = 428;

            if (hasUnifiedGroups)
            {
                var visibleTiles = Math.Clamp(quotaGroups!.Count, 1, SlotCount);
                SetTileSlotVisibility(2, visibleTiles >= 2, TileWidthDip);
                SetTileSlotVisibility(3, visibleTiles >= 3, TileWidthDip);
                SetDockWidth(BaseWidthDip - TileWidthDip * (SlotCount - visibleTiles));

                BindQuotaGroupTile(Tile1Label, Tile1Value, Tile1Bar, quotaGroups.ElementAtOrDefault(0));
                BindQuotaGroupTile(Tile2Label, Tile2Value, Tile2Bar, quotaGroups.ElementAtOrDefault(1));
                BindQuotaGroupTile(Tile3Label, Tile3Value, Tile3Bar, quotaGroups.ElementAtOrDefault(2));

                var tooltipParts = new List<string> { DeepSeekValueText.Text, Tile1Value.Text };
                if (visibleTiles >= 2) tooltipParts.Add(Tile2Value.Text);
                if (visibleTiles >= 3) tooltipParts.Add(Tile3Value.Text);
                _tray?.SetTooltip($"AI Usage Dock · {string.Join(" · ", tooltipParts)}");
            }
            else
            {
                var groups = _store.LastGoodAntigravity?.FamilyGroups;
                var visibleTiles = groups is { Count: > 0 } ? Math.Clamp(groups.Count, 1, SlotCount) : 2;
                SetTileSlotVisibility(2, visibleTiles >= 2, TileWidthDip);
                SetTileSlotVisibility(3, visibleTiles >= 3, TileWidthDip);
                SetDockWidth(BaseWidthDip - TileWidthDip * (SlotCount - visibleTiles));

                BindTile(Tile1Label, Tile1Value, Tile1Bar, groups?.ElementAtOrDefault(0), _store.LastGoodAntigravity);
                BindTile(Tile2Label, Tile2Value, Tile2Bar, groups?.ElementAtOrDefault(1), _store.LastGoodAntigravity);
                BindTile(Tile3Label, Tile3Value, Tile3Bar, groups?.ElementAtOrDefault(2), _store.LastGoodAntigravity);

                var tooltipParts = new List<string> { DeepSeekValueText.Text, Tile1Value.Text };
                if (visibleTiles >= 2) tooltipParts.Add(Tile2Value.Text);
                if (visibleTiles >= 3) tooltipParts.Add(Tile3Value.Text);
                _tray?.SetTooltip($"AI Usage Dock · {string.Join(" · ", tooltipParts)}");
            }

            var antigravityWorking = _store.LastGoodAntigravity is not null;
            var deepSeekKeyMissing = _store.DeepSeekResult?.ErrorCode == "key_missing";
            var health = (deepSeekKeyMissing && antigravityWorking)
                ? (_store.AntigravityResult?.Health ?? ProviderHealth.Ok)
                : _store.GetOverallHealth(DateTimeOffset.UtcNow, DeepSeekPollInterval, AntigravityPollInterval);

            var color = health switch
            {
                ProviderHealth.Ok => HighBrush,
                ProviderHealth.Stale => MidBrush,
                ProviderHealth.AppDown => StatusDownBrush,
                _ => LowBrush
            };
            StatusDot.Fill = color;

            _hasErrorBorder = health is ProviderHealth.AuthFailed or ProviderHealth.ParseFailed or ProviderHealth.NetworkFailed;
            ApplyDockBorderVisual();
            ErrorBangText.Visibility = _hasErrorBorder ? Visibility.Visible : Visibility.Collapsed;
            _flyout?.RenderSnapshot();
        }

        private void ApplyDockBorderVisual()
        {
            DockBorder.Background = _isDockHovered ? DockBgHoverBrush : DockBgNormalBrush;
            DockBorder.BorderBrush = _hasErrorBorder
                ? DockBorderErrorBrush
                : (_isDockHovered ? DockBorderHoverBrush : DockBorderNormalBrush);
        }

        private void OnDockMouseEnter(object sender, MouseEventArgs e)
        {
            _isDockHovered = true;
            ApplyDockBorderVisual();
        }

        private void OnDockMouseLeave(object sender, MouseEventArgs e)
        {
            _isDockHovered = false;
            ApplyDockBorderVisual();
        }

        private void SetTileSlotVisibility(int slotIndex, bool visible, double widthDip)
        {
            var col = slotIndex == 2 ? Tile2Column : Tile3Column;
            var container = slotIndex == 2 ? Tile2Container : Tile3Container;
            col.Width = visible ? new GridLength(widthDip) : new GridLength(0);
            container.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        }

        private void SetDockWidth(double targetWidthDip)
        {
            if (Math.Abs(Width - targetWidthDip) > 0.5)
            {
                Width = targetWidthDip;
                UpdateDockGeometry();
            }
        }

        private static string ShortenDisplayName(string name) => name switch
        {
            "Claude and GPT models" => "Claude & GPT",
            "Gemini 4 Argon" or "gemini-4-argon" => "Gemini 4",
            "Gemini 3.8 Flash" or "gemini-3.8-flash" => "Flash 3.8",
            "Claude Opus 5.5" or "claude-opus-5-5" => "Claude Opus",
            "Claude Sonnet 5.5" or "claude-sonnet-5-5" => "Claude Sonnet",
            "GPT-OSS 120B" or "gpt-oss-120b" => "GPT-OSS",
            _ => name
        };

        private static Brush BrushForPercent(double pct) =>
            pct < 15 ? LowBrush : pct < 40 ? MidBrush : HighBrush;

        private static void BindQuotaGroupTile(
            TextBlock label,
            TextBlock value,
            ProgressBar bar,
            QuotaGroupSummary? group)
        {
            if (group is null)
            {
                label.Text = "—";
                value.Text = "—";
                bar.Value = 0;
                bar.Foreground = LowBrush;
                return;
            }

            label.Text = ShortenDisplayName(group.DisplayName);
            var pair = QuotaWindows.FromGroup(group);
            if (pair.HasAny)
            {
                value.Text = QuotaWindows.FormatPair(pair);
            }
            else
            {
                value.Text = "—";
            }

            if (pair.Effective is double fraction)
            {
                var pct = fraction * 100.0;
                bar.Value = Math.Clamp(pct, 0, 100);
                bar.Foreground = BrushForPercent(pct);
            }
            else
            {
                bar.Value = 0;
                bar.Foreground = LowBrush;
            }
        }

        private static void BindTile(
            TextBlock label,
            TextBlock value,
            ProgressBar bar,
            ModelQuotaGroup? group,
            AntigravitySnapshot? snapshot)
        {
            var displayName = group?.DisplayName ?? "—";
            label.Text = ShortenDisplayName(displayName);

            // Taskbar shows "5-hour / weekly" — the second number is the weekly limit.
            var pair = QuotaWindows.Resolve(snapshot, group?.Family);

            double? effective;
            if (pair.HasAny)
            {
                value.Text = QuotaWindows.FormatPair(pair);
                effective = pair.Effective;
            }
            else if (group?.RemainingFraction is double legacy)
            {
                // Quota summary unavailable (older app build): fall back to the per-model number.
                value.Text = $"{legacy * 100:F0}% / –";
                effective = legacy;
            }
            else
            {
                value.Text = "—";
                effective = null;
            }

            if (effective is double fraction)
            {
                var pct = fraction * 100.0;
                bar.Value = Math.Clamp(pct, 0, 100);
                bar.Foreground = BrushForPercent(pct);
            }
            else
            {
                bar.Value = 0;
                bar.Foreground = LowBrush;
            }
        }

        private void OnDockLeftClick(object sender, MouseButtonEventArgs e)
        {
            e.Handled = true;
            ShowFlyout();
        }

        private void ShowFlyout()
        {
            if (_flyout is { IsVisible: true })
            {
                _flyout.Close();
                _flyout = null;
                return;
            }

            if ((DateTimeOffset.UtcNow - _flyoutClosedUtc).TotalMilliseconds < 250)
            {
                return;
            }

            _flyout = new FlyoutWindow(
                _store,
                RefreshAllAsync,
                OpenSettingsWindow,
                () => _historyStore.LoadRecent(DateTimeOffset.UtcNow.AddDays(-7)),
                () => PreferredCurrency)
            {
                WindowStartupLocation = WindowStartupLocation.Manual,
            };
            _flyout.Closed += (_, _) => { _flyoutClosedUtc = DateTimeOffset.UtcNow; _flyout = null; };
            _flyout.Loaded += (_, _) => PositionFlyout(_flyout);
            _flyout.SizeChanged += (_, _) => PositionFlyout(_flyout);

            PositionFlyout(_flyout);
            _flyout.Show();
            _flyout.Activate();
        }

        private void PositionFlyout(FlyoutWindow flyout)
        {
            var bounds = GetActiveMonitorBoundsDip();
            var dpi = VisualTreeHelper.GetDpi(this);
            var scaleX = dpi.DpiScaleX > 0 ? dpi.DpiScaleX : 1.0;
            var scaleY = dpi.DpiScaleY > 0 ? dpi.DpiScaleY : 1.0;

            var dockLeftDip = _lastDockRect.Width > 0 ? _lastDockRect.Left / scaleX : Left;
            var dockTopDip = _lastDockRect.Height > 0 ? _lastDockRect.Top / scaleY : Top;
            var dockWidthDip = _lastDockRect.Width > 0 ? _lastDockRect.Width / scaleX : Width;
            var dockHeightDip = _lastDockRect.Height > 0 ? _lastDockRect.Height / scaleY : ActualHeight;

            var width = flyout.ActualWidth > 0 ? flyout.ActualWidth : flyout.Width;
            var height = flyout.ActualHeight > 0
                ? flyout.ActualHeight
                : (double.IsNaN(flyout.Height) ? 380 : flyout.Height);

            var minLeft = bounds.Left + 8;
            var maxLeft = Math.Max(minLeft, bounds.Right - width - 8);
            flyout.Left = Math.Clamp(dockLeftDip + dockWidthDip - width, minLeft, maxLeft);

            var preferredTop = dockTopDip - height - 10;
            if (preferredTop < bounds.Top + 8)
            {
                preferredTop = dockTopDip + dockHeightDip + 10;
            }

            var minTop = bounds.Top + 8;
            var maxTop = Math.Max(minTop, bounds.Bottom - height - 8);
            flyout.Top = Math.Clamp(preferredTop, minTop, maxTop);
        }

        private Rect GetActiveMonitorBoundsDip()
        {
            var taskbar = TaskbarLocator.Select(TaskbarLocator.GetTaskbars(), _settings.Dock?.Monitor);
            if (taskbar is not null)
            {
                var dpi = VisualTreeHelper.GetDpi(this);
                var scaleX = dpi.DpiScaleX > 0 ? dpi.DpiScaleX : 1.0;
                var scaleY = dpi.DpiScaleY > 0 ? dpi.DpiScaleY : 1.0;
                return new Rect(
                    taskbar.Monitor.Left / scaleX,
                    taskbar.Monitor.Top / scaleY,
                    taskbar.Monitor.Width / scaleX,
                    taskbar.Monitor.Height / scaleY);
            }

            return SystemParameters.WorkArea;
        }

        private void OnDockRightClick(object sender, MouseButtonEventArgs e)
        {
            if (ContextMenu is { } menu) { menu.PlacementTarget = this; menu.IsOpen = true; }
            e.Handled = true;
        }

        private async void OnMenuRefreshClick(object sender, RoutedEventArgs e)
        {
            try
            {
                await RefreshAllAsync();
            }
            catch
            {
                // Transient errors are reflected in the store.
            }
        }

        private void OnMenuSettingsClick(object sender, RoutedEventArgs e) => OpenSettingsWindow();
        private void OnMenuExitClick(object sender, RoutedEventArgs e) => App.RequestExit();

        private void OpenSettingsWindow()
        {
            if (_isSettingsOpen) return;

            if (_flyout is not null) { _flyout.Close(); _flyout = null; }

            _isSettingsOpen = true;
            try
            {
                var win = new SettingsWindow(_settingsStore, _secretStore, async () =>
                {
                    _settings = _settingsStore.Load();
                    ApplyPollIntervals();
                    UpdateDockGeometry();
                    UpdateDockUi();
                    await RefreshAllAsync();
                    UpdateDockUi();
                });
                win.ShowDialog();
                _settings = _settingsStore.Load();
                ApplyPollIntervals();
                UpdateDockGeometry();
                UpdateDockUi();
            }
            finally
            {
                _isSettingsOpen = false;
            }
        }
    }
}

