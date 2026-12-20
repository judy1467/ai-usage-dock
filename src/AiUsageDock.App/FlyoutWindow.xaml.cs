using System;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Threading;
using AiUsageDock.App.Interop;
using AiUsageDock.Core.Models;
using AiUsageDock.Core.Providers.Antigravity;
using AiUsageDock.Core.Scheduling;

namespace AiUsageDock.App;

public partial class FlyoutWindow : Window
{
    private static readonly SolidColorBrush Good = Freeze(new(Color.FromRgb(0x3F, 0xB9, 0x50)));
    private static readonly SolidColorBrush Warn = Freeze(new(Color.FromRgb(0xE3, 0xA0, 0x28)));
    private static readonly SolidColorBrush Bad = Freeze(new(Color.FromRgb(0xF8, 0x51, 0x49)));
    private static readonly SolidColorBrush Muted = Freeze(new(Color.FromRgb(0x7F, 0x8C, 0xA3)));
    private static readonly SolidColorBrush TextPrimary = Freeze(new(Color.FromRgb(0xF0, 0xF4, 0xFA)));
    private static readonly SolidColorBrush Track = Freeze(new(Color.FromRgb(0x27, 0x2E, 0x3E)));

    private static readonly SolidColorBrush CardBg = Freeze(new(Color.FromRgb(0x1A, 0x1F, 0x2B)));
    private static readonly SolidColorBrush CardBorder = Freeze(new(Color.FromRgb(0x27, 0x2F, 0x40)));
    private static readonly SolidColorBrush CardHoverBg = Freeze(new(Color.FromRgb(0x1F, 0x25, 0x34)));
    private static readonly SolidColorBrush CardHoverBorder = Freeze(new(Color.FromRgb(0x34, 0x3F, 0x57)));

    private static readonly SolidColorBrush GoodPillBg = Freeze(new(Color.FromRgb(0x13, 0x2A, 0x1E)));
    private static readonly SolidColorBrush GoodPillBorder = Freeze(new(Color.FromRgb(0x1F, 0x4A, 0x32)));
    private static readonly SolidColorBrush WarnPillBg = Freeze(new(Color.FromRgb(0x2C, 0x22, 0x11)));
    private static readonly SolidColorBrush WarnPillBorder = Freeze(new(Color.FromRgb(0x54, 0x3E, 0x1B)));
    private static readonly SolidColorBrush BadPillBg = Freeze(new(Color.FromRgb(0x2E, 0x17, 0x1B)));
    private static readonly SolidColorBrush BadPillBorder = Freeze(new(Color.FromRgb(0x5C, 0x27, 0x2D)));

    private static readonly LinearGradientBrush SparkAreaFill = FreezeGradient(new LinearGradientBrush(
        Color.FromArgb(0x4D, 0x6E, 0x8C, 0xFF),
        Color.FromArgb(0x04, 0x6E, 0x8C, 0xFF),
        90.0));
    private static readonly SolidColorBrush SparkLineStroke = Freeze(new(Color.FromRgb(0x88, 0xA4, 0xFF)));
    private static readonly SolidColorBrush SparkDotHalo = Freeze(new(Color.FromArgb(0x44, 0x88, 0xA4, 0xFF)));
    private static readonly SolidColorBrush SparkDotCore = Freeze(new(Color.FromRgb(0xD8, 0xE3, 0xFF)));

    private readonly UsageStore _store;
    private readonly Func<Task> _onRefresh;
    private readonly Action _onOpenSettings;
    private readonly Func<IReadOnlyList<BalanceHistoryPoint>> _getHistory;
    private readonly Func<string> _getPreferredCurrency;
    private readonly DateTimeOffset _shownAtUtc;
    private bool _closing;
    private bool _everActivated;

    private static SolidColorBrush Freeze(SolidColorBrush brush)
    {
        brush.Freeze();
        return brush;
    }

    private static LinearGradientBrush FreezeGradient(LinearGradientBrush brush)
    {
        brush.Freeze();
        return brush;
    }

    public FlyoutWindow(
        UsageStore store,
        Func<Task> onRefresh,
        Action onOpenSettings,
        Func<IReadOnlyList<BalanceHistoryPoint>> getHistory,
        Func<string>? getPreferredCurrency = null)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _onRefresh = onRefresh ?? throw new ArgumentNullException(nameof(onRefresh));
        _onOpenSettings = onOpenSettings ?? throw new ArgumentNullException(nameof(onOpenSettings));
        _getHistory = getHistory ?? throw new ArgumentNullException(nameof(getHistory));
        _getPreferredCurrency = getPreferredCurrency ?? (() => "USD");

        InitializeComponent();

        // Stamp before Show: activation can fail for a NOACTIVATE owner and fire Deactivated
        // immediately, which previously closed the panel as soon as it opened.
        _shownAtUtc = DateTimeOffset.UtcNow;

