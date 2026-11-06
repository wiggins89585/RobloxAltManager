using System.Windows;
using System.Windows.Controls;
using Method.App.Views;
using Method.Core;
using Method.Core.Roblox;

namespace Method.App.Services;

/// <summary>Keeps windows out of the view-models.</summary>
public interface IDialogService
{
    (IReadOnlyList<string> Cookies, string Group)? ImportCookies(IEnumerable<string> groups);
    string? BrowserLogin(string? customUserAgent);
    /// <summary>Asks for the new account details; for several, shows an editable preview. Null if cancelled.</summary>
    IReadOnlyList<SignupInput>? GetSignupPlan();
    /// <summary>Opens Roblox's sign-up page pre-filled; the user solves the CAPTCHA. Null if cancelled.</summary>
    SignupResult? RunSignup(SignupInput details, string? customUserAgent);
    (IReadOnlyList<(string User, string Pass)> Credentials, string Group, int DelaySeconds)? BulkLoginInput(IEnumerable<string> groups);
    /// <summary>Bulk browser login: fills + submits automatically; keeps the window open for verification challenges.</summary>
    BrowserLoginResult BulkBrowserLogin(string? customUserAgent, string username, string password, string progress, string? totpSecret = null);
    /// <summary>Non-modal bulk login in its own profile; <paramref name="slot"/> also staggers the window.</summary>
    Task<BrowserLoginResult> BulkBrowserLoginAsync(string? customUserAgent, string username, string password, string progress, int slot);
    /// <summary>Non-modal group join, for running several at once.</summary>
    Task<Views.GroupJoinResult> JoinGroupInBrowserAsync(RobloxApiClient api, string cookie, string profileKey, string label,
                                                        long userId, long groupId, string progress, int slot);
    /// <summary>Asks for an email per username. Null if cancelled.</summary>
    IReadOnlyDictionary<string, string>? BulkEmailInput(IEnumerable<string> usernames);
    /// <summary>Opens one account's group page, joins, and returns once it's done (modal).</summary>
    Views.GroupJoinResult JoinGroupInBrowser(RobloxApiClient api, string cookie, string profileKey, string label,
                                             long userId, long groupId, string progress);
    /// <summary>Manual browser login: fields pre-filled but the user clicks Log In and enters any code.</summary>
    string? BrowserLoginManual(string? customUserAgent, string username, string password, string progress);
    bool Confirm(string message);
    void Error(string message);
    /// <summary>Single-line text prompt. Returns the entered text, or null if cancelled.</summary>
    string? Prompt(string title, string label, string initial = "");
    /// <summary>Asks where to save a file. Returns the chosen path, or null if cancelled.</summary>
    string? SaveFilePath(string title, string defaultName, string filter);
    /// <summary>Opens the settings window; returns true if the user saved.</summary>
    bool EditSettings(AppSettings settings);
    /// <summary>Opens roblox.com in a browser window signed in as this account (non-modal).</summary>
    void OpenRobloxBrowser(string cookie, string profileKey, string label, long userId, string? proxy = null);
    /// <summary>Opens the game-history window (non-modal). onClose reports removed place ids.</summary>
    void OpenGameHistory(IReadOnlyList<GameHistoryEntry> history, RobloxApiClient api, string? cookie,
                         Action<long> onUse, Action<IReadOnlyList<long>> onClose);
    /// <summary>Opens the group-payout window (modal).</summary>
    void OpenGroupPayout(IReadOnlyList<ViewModels.AccountViewModel> allAccounts,
                         IReadOnlyList<ViewModels.AccountViewModel> recipients,
                         RobloxApiClient api, Func<ViewModels.AccountViewModel, string?> getCookie);
    /// <summary>Opens the server browser for a place; onJoin gets the chosen job ID.</summary>
    void OpenServerBrowser(long placeId, RobloxApiClient api, Action<string> onJoin);
    /// <summary>Opens the outfits picker for an account (non-modal).</summary>
    void OpenOutfits(long userId, string label, string cookie, RobloxApiClient api);
    /// <summary>Opens the activity-log window (non-modal), bound live to the feed.</summary>
    void OpenActivityLog(System.Collections.ObjectModel.ObservableCollection<ViewModels.ActivityEntry> activity);
    /// <summary>Opens the scheduled-launches manager (modal); save is called after each change.</summary>
    void OpenSchedules(List<LaunchSchedule> schedules, IEnumerable<string> groups, Action save);
    /// <summary>Makes sure the Roblox client is installed (showing a progress window if it must download),
    /// and returns the player exe path. Null if the install failed or was cancelled.</summary>
    Task<string?> EnsureRobloxClientAsync(Core.Bootstrapper.BootstrapLauncher launcher);
}

/// <param name="Cookie">Captured cookie, or null.</param>
/// <param name="NeedsManual">Auto-login detected a verification challenge that needs user input in the open window.</param>
public readonly record struct BrowserLoginResult(string? Cookie, bool NeedsManual, bool WrongPassword);

/// <summary>A freshly created account: its cookie, plus the username/password the user typed if we could read them.</summary>
public readonly record struct SignupResult(string Cookie, string? Username, string? Password);