        Loaded += (_, _) => Activate();
        Activated += (_, _) => _everActivated = true;

        Deactivated += (_, _) =>
        {
            // Only auto-close once the panel actually had focus. A NOACTIVATE owner can make
            // Activate() fail, and closing on that first Deactivated hid the panel instantly.
            if (_everActivated && (DateTimeOffset.UtcNow - _shownAtUtc).TotalMilliseconds > 250)
            {
                // Closing directly inside WM_ACTIVATE throws (Window.VerifyNotClosing).
                Dispatcher.BeginInvoke(new Action(SafeClose), DispatcherPriority.Background);
            }
        };

        PreviewKeyDown += OnPreviewKeyDown;

        RenderSnapshot();
    }

    protected override void OnSourceInitialized(EventArgs e)
    {
        base.OnSourceInitialized(e);
        NativeMethods.ApplyRoundedDarkChrome(new WindowInteropHelper(this).Handle);
    }

    public void RenderSnapshot()
    {
        var deepSeek = _store.LastGoodDeepSeek;
        var deepSeekResult = _store.DeepSeekResult;
        var antigravity = _store.LastGoodAntigravity;
        var antigravityResult = _store.AntigravityResult;

        var deepSeekHealth = deepSeekResult?.Health ?? ProviderHealth.Ok;
        var dsForeground = HealthBrush(deepSeekHealth);
        DeepSeekBadgeText.Text = deepSeekHealth == ProviderHealth.Ok ? "사용 가능" : HealthText(deepSeekHealth);
        DeepSeekBadgeText.Foreground = dsForeground;
        DeepSeekBadgeDot.Fill = dsForeground;
        var (pillBg, pillBorder) = HealthPillBrushes(deepSeekHealth);
        DeepSeekBadgeBorder.Background = pillBg;
        DeepSeekBadgeBorder.BorderBrush = pillBorder;

        string? activeCurrency = null;
        if (deepSeek is not null && deepSeek.Balances.Count > 0)
        {
            var primary = deepSeek.GetByCurrency(_getPreferredCurrency());
            activeCurrency = primary.Currency;
            DeepSeekBalanceText.Text = primary.FormatTotal();
            DeepSeekDetailText.Text = $"충전 {primary.Symbol}{primary.ToppedUp:F2} · 보너스 {primary.Symbol}{primary.Granted:F2} · {primary.Currency}";
            DeepSeekSpendText.Text = deepSeek.TodaySpendEstimate is { } spend
                ? $"오늘 사용 ≈ {primary.Symbol}{spend:F2} (추정)"
                : "오늘 사용 -";
        }
        else
        {
            DeepSeekBalanceText.Text = "-";
            DeepSeekDetailText.Text = deepSeekResult?.ErrorDetail ?? "데이터 없음";
            DeepSeekSpendText.Text = "오늘 사용 -";
        }

        var agHealth = antigravityResult?.Health ?? ProviderHealth.Ok;
        PlanBadgeText.Text = antigravity?.PlanName ?? "플랜 -";
        AgStatusDot.Fill = HealthBrush(agHealth);
        AgStatusText.Text = agHealth switch
        {
            ProviderHealth.Ok => "실행 중 · 30초 주기",
            ProviderHealth.Stale => "지연 · 재시도 중",
            ProviderHealth.AppDown => "앱 꺼짐",
            ProviderHealth.AuthFailed => "토큰 오류",
            ProviderHealth.ParseFailed => "업데이트 필요",
            _ => "연결 오류",
        };

        DrawSparkline(_getHistory(), activeCurrency ?? _getPreferredCurrency());

        ModelsPanel.Children.Clear();

        var quotaGroups = antigravity?.QuotaGroups;
        var hasUnifiedGroups = quotaGroups is { Count: > 0 };

        if (antigravity is null || (!hasUnifiedGroups && antigravity.FamilyGroups.Count == 0))
        {
            ModelsPanel.Children.Add(new Border
            {
                Background = CardBg,
                BorderBrush = CardBorder,
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(7),
                Padding = new Thickness(12, 10, 12, 10),
                Child = new TextBlock
                {
                    Text = antigravityResult?.ErrorDetail ?? "모델 정보 없음",
                    Foreground = Muted,
                    FontSize = 12,
                },
            });
        }
        else if (hasUnifiedGroups)
        {
            foreach (var group in quotaGroups!)
            {
                ModelsPanel.Children.Add(BuildQuotaGroupRow(group));
            }
        }
        else
        {
            foreach (var group in antigravity.FamilyGroups)
            {
                ModelsPanel.Children.Add(BuildGroupRow(group, antigravity));
            }
        }

        SummaryText.Text = antigravity is null
            ? "수집된 데이터가 없습니다."
            : hasUnifiedGroups
                ? $"쿼터 그룹 {quotaGroups!.Count}개 · 모델 {antigravity.Models.Count}개 · 5시간 / 주간"
                : $"모델 {antigravity.Models.Count}개 · 쿼터 풀 {antigravity.PoolCount}개 · 5시간 / 주간";

        FooterText.Text = antigravity is null
            ? "자동 30초/5분"
            : $"최근 갱신 {antigravity.FetchedAt.ToLocalTime():HH:mm:ss} · 자동 30초/5분";
    }

    private FrameworkElement BuildQuotaGroupRow(QuotaGroupSummary group)
    {
        var windows = QuotaWindows.FromGroup(group);
        return BuildQuotaRow(group.DisplayName, windows, null, null);
    }

    private FrameworkElement BuildGroupRow(ModelQuotaGroup group, AntigravitySnapshot snapshot)
    {
        var windows = QuotaWindows.Resolve(snapshot, group.Family);
        var fallbackReset = group.Models.Count > 0 ? group.Models[0].ResetAt : null;
        return BuildQuotaRow(group.DisplayName, windows, group.RemainingFraction, fallbackReset);
    }

    private FrameworkElement BuildQuotaRow(
        string displayName,
        QuotaWindowPair windows,
        double? fallbackFraction,
        DateTimeOffset? fallbackResetAt)
    {
        var effective = windows.Effective ?? fallbackFraction;
        var percent = effective is double value ? value * 100.0 : 0.0;
        var hasValue = effective.HasValue;
        var accent = !hasValue ? Muted : percent > 40 ? Good : percent > 15 ? Warn : Bad;

        var row = new Border
        {
            Background = CardBg,
            BorderBrush = CardBorder,
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(7),
            Padding = new Thickness(12, 9, 12, 9),
            Margin = new Thickness(0, 0, 0, 7),
        };

        var panel = new StackPanel();
        row.Child = panel;

        var header = new Grid();
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var name = new TextBlock
        {
            Text = displayName,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = TextPrimary,
            VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };

        var percentText = new TextBlock
        {
            Text = windows.HasAny
                ? QuotaWindows.FormatPair(windows)
                : hasValue ? $"{percent:F0}% / –" : "-",
            FontSize = 13,
            FontWeight = FontWeights.Bold,
            Foreground = TextPrimary,
            Margin = new Thickness(10, 0, 0, 0),
            VerticalAlignment = VerticalAlignment.Center,
            ToolTip = "5시간 / 주간 남은 쿼터 비율",
        };

        Grid.SetColumn(name, 0);
        Grid.SetColumn(percentText, 1);
        header.Children.Add(name);
        header.Children.Add(percentText);

        var bar = new ProgressBar
        {
            Height = 5,
            Minimum = 0,
            Maximum = 100,
            Value = Math.Clamp(percent, 0, 100),
            Foreground = accent,
            Background = Track,
            Margin = new Thickness(0, 7, 0, 5),
        };
        if (Application.Current?.TryFindResource("PillProgressBar") is Style barStyle)
        {
            bar.Style = barStyle;
        }

        var now = DateTimeOffset.Now;
        var resetParts = new List<string>();
        if (windows.Session is { } session)
        {
            resetParts.Add($"5시간 {session.FormatResetTime(now)}");
        }

        if (windows.Weekly is { } weekly)
        {
            resetParts.Add($"주간 {weekly.FormatResetTime(now)}");
        }

        if (resetParts.Count == 0 && fallbackResetAt is not null)
        {
            resetParts.Add(new ModelQuota("", "", "", null, fallbackResetAt).FormatResetTime(now));
        }

        var reset = new TextBlock
        {
            Text = resetParts.Count > 0 ? string.Join(" · ", resetParts) : "-",
            FontSize = 10.5,
            Foreground = Muted,
        };

        panel.Children.Add(header);
        panel.Children.Add(bar);
        panel.Children.Add(reset);

        row.MouseEnter += (_, _) =>
        {
            row.Background = CardHoverBg;
            row.BorderBrush = CardHoverBorder;
        };
        row.MouseLeave += (_, _) =>
        {
            row.Background = CardBg;
            row.BorderBrush = CardBorder;
        };

        return row;
    }

    private void OnMoreClick(object sender, RoutedEventArgs e)
    {
        if (MoreButton.ContextMenu is { } menu)
        {
            menu.PlacementTarget = MoreButton;
            menu.Placement = System.Windows.Controls.Primitives.PlacementMode.Bottom;
            menu.IsOpen = true;
        }
    }

    private void SafeClose()
    {
        if (_closing || !IsVisible)
        {
            return;
        }

        try
        {
            _closing = true;
            Close();
        }
        catch (InvalidOperationException)
        {
            // The window was already closing (activation race).
        }
        finally
        {
            _closing = false;
        }
    }

    private void DrawSparkline(IReadOnlyList<BalanceHistoryPoint>? history, string? currency)
    {
        SparkCanvas.Children.Clear();

        if (history is null)
        {
            SparkContainer.Visibility = Visibility.Collapsed;
            return;
        }

        var filtered = history.Where(p => p is not null);
        if (!string.IsNullOrWhiteSpace(currency))
        {
            filtered = filtered.Where(p => string.Equals(p.Currency, currency, StringComparison.OrdinalIgnoreCase));
        }

        var points = filtered
            .OrderBy(p => p.Timestamp)
            .TakeLast(80)
            .ToList();

        if (points.Count < 2)
        {
            SparkContainer.Visibility = Visibility.Collapsed;
            return;
        }

        SparkContainer.Visibility = Visibility.Visible;

        var min = points.Min(p => p.Total);
        var max = points.Max(p => p.Total);
        var range = max - min;
        var width = SparkCanvas.Width > 0 ? SparkCanvas.Width : 132;
        var height = SparkCanvas.Height > 0 ? SparkCanvas.Height : 42;
        const double pad = 4;

        var mapped = new List<Point>(points.Count);
        for (var i = 0; i < points.Count; i++)
        {
            var x = pad + (width - 2 * pad) * i / (points.Count - 1);
            var normalized = range <= 0 ? 0.5 : (double)((points[i].Total - min) / range);
            var y = pad + (height - 2 * pad) * (1 - normalized);
            mapped.Add(new Point(x, y));
        }

        var area = new System.Windows.Shapes.Polygon
        {
            Fill = SparkAreaFill,
        };
        foreach (var point in mapped)
        {
            area.Points.Add(point);
        }

        area.Points.Add(new Point(width - pad, height - pad));
        area.Points.Add(new Point(pad, height - pad));

        var line = new System.Windows.Shapes.Polyline
        {
            Stroke = SparkLineStroke,
            StrokeThickness = 1.7,
            StrokeLineJoin = PenLineJoin.Round,
            StrokeStartLineCap = PenLineCap.Round,
            StrokeEndLineCap = PenLineCap.Round,
        };
        foreach (var point in mapped)
        {
            line.Points.Add(point);
        }

        var halo = new System.Windows.Shapes.Ellipse
        {
            Width = 9,
            Height = 9,
            Fill = SparkDotHalo,
        };
        Canvas.SetLeft(halo, mapped[^1].X - 4.5);
        Canvas.SetTop(halo, mapped[^1].Y - 4.5);

        var last = new System.Windows.Shapes.Ellipse
        {
            Width = 4.2,
            Height = 4.2,
            Fill = SparkDotCore,
        };
        Canvas.SetLeft(last, mapped[^1].X - 2.1);
        Canvas.SetTop(last, mapped[^1].Y - 2.1);

        SparkCanvas.Children.Add(area);
        SparkCanvas.Children.Add(line);
        SparkCanvas.Children.Add(halo);
        SparkCanvas.Children.Add(last);
    }

    private void OnPreviewKeyDown(object sender, KeyEventArgs e)
    {
        if (e.Key != Key.Escape)
        {
            return;
        }

        e.Handled = true;
        SafeClose();
    }

    private async void OnRefreshClick(object sender, RoutedEventArgs e)
    {
        RefreshButton.IsEnabled = false;
        RefreshButton.Content = "갱신 중…";
        try
        {
            await _onRefresh();
        }
        catch
        {
            // Health is surfaced through the store; ignore transient refresh failures here.
        }
        finally
        {
            RefreshButton.Content = "↻ 새로고침";
            RefreshButton.IsEnabled = true;
            RenderSnapshot();
        }
    }

    private void OnSettingsClick(object sender, RoutedEventArgs e) => _onOpenSettings();

    private void OnExitClick(object sender, RoutedEventArgs e) => App.RequestExit();

    private static string HealthText(ProviderHealth health) => health switch
    {
        ProviderHealth.Ok => "정상",
        ProviderHealth.Stale => "지연",
        ProviderHealth.AppDown => "앱 중단",
        _ => "오류"
    };

    private static SolidColorBrush HealthBrush(ProviderHealth health) => health switch
    {
        ProviderHealth.Ok => Good,
        ProviderHealth.Stale => Warn,
        _ => Bad
    };

    private static (SolidColorBrush Bg, SolidColorBrush Border) HealthPillBrushes(ProviderHealth health) => health switch
    {
        ProviderHealth.Ok => (GoodPillBg, GoodPillBorder),
        ProviderHealth.Stale => (WarnPillBg, WarnPillBorder),
        _ => (BadPillBg, BadPillBorder)
    };
}