public sealed class DialogService : IDialogService
{
    private static Window? Owner => Application.Current.MainWindow;

    public (IReadOnlyList<string> Cookies, string Group)? ImportCookies(IEnumerable<string> groups)
    {
        var w = new ImportCookieWindow(groups) { Owner = Owner };
        return w.ShowDialog() == true ? (w.Cookies, w.Group) : null;
    }

    public string? BrowserLogin(string? customUserAgent)
    {
        var w = new WebLoginWindow(customUserAgent) { Owner = Owner };
        return w.ShowDialog() == true ? w.CapturedCookie : null;
    }

    public IReadOnlyList<SignupInput>? GetSignupPlan()
    {
        var input = new SignupInputWindow { Owner = Owner };
        if (input.ShowDialog() != true || input.Result is not { } details) return null;
        if (input.Count == 1) return new[] { details };

        // The first account uses the typed details; the rest start random (editable in the preview).
        var plan = new List<SignupInput> { details };
        for (var i = 1; i < input.Count; i++)
            plan.Add(details with { Username = RandomCredentials.Username(), Password = RandomCredentials.Password() });

        var preview = new SignupPreviewWindow(plan) { Owner = Owner };
        return preview.ShowDialog() == true ? preview.Accounts : null;
    }

    public SignupResult? RunSignup(SignupInput details, string? customUserAgent)
    {
        var w = new SignupWindow(details, customUserAgent) { Owner = Owner };
        return w.ShowDialog() == true && w.CapturedCookie is { } cookie
            ? new SignupResult(cookie, w.FinalUsername, details.Password)
            : null;
    }

    public (IReadOnlyList<(string User, string Pass)> Credentials, string Group, int DelaySeconds)? BulkLoginInput(IEnumerable<string> groups)
    {
        var w = new BulkLoginWindow(groups) { Owner = Owner };
        return w.ShowDialog() == true ? (w.Credentials, w.Group, w.DelaySeconds) : null;
    }

    public BrowserLoginResult BulkBrowserLogin(string? customUserAgent, string username, string password, string progress, string? totpSecret = null)
    {
        var w = new WebLoginWindow(customUserAgent, (username, password), progress, totpSecret: totpSecret) { Owner = Owner };
        w.ShowDialog();
        return new BrowserLoginResult(w.CapturedCookie, w.NeedsManual, w.WrongPassword);
    }

    public Task<BrowserLoginResult> BulkBrowserLoginAsync(string? customUserAgent, string username, string password, string progress, int slot)
    {
        var w = new WebLoginWindow(customUserAgent, (username, password), progress, profileKey: $"bulk-{slot}") { Modeless = true };
        return ShowModelessAsync(w, slot, () => new BrowserLoginResult(w.CapturedCookie, w.NeedsManual, w.WrongPassword));
    }

    public Task<GroupJoinResult> JoinGroupInBrowserAsync(RobloxApiClient api, string cookie, string profileKey, string label,
                                                         long userId, long groupId, string progress, int slot)
    {
        var w = new GroupJoinWindow(api, cookie, profileKey, label, userId, groupId, progress);
        return ShowModelessAsync(w, slot, () => w.Result);
    }

    /// <summary>Shows a window in a tiled position and completes when it closes.</summary>
    private static Task<T> ShowModelessAsync<T>(Window w, int slot, Func<T> result)
    {
        var done = new TaskCompletionSource<T>();
        w.WindowStartupLocation = WindowStartupLocation.Manual;
        w.Width = 480;
        w.Height = 640;
        var area = SystemParameters.WorkArea;
        var perRow = Math.Max(1, (int)((area.Width - 480) / 60));
        w.Left = area.Left + slot % perRow * 60;
        w.Top = area.Top + slot % 6 * 40;
        w.Closed += (_, _) => done.TrySetResult(result());
        w.Show();
        return done.Task;
    }

    public IReadOnlyDictionary<string, string>? BulkEmailInput(IEnumerable<string> usernames)
    {
        var w = new BulkEmailWindow(usernames) { Owner = Owner };
        return w.ShowDialog() == true ? w.Emails : null;
    }

    public GroupJoinResult JoinGroupInBrowser(RobloxApiClient api, string cookie, string profileKey, string label,
                                              long userId, long groupId, string progress)
    {
        var w = new GroupJoinWindow(api, cookie, profileKey, label, userId, groupId, progress) { Owner = Owner };
        w.ShowDialog();
        return w.Result;
    }

    public string? BrowserLoginManual(string? customUserAgent, string username, string password, string progress)
    {
        var w = new WebLoginWindow(customUserAgent, (username, password), progress, autoSubmit: false, abortOnChallenge: false)
        { Owner = Owner };
        return w.ShowDialog() == true ? w.CapturedCookie : null;
    }

    public bool Confirm(string message) =>
        MessageBox.Show(Owner!, message, "Confirm", MessageBoxButton.YesNo, MessageBoxImage.Question) == MessageBoxResult.Yes;

    public void Error(string message) =>
        MessageBox.Show(Owner!, message, "Method", MessageBoxButton.OK, MessageBoxImage.Warning);

    public string? Prompt(string title, string label, string initial = "")
    {
        var box = new TextBox { Text = initial, Margin = new Thickness(0, 8, 0, 8), MinWidth = 300,
                                Background = Brush("#1E1F22"), Foreground = Brush("#DBDEE1"),
                                CaretBrush = Brush("#DBDEE1"), BorderBrush = Brush("#3F4147"), Padding = new Thickness(4, 3, 4, 3) };
        var ok = new Button { Content = "OK", IsDefault = true, Width = 80, HorizontalAlignment = HorizontalAlignment.Right,
                              Background = Brush("#5865F2"), Foreground = System.Windows.Media.Brushes.White, BorderThickness = new Thickness(0), Padding = new Thickness(0, 4, 0, 4) };
        var panel = new StackPanel { Margin = new Thickness(14) };
        panel.Children.Add(new TextBlock { Text = label, Foreground = Brush("#DBDEE1"), TextWrapping = TextWrapping.Wrap });
        panel.Children.Add(box);
        panel.Children.Add(ok);
        var w = new Window
        {
            Title = title, Content = panel, SizeToContent = SizeToContent.WidthAndHeight, Background = Brush("#2B2D31"),
            ResizeMode = ResizeMode.NoResize, WindowStartupLocation = WindowStartupLocation.CenterOwner, Owner = Owner
        };
        ok.Click += (_, _) => w.DialogResult = true;
        w.Loaded += (_, _) => { box.SelectAll(); box.Focus(); };
        return w.ShowDialog() == true ? box.Text.Trim() : null;
    }

    public bool EditSettings(AppSettings settings)
    {
        var w = new SettingsWindow(settings) { Owner = Owner };
        return w.ShowDialog() == true;
    }

    public string? SaveFilePath(string title, string defaultName, string filter)
    {
        var dlg = new Microsoft.Win32.SaveFileDialog { Title = title, FileName = defaultName, Filter = filter, OverwritePrompt = true };
        return dlg.ShowDialog(Owner) == true ? dlg.FileName : null;
    }

    public async Task<string?> EnsureRobloxClientAsync(Core.Bootstrapper.BootstrapLauncher launcher)
    {
        // Already installed? Launch straight away with no window.
        try
        {
            if (await launcher.PlayerPathIfReadyAsync(CancellationToken.None) is { } ready)
                return ready;
        }
        catch (Exception ex)
        {
            Error("Couldn't check the Roblox version: " + ex.Message);
            return null;
        }

        // Needs a download — show progress.
        var win = new BootstrapWindow { Owner = Owner };
        string? result = null;
        win.Loaded += async (_, _) =>
        {
            var progress = new Progress<Core.Bootstrapper.BootstrapProgress>(win.Update);
            try
            {
                result = await launcher.InstallPendingAsync(progress, CancellationToken.None);
                win.DialogResult = true;
            }
            catch (Exception ex)
            {
                win.ShowError(ex.Message);
            }
        };
        win.ShowDialog();
        return result;
    }

    public void OpenRobloxBrowser(string cookie, string profileKey, string label, long userId, string? proxy = null) =>
        new RobloxBrowserWindow(cookie, profileKey, label, userId, proxy).Show(); // non-modal: keep using the app

    public void OpenGameHistory(IReadOnlyList<GameHistoryEntry> history, RobloxApiClient api, string? cookie,
                                Action<long> onUse, Action<IReadOnlyList<long>> onClose)
    {
        var w = new GameHistoryWindow(history, api, cookie, onUse) { Owner = Owner };
        w.Closed += (_, _) => onClose(w.RemovedPlaceIds);
        w.Show();
    }

    public void OpenGroupPayout(IReadOnlyList<ViewModels.AccountViewModel> allAccounts,
                                IReadOnlyList<ViewModels.AccountViewModel> recipients,
                                RobloxApiClient api, Func<ViewModels.AccountViewModel, string?> getCookie) =>
        new GroupPayoutWindow(allAccounts, recipients, api, getCookie) { Owner = Owner }.ShowDialog();

    public void OpenServerBrowser(long placeId, RobloxApiClient api, Action<string> onJoin) =>
        new ServerBrowserWindow(placeId, api, onJoin) { Owner = Owner }.Show();

    public void OpenOutfits(long userId, string label, string cookie, RobloxApiClient api) =>
        new OutfitsWindow(userId, label, cookie, api) { Owner = Owner }.Show();

    public void OpenActivityLog(System.Collections.ObjectModel.ObservableCollection<ViewModels.ActivityEntry> activity) =>
        new ActivityWindow(activity) { Owner = Owner }.Show();

    public void OpenSchedules(List<LaunchSchedule> schedules, IEnumerable<string> groups, Action save) =>
        new SchedulesWindow(schedules, groups, save) { Owner = Owner }.ShowDialog();

    private static System.Windows.Media.Brush Brush(string hex) =>
        (System.Windows.Media.Brush)new System.Windows.Media.BrushConverter().ConvertFromString(hex)!;
}
