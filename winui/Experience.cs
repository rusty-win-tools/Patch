using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using System.Text.Json;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly StackPanel updates = new() { Spacing = 10 };
    private readonly StackPanel plan = new() { Spacing = 10 };
    private readonly StackPanel managers = new() { Spacing = 12 };
    private readonly StackPanel exclusions = new() { Spacing = 8 };
    private readonly StackPanel activity = new() { Spacing = 8 };
    private readonly TextBox search = new() { PlaceholderText = "Find a name, ID, version or feed" };
    private readonly ComboBox manager = new() { Items = { "All managers", "WinGet", "Chocolatey", "Scoop" }, SelectedIndex = 0 };
    private readonly ComboBox scope = new() { Items = { "Available", "In plan", "Held", "Excluded", "All" }, SelectedIndex = 0 };
    private readonly TextBox findExcluded = new() { PlaceholderText = "Filter manager or package ID" };
    private readonly TextBox findActivity = new() { PlaceholderText = "Filter packages, versions or outcomes" };
    private readonly HashSet<string> disabled = [];
    private readonly ComboBox outcome = new() { Items = { "All outcomes", "Needs attention", "Restart needed", "Completed", "Stopped" }, SelectedIndex = 0 };
    private readonly List<(StackPanel Panel, TextBlock Label, ProgressBar Meter)> indicators = [];
    private readonly List<InfoBar> profileWarnings = [];
    private readonly List<Button> planButtons = [];
    private JsonElement state, history, excluded;
    private JsonElement? single, activityTarget;
    private Task? activeJob;
    private int view, page, revision, planRevision;
    private bool changing, running, stopping, resetting;
    private int Selected => state.ValueKind == JsonValueKind.Object ? state.GetProperty("selected").GetInt32() : 0;

    private static TextBlock Note(string text) => new() { Text = text, TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
    private static TextBlock Hint(string text)
    {
        var hint = Caption(text);
        hint.TextWrapping = TextWrapping.Wrap;
        hint.TextTrimming = TextTrimming.None;
        hint.VerticalAlignment = VerticalAlignment.Center;
        return hint;
    }

    private static StackPanel Stack(params UIElement[] items)
    {
        var panel = new StackPanel { Spacing = 8 };
        foreach (var item in items) panel.Children.Add(item);
        return panel;
    }

    private static StackPanel Detail(string name, string detail)
    {
        var text = Note(name);
        text.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
        var content = Stack(text);
        content.Spacing = 2;
        if (detail.Length > 0)
        {
            var secondary = Hint(detail);
            secondary.IsTextSelectionEnabled = true;
            content.Children.Add(secondary);
        }
        return content;
    }

    private static Border TableHead(Grid cells)
    {
        var head = RustyUi.Inset(cells);
        head.Padding = new(10, 6, 10, 6);
        return head;
    }

    private static Grid TableRow(Grid cells)
    {
        cells.Margin = new(10, 4, 10, 4);
        return cells;
    }

    private Grid PageBody(StackPanel body, FrameworkElement? tools = null)
    {
        var label = Hint("");
        var meter = new ProgressBar();
        AutomationProperties.SetName(meter, "Manager job progress");
        var status = new StackPanel { Spacing = 7, Visibility = Visibility.Collapsed, Children =
        {
            Row(new FontIcon { Glyph = "\uE895", FontSize = 16 }, label,
                RustyUi.Toolbar(ActionButton("Progress", () => Navigate(applyingBatch ? 1 : 2)), ActionButton("Stop after current", StopAsync))),
            meter
        }};
        indicators.Add((status, label, meter));
        var warning = new InfoBar
        {
            IsClosable = false, Severity = InfoBarSeverity.Warning,
            ActionButton = ActionButton("Reload profile", () => ExclusiveAsync(async () =>
            {
                state = await CallAsync(new { op = "status" });
                await ShowAsync(view);
            }))
        };
        profileWarnings.Add(warning);
        var header = new StackPanel { Spacing = 10, Children = { status, warning } };
        if (tools != null) header.Children.Add(tools);
        var grid = new Grid { RowSpacing = 10 };
        grid.RowDefinitions.Add(new() { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new());
        grid.Children.Add(header);
        var scroll = new ScrollViewer { Content = body, Padding = new(0, 0, 6, 6) };
        Grid.SetRow(scroll, 1);
        grid.Children.Add(scroll);
        return grid;
    }

    private void BuildPages()
    {
        CanClosePreviewAsync = async () =>
        {
            if (activeJob is { } job)
            {
                if (!await ConfirmAsync("Stop after current and close?",
                    "Patch will stop before the next action and wait for any installer or source write to finish. Complete any open installer prompts.",
                    "Stop and wait")) return false;
                if (!job.IsCompleted) await StopAsync();
                await job;
            }
            else if (changing)
            {
                Notify("Finish the current action before closing Patch.");
                return false;
            }
            return Selected == 0 || await ConfirmAsync("Discard the unsubmitted plan?", "Pending selections are not saved. No manager actions will be started.", "Discard");
        };
        AddAccelerator(VirtualKey.F5, VirtualKeyModifiers.None, async () => await GuardAsync(() => CheckAsync(false)));
        AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, async () =>
        {
            if (view == 0) await GuardAsync(ResetFiltersAsync);
            else if (view == 3) findExcluded.Text = "";
            else if (view == 4) { findActivity.Text = ""; outcome.SelectedIndex = 0; }
        });
        AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
        {
            if (view is 1 or 2) GoTo(0);
            var field = view switch { 3 => findExcluded, 4 => findActivity, _ => search };
            field.Focus(FocusState.Keyboard);
            field.SelectAll();
        });
        AutomationProperties.SetName(search, "Search available updates");
        AutomationProperties.SetName(manager, "Package manager filter");
        AutomationProperties.SetName(scope, "Update status filter");
        AutomationProperties.SetName(findExcluded, "Search exclusions");
        AutomationProperties.SetName(findActivity, "Search activity");
        AutomationProperties.SetName(outcome, "Filter task outcomes");
        ToolTipService.SetToolTip(search, "Search updates (Ctrl+F). Press Esc to clear the filters.");
        search.TextChanged += async (_, _) =>
        {
            if (resetting) return;
            int token = ++revision;
            await Task.Delay(170);
            if (token == revision) await GuardAsync(() => UpdatesAsync(0));
        };
        manager.SelectionChanged += async (_, _) => { if (!resetting) await GuardAsync(() => UpdatesAsync(0)); };
        scope.SelectionChanged += async (_, _) => { if (!resetting) await GuardAsync(() => UpdatesAsync(0)); };
        findExcluded.TextChanged += (_, _) => ExclusionsPage(0);
        findActivity.TextChanged += (_, _) => HistoryPage(0);
        outcome.SelectionChanged += (_, _) => HistoryPage(0);
        AddPage("Updates", "\uE895", PageBody(updates, Row(manager, search, RustyUi.Toolbar(scope, ActionButton("Reset", ResetFiltersAsync)))), () => ShowAsync(0),
            RustyUi.Toolbar(PlanButton(), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Review plan", "\uE9D5", PageBody(new StackPanel { Spacing = 14, Children = { plan, batchPanel } }), () => ShowAsync(1),
            RustyUi.Toolbar(ActionButton("Clear plan", ClearPlanAsync), ActionButton("Check updates", () => CheckAsync(false))));
        AddPage("Managers", "\uE8B7", PageBody(managers), () => ShowAsync(2),
            RustyUi.Toolbar(PlanButton(), ActionButton("Refresh sources…", () => CheckAsync(true)), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Exclusions", "\uE711", PageBody(exclusions, findExcluded), () => ShowAsync(3),
            RustyUi.Toolbar(PlanButton(), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Activity", "\uE81C", PageBody(activity, Row(outcome, findActivity, ActionButton("Reset", () =>
        {
            findActivity.Text = "";
            outcome.SelectedIndex = 0;
            return Task.CompletedTask;
        }))), () => ShowAsync(4),
            RustyUi.Toolbar(PlanButton(), ActionButton("Export all JSON", () => ExclusiveAsync(ExportAsync)), ActionButton("Check updates", () => CheckAsync(false))));
    }

    private Button PlanButton()
    {
        var button = ActionButton("Review plan", () => Navigate(running && !applyingBatch ? 2 : 1));
        planButtons.Add(button);
        return button;
    }

    private void ShowProfileWarning(string? message)
    {
        foreach (var warning in profileWarnings)
        {
            warning.IsOpen = message != null;
            warning.Message = message ?? "";
        }
    }

    private Task ResetFiltersAsync()
    {
        resetting = true;
        search.Text = "";
        manager.SelectedIndex = scope.SelectedIndex = 0;
        resetting = false;
        return UpdatesAsync(0);
    }

    private Task ClearPlanAsync() => ExclusiveAsync(async () =>
    {
        if (Selected == 0) { Notify("No batch selections to clear."); return; }
        if (!await ConfirmAsync($"Clear {Selected} selected updates?", "This includes selections outside the current filter. No packages will be changed.", "Clear")) return;
        state = await CallAsync(new { op = "clear" });
        await ShowAsync(view);
    });

    private Task Navigate(int index, JsonElement? key = null)
    {
        single = key;
        GoTo(index);
        return Task.CompletedTask;
    }

    private async Task ExclusiveAsync(Func<Task> work)
    {
        if (changing || running || hostCheckingClose) { Notify("Finish the current action first."); return; }
        changing = true;
        try { await work(); }
        finally { changing = false; }
    }

    private async Task ShowAsync(int index)
    {
        view = index;
        planRevision++;
        if (running)
        {
            foreach (var button in planButtons) button.Content = "Progress";
            if (index == 1) RenderBatch(batchPage);
            return;
        }
        if (state.ValueKind != JsonValueKind.Object) state = await CallAsync(new { op = "status" });
        if (view != index || running) return;
        foreach (var button in planButtons) button.Content = $"Review plan ({Selected:N0})";
        string? blocked = state.GetProperty("blocked").GetString();
        ShowProfileWarning(blocked);
        if (blocked != null)
        {
            history = excluded = default;
            activity.Children.Clear();
            exclusions.Children.Clear();
            if (index is 3 or 4) return;
            if (index == 1)
            {
                single = null;
                plan.Children.Clear();
                plan.Children.Add(ActionButton("Browse listings", () => Navigate(0)));
                RenderBatch(batchPage);
                return;
            }
        }
        switch (index)
        {
            case 0: await UpdatesAsync(page); break;
            case 1:
                var key = single;
                single = null;
                await PlanAsync(key);
                RenderBatch(batchPage);
                break;
            case 2: ManagersPage(); break;
            case 3:
                excluded = await CallAsync(new { op = "exclusions" });
                ExclusionsPage(0);
                break;
            case 4:
                history = await CallAsync(new { op = "history" });
                HistoryPage(0, activityTarget);
                activityTarget = null;
                break;
        }
    }

    private Task ChangeAsync(object command) => ExclusiveAsync(async () =>
    {
        state = await CallAsync(command);
        await ShowAsync(view);
    });

    private IEnumerable<JsonElement> Managers => state.GetProperty("managers").EnumerateArray();
    private string[] Enabled => Managers.Select(m => m.GetProperty("name").ToString()).Where(n => !disabled.Contains(n)).ToArray();

    private static string ManagerStatus(JsonElement m)
    {
        if (m.GetProperty("error").ValueKind == JsonValueKind.String) return "Unavailable";
        if (m.GetProperty("count").ValueKind != JsonValueKind.Number) return "Not checked";
        var skipped = m.GetProperty("skipped").GetInt32();
        return $"{m.GetProperty("count")} updates" + (skipped > 0 ? $" · {skipped} skipped" : "");
    }

    private Border ManagerPanel(JsonElement managerInfo, bool editable)
    {
        var name = managerInfo.GetProperty("name").ToString();
        var enabled = !disabled.Contains(name);
        var panel = Stack();
        if (editable)
        {
            var toggle = ActionButton(enabled ? "Turn off" : "Turn on", () => ExclusiveAsync(async () =>
            {
                if (Selected != 0 && !await ConfirmAsync("Change managers?", "The current plan and listings will be cleared.", "Change")) return;
                state = await CallAsync(new { op = "reset" });
                if (enabled) disabled.Add(name); else disabled.Remove(name);
                page = 0;
                await ShowAsync(view);
            }));
            AutomationProperties.SetName(toggle, $"{toggle.Content} {name}");
            panel.Children.Add(RustyUi.Toolbar(Heading(name), toggle));
        }
        else panel.Children.Add(Heading(name));
        panel.Children.Add(RustyUi.Badge(enabled ? ManagerStatus(managerInfo) : "Off for this session"));
        panel.Children.Add(Note(managerInfo.GetProperty("source").ToString()));
        if (managerInfo.GetProperty("at").ValueKind == JsonValueKind.String)
            panel.Children.Add(Hint($"{managerInfo.GetProperty("version")}  ·  {managerInfo.GetProperty("at").GetDateTimeOffset().ToLocalTime():g}"));
        if (managerInfo.GetProperty("error").GetString() is string error) panel.Children.Add(Note(error));
        if (managerInfo.GetProperty("skipped").ValueKind == JsonValueKind.Number && managerInfo.GetProperty("skipped").GetInt32() > 0)
            panel.Children.Add(Note("Partial listing. Ambiguous, truncated or unsupported rows are skipped, including unrecognized hold annotations."));
        panel.Children.Add(Hint(managerInfo.GetProperty("setup").ToString()));
        return Card(panel);
    }

    private void ManagersPage()
    {
        managers.Children.Clear();
        managers.Children.Add(Hint("Choose managers for this session. Changing a manager clears the listings and plan. Patch does not install or enable managers in Windows."));
        managers.Children.Add(RustyUi.Tiles(Managers.Select(m => ManagerPanel(m, true)), 234, 3));
        managers.Children.Add(RustyUi.Inset(Hint("Check updates reads listings from configured feeds. Refresh sources also requests catalog updates and can change Scoop and its buckets.")));
    }

    private Task CheckAsync(bool refresh) => ExclusiveAsync(async () =>
    {
        if (state.ValueKind != JsonValueKind.Object) state = await CallAsync(new { op = "status" });
        var enabled = Enabled;
        if (enabled.Length == 0) { GoTo(2); Notify("Turn on a manager first."); return; }
        string detail = $"Check {string.Join(", ", enabled)}. This can contact configured feeds and clears the previous plan.";
        if (refresh)
        {
            if (enabled.Contains("WinGet")) detail += "\n\nWinGet refreshes its community catalog.";
            if (enabled.Contains("Chocolatey")) detail += "\n\nChocolatey queries enabled feeds.";
            if (enabled.Contains("Scoop")) detail += "\n\nScoop update can modify Scoop itself and its buckets.";
        }
        if (refresh ? !await AuthorizeRefreshAsync(detail) : !await ConfirmAsync("Check for updates?", detail, "Check")) return;
        await JobAsync(new { op = "check", managers = enabled, refresh, approved = true, authorizeSources = refresh });
    });

    private void Progress(string message, int completed = 0, int total = 0)
    {
        foreach (var item in indicators)
        {
            item.Panel.Visibility = ShowIf(running);
            item.Label.Text = message;
            item.Meter.IsIndeterminate = running && total == 0;
            item.Meter.Maximum = Math.Max(total, 1);
            item.Meter.Value = completed;
        }
    }

    private async Task StopAsync()
    {
        if (!running || stopping) return;
        stopping = true;
        Progress("Stopping safely. Finish any running installer or source write…");
        try { await CallAsync(new { op = "stop" }); }
        catch
        {
            stopping = false;
            throw;
        }
    }

    private async Task JobAsync(object request, JsonElement[]? targets = null)
    {
        activeJob = RunJobAsync(request, targets);
        try { await activeJob; }
        finally { activeJob = null; }
    }

    private async Task RunJobAsync(object request, JsonElement[]? targets)
    {
        running = true;
        bool applying = targets != null;
        stopping = false;
        revision++;
        planRevision++;
        Progress(applying ? "Starting reviewed updates…" : "Checking managers…");
        var started = System.Diagnostics.Stopwatch.StartNew();
        try
        {
            await CallAsync(request);
            foreach (var panel in new[] { updates, plan, managers, exclusions, activity }) panel.Children.Clear();
            state = history = excluded = default;
            page = 0;
            applyingBatch = applying;
            if (targets != null)
            {
                lastBatch = targets;
                batchResults.Clear();
                batchPage = 0;
            }
            foreach (var panel in applying ? new[] { updates, managers, exclusions, activity } : new[] { updates, plan, exclusions, activity })
                panel.Children.Add(Stack(RustyUi.Empty("\uE895", applying ? "Applying the reviewed plan" : "Checking managers",
                    applying ? "Review individual outcomes while the manager finishes. Activity reloads after the batch." :
                        "Listings will be available after the source checks finish."),
                    ActionButton(applying ? "View batch" : "View sources", () => Navigate(applying ? 1 : 2))));
            RenderBatch(batchPage);
            GoTo(applying ? 1 : 2);
            while (true)
            {
                await Task.Delay(240);
                var result = await CallAsync(new { op = "poll" });
                foreach (var report in result.GetProperty("managers").EnumerateArray())
                    managers.Children.Add(ManagerPanel(report, false));
                var entries = result.GetProperty("entries");
                foreach (var entry in entries.EnumerateArray())
                    batchResults[PackageId(entry.GetProperty("package"))] = entry.Clone();
                if (entries.GetArrayLength() > 0) RenderBatch(batchPage);
                if (result.GetProperty("error").GetString() is string failure) throw new PreviewException(failure);
                if (result.GetProperty("done").GetBoolean()) break;
                var done = result.GetProperty("completed").GetInt32();
                var total = result.GetProperty("total").GetInt32();
                Progress(stopping ? $"Stopping safely  ·  {done} of {total} finished" :
                    $"{done} of {total} finished  ·  {result.GetProperty("label")}  ·  {started.Elapsed.TotalSeconds:N0} s", done, total);
            }
        }
        finally
        {
            running = false;
            applyingBatch = false;
            RenderBatch(batchPage);
            Progress("");
            await GuardAsync(() => ShowAsync(view));
        }
        GoTo(applying ? 1 : 0);
        if (applying) NotifyBatchResult();
        else if (stopping) Notify("Stopped. Results may be partial.", InfoBarSeverity.Warning);
        else if (state.ValueKind == JsonValueKind.Object)
        {
            var failed = Managers.Count(m => m.GetProperty("error").ValueKind == JsonValueKind.String);
            var skipped = Managers.Sum(m => m.GetProperty("skipped").ValueKind == JsonValueKind.Number ? m.GetProperty("skipped").GetInt32() : 0);
            if (failed + skipped > 0)
                Notify($"Check incomplete: {failed} managers unavailable, {skipped} rows skipped. See Managers for details.", InfoBarSeverity.Warning);
            else Notify("Check complete. Review the proposed updates before adding them to your plan.");
        }
    }

    private object Filters(string op, int index = 0) => new
    {
        op, query = search.Text, manager = manager.SelectedIndex > 0 ? manager.SelectedItem.ToString() : null,
        scope = scope.SelectedItem?.ToString(), page = index
    };

    private Grid Pager(int index, int count, int pages, Func<int, Task> show)
    {
        var previous = ActionButton("Previous", () => show(index - 1));
        previous.IsEnabled = index > 0;
        var next = ActionButton("Next", () => show(index + 1));
        next.IsEnabled = index + 1 < pages;
        var navigation = RustyUi.Toolbar(previous, next);
        navigation.Visibility = ShowIf(pages > 1);
        return Row(Hint($"{count:N0} matches" + (pages > 1 ? $"  ·  Page {index + 1:N0} of {pages:N0}" : "")), new Grid(), navigation);
    }

    private static string Transition(JsonElement p) => $"{p.GetProperty("installed")} → {p.GetProperty("available")}";
    private static string PackageId(JsonElement p) => $"{p.GetProperty("manager")}  ·  {p.GetProperty("id")}";

    private static Grid PackageColumns(FrameworkElement package, FrameworkElement source, FrameworkElement installed,
        FrameworkElement available, FrameworkElement? choice, FrameworkElement? actions)
    {
        var columns = new List<(FrameworkElement, double)>();
        if (choice != null) columns.Add((choice, .6));
        columns.Add((package, 2.4));
        columns.Add((source, 1.85));
        columns.Add((installed, 1.26));
        columns.Add((available, 1.26));
        if (actions != null) columns.Add((actions, choice == null ? 1.25 : 2.2));
        return RustyUi.Cells(columns.ToArray());
    }

    private static Border PackageHeader(bool selectable, bool actions) => TableHead(PackageColumns(
        RustyUi.Cell("Package / ID", muted: true), RustyUi.Cell("Manager / feed", muted: true),
        RustyUi.Cell("Installed", numeric: true, muted: true), RustyUi.Cell("Available", numeric: true, muted: true),
        selectable ? RustyUi.Cell("Plan", muted: true) : null, actions ? RustyUi.Cell("Actions", muted: true) : null));

    private Grid PackageRow(JsonElement package, CheckBox? choice, FrameworkElement? actions)
    {
        var name = package.GetProperty("name").ToString();
        var id = package.GetProperty("id").ToString();
        var managerName = package.GetProperty("manager").ToString();
        var source = Managers.First(m => m.GetProperty("name").ToString() == managerName).GetProperty("source").ToString();
        TextBlock Version(string key)
        {
            var value = RustyUi.Cell(package.GetProperty(key).ToString(), numeric: true);
            value.IsTextSelectionEnabled = true;
            value.TextWrapping = TextWrapping.Wrap;
            value.TextTrimming = TextTrimming.None;
            return value;
        }
        var title = Detail(name, name == id ? "" : id);
        var feed = Detail(managerName, source);
        return TableRow(PackageColumns(title, feed, Version("installed"), Version("available"), choice, actions));
    }

    private async Task UpdatesAsync(int index)
    {
        if (running || state.ValueKind != JsonValueKind.Object) return;
        int token = ++revision;
        if (!state.GetProperty("checked").GetBoolean())
        {
            updates.Children.Clear();
            var enabled = Enabled;
            updates.Children.Add(RustyUi.Empty("\uE895", enabled.Length == 0 ? "Choose managers before checking" : "No listings checked yet",
                "Patch starts offline. Check updates (F5) may contact configured feeds. Nothing is updated until you approve the exact plan."));
            updates.Children.Add(Row(new FontIcon { Glyph = "\uE8B7", FontSize = 16 },
                Hint(enabled.Length > 0 ? $"Selected: {string.Join(", ", enabled)}" : "No managers selected."),
                ActionButton("Choose managers", () => Navigate(2))));
            updates.Children.Add(RustyUi.Tiles(Managers.Select(m => ManagerPanel(m, false)), 220, 3));
            return;
        }
        var data = await CallAsync(Filters("updates", index));
        if (token != revision) return;
        var blocked = data.GetProperty("blocked").GetString();
        ShowProfileWarning(blocked);
        page = data.GetProperty("page").GetInt32();
        var focused = Microsoft.UI.Xaml.Input.FocusManager.GetFocusedElement(Root.XamlRoot) as CheckBox;
        var restore = focused?.FocusState == FocusState.Keyboard ? focused.Tag as string : null;
        updates.Children.Clear();
        var sources = RustyUi.Toolbar(Managers.Where(m => !disabled.Contains(m.GetProperty("name").ToString()))
            .Select(m => RustyUi.Badge($"{m.GetProperty("name")}: {ManagerStatus(m)}")).ToArray());
        sources.Children.Add(ActionButton("Managers", () => Navigate(2)));
        updates.Children.Add(sources);
        var hiddenSelections = data.GetProperty("hidden").GetInt32();
        var addable = data.GetProperty("addable").GetInt32();
        var addCount = Math.Min(addable, 500 - Selected);
        var totals = Hint(blocked != null ? "Listings only. Exclusions and eligibility cannot be verified." :
            $"{state.GetProperty("eligible")} eligible  ·  {state.GetProperty("held")} held  ·  {state.GetProperty("excludedUpdates")} excluded" +
            (hiddenSelections > 0 ? $"\n{hiddenSelections} selections hidden by filters" : ""));
        var add = ActionButton("Add all matches", () => ChangeAsync(Filters("addMatches")));
        add.IsEnabled = addCount > 0;
        ToolTipService.SetToolTip(add, $"Add {addCount:N0} eligible updates across all pages");
        var remove = ActionButton("Remove matches", () => ChangeAsync(Filters("removeMatches")));
        remove.IsEnabled = blocked == null && Selected > hiddenSelections;
        var clear = ActionButton("Clear plan", ClearPlanAsync);
        clear.IsEnabled = Selected > 0;
        var actions = RustyUi.Toolbar(add, remove, clear);
        actions.HorizontalAlignment = HorizontalAlignment.Right;
        updates.Children.Add(RustyUi.Pair(totals, actions, 670, .72));
        if (addable > addCount) updates.Children.Add(Hint($"The 500-item limit allows {addCount} of {addable} additional matches. Narrow the search to choose others."));
        int count = data.GetProperty("count").GetInt32();
        if (count == 0)
        {
            updates.Children.Add(RustyUi.Empty("\uE721", "No matching recognized updates",
                "Reset filters with Esc and check exclusions and manager availability before assuming everything is up to date."));
            return;
        }
        updates.Children.Add(Pager(page, count, data.GetProperty("pages").GetInt32(), UpdatesAsync));
        var table = Stack(PackageHeader(selectable: true, actions: true));
        table.Spacing = 5;
        foreach (var row in data.GetProperty("rows").EnumerateArray())
        {
            var p = row.GetProperty("package");
            var key = row.GetProperty("key");
            bool include = row.GetProperty("selected").GetBoolean(), allowed = row.GetProperty("eligible").GetBoolean();
            bool hidden = row.GetProperty("excluded").GetBoolean();
            var pick = new CheckBox
            {
                IsChecked = include, IsEnabled = allowed && (include || Selected < 500),
                Tag = PackageId(p), MinWidth = 28, Padding = new(0), VerticalAlignment = VerticalAlignment.Center
            };
            if (pick.IsEnabled && restore == PackageId(p))
                pick.Loaded += (_, _) => pick.Focus(FocusState.Keyboard);
            AutomationProperties.SetName(pick, $"Include {PackageId(p)}, {Transition(p)}");
            pick.Click += async (_, _) =>
            {
                pick.IsChecked = include;
                await GuardAsync(() => ChangeAsync(new { op = "select", key, include = !include }));
            };
            var rowActions = RustyUi.Toolbar();
            if (p.GetProperty("held").GetBoolean()) rowActions.Children.Add(RustyUi.Badge("Held"));
            else if (allowed)
            {
                var review = ActionButton("Review", () => Navigate(1, key));
                AutomationProperties.SetName(review, $"Review only {PackageId(p)}");
                rowActions.Children.Add(review);
            }
            if (hidden) rowActions.Children.Add(RustyUi.Badge("Excluded"));
            if (blocked == null)
            {
                var toggle = ActionButton(hidden ? "Restore" : "Exclude", () => ChangeAsync(new { op = hidden ? "restore" : "exclude", key }));
                AutomationProperties.SetName(toggle, $"{toggle.Content} {PackageId(p)}");
                rowActions.Children.Add(toggle);
            }
            table.Children.Add(PackageRow(p, pick, rowActions));
        }
        updates.Children.Add(Card(table));
    }

    private async Task PlanAsync(JsonElement? key)
    {
        var token = ++planRevision;
        plan.Children.Clear();
        if (key == null && Selected == 0)
        {
            if (lastBatch.Length != 0)
            {
                plan.Children.Add(RustyUi.Toolbar(Hint("No updates selected."), ActionButton("Browse updates", () => Navigate(0))));
                return;
            }
            plan.Children.Add(RustyUi.Empty("\uE9D5", "No updates selected",
                "Choose updates individually or add eligible matches across pages. A plan can include up to 500 packages."));
            plan.Children.Add(ActionButton("Browse updates", () => Navigate(0), true));
            return;
        }
        var data = await CallAsync(new { op = "review", key });
        if (token != planRevision || running || view != 1) return;
        var items = data.GetProperty("items").EnumerateArray().ToArray();
        var ticket = data.GetProperty("ticket").GetUInt64();
        plan.Children.Clear();
        var heading = Heading(items.Length == 1 ? "1 proposed update" : $"{items.Length:N0} proposed updates");
        plan.Children.Add(key.HasValue
            ? Row(heading, new Grid(), ActionButton($"Back to batch ({Selected:N0})", () => Navigate(1))) : heading);
        plan.Children.Add(Hint(key == null ? "Review every row, including choices hidden by filters. Each package is rechecked before applying." :
            "This review covers one update only. Starting it clears any other selections."));
        var targets = new ListView { SelectionMode = ListViewSelectionMode.None, MaxHeight = 425 };
        AutomationProperties.SetName(targets, "Exact packages, feeds and versions in this review");
        foreach (var p in items)
        {
            var id = p.GetProperty("id").ToString();
            var name = p.GetProperty("manager").ToString();
            Button? remove = null;
            if (!key.HasValue)
            {
                remove = ActionButton("Remove", () => ChangeAsync(new { op = "select", key = new { manager = name, id }, include = false }));
                AutomationProperties.SetName(remove, $"Remove {PackageId(p)} from plan");
            }
            var row = new ListViewItem
            {
                Style = StyleFor("ResultItem"), Padding = new(0), Margin = new(0, 2, 0, 2),
                Content = PackageRow(p, null, remove)
            };
            AutomationProperties.SetName(row, $"{PackageId(p)}, {Transition(p)}");
            targets.Items.Add(row);
        }
        string caution = "Save work and close affected apps. Managers may download and run installers and scripts, add dependencies, request permission or require a restart. There is no automatic rollback.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "WinGet"))
            caution += "\n\nWinGet targets exact IDs and versions from the community catalog. Patch does not accept source or package agreements for you.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "Chocolatey"))
            caution += "\n\nChocolatey uses --yes to approve prompts and scripts. Review package terms before proceeding.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "Scoop"))
            caution += "\n\nScoop targets a package name. Its bucket version may change, and Scoop or its buckets may refresh.";
        var consent = Consent("I reviewed the targets and authorize these manager actions.");
        var apply = ActionButton("Apply updates", () => ExclusiveAsync(async () =>
        {
            if (token != planRevision || consent.IsChecked != true || !await ConfirmAsync($"Apply {items.Length} reviewed updates?", caution, "Apply updates")) return;
            consent.IsChecked = false;
            await JobAsync(new { op = "apply", approved = true, ticket }, items);
        }), true);
        apply.Visibility = Visibility.Collapsed;
        consent.Checked += (_, _) => apply.Visibility = Visibility.Visible;
        consent.Unchecked += (_, _) => apply.Visibility = Visibility.Collapsed;
        var packages = Card(Stack(PackageHeader(selectable: false, actions: !key.HasValue), targets));
        var authorize = Card(Stack(Heading("Before applying"), Note(caution), consent, apply));
        plan.Children.Add(RustyUi.Pair(packages, authorize, 1090, 1.9));
    }

    private void ExclusionsPage(int index)
    {
        if (excluded.ValueKind != JsonValueKind.Array) return;
        exclusions.Children.Clear();
        exclusions.Children.Add(Hint("Excluded manager IDs stay out of plans across restarts. Restoring one does not update it or change manager pins."));
        var rows = excluded.EnumerateArray().Where(e => PackageId(e).Contains(findExcluded.Text.Trim(), StringComparison.OrdinalIgnoreCase)).ToArray();
        if (rows.Length == 0)
        {
            exclusions.Children.Add(excluded.GetArrayLength() == 0
                ? RustyUi.Empty("\uE711", "No excluded packages", "Use Exclude on an update to keep that exact package and manager out of future plans.")
                : RustyUi.Empty("\uE721", "No matching exclusions", "Clear the search with Esc to see all exclusions."));
            return;
        }
        exclusions.Children.Add(Pager(index, rows.Length, (rows.Length + 29) / 30, i => { ExclusionsPage(i); return Task.CompletedTask; }));
        static Grid Entry(FrameworkElement source, FrameworkElement id, FrameworkElement action) =>
            RustyUi.Cells((source, 1.35), (id, 4), (action, 1.1));
        var table = Stack(TableHead(Entry(RustyUi.Cell("Manager", muted: true), RustyUi.Cell("Package ID", muted: true),
            RustyUi.Cell("Action", muted: true))));
        foreach (var key in rows.Skip(index * 30).Take(30))
        {
            var restore = ActionButton("Restore", () => ChangeAsync(new { op = "restore", key }));
            AutomationProperties.SetName(restore, $"Restore {PackageId(key)}");
            table.Children.Add(TableRow(Entry(Note(key.GetProperty("manager").ToString()), Note(key.GetProperty("id").ToString()), restore)));
        }
        exclusions.Children.Add(Card(table));
    }

    private Task ViewEntryAsync(JsonElement entry)
    {
        findActivity.Text = entry.GetProperty("package").GetProperty("id").ToString();
        outcome.SelectedIndex = 0;
        activityTarget = entry;
        return Navigate(4);
    }

    private void HistoryPage(int index, JsonElement? target = null)
    {
        if (history.ValueKind != JsonValueKind.Array) return;
        activity.Children.Clear();
        activity.Children.Add(Hint("Latest 500 update tasks. A successful exit does not verify the installed version. Check updates again to confirm."));
        var rows = history.EnumerateArray().Where(entry =>
        {
            var p = entry.GetProperty("package");
            var status = entry.GetProperty("status").ToString();
            if (outcome.SelectedIndex switch
                {
                    1 => status is not ("Failed" or "FailedCheck" or "Changed" or "Interrupted"),
                    2 => status != "Restart", 3 => status != "Completed", 4 => status != "Stopped", _ => false
                }) return false;
            return $"{PackageId(p)} {p.GetProperty("name")} {Transition(p)} {entry.GetProperty("label")} {entry.GetProperty("source")} {entry.GetProperty("exit")}"
                .Contains(findActivity.Text.Trim(), StringComparison.OrdinalIgnoreCase);
        }).ToArray();
        var focus = target is not { } selected ? -1 : Array.FindIndex(rows, entry =>
            PackageId(entry.GetProperty("package")) == PackageId(selected.GetProperty("package"))
            && entry.GetProperty("started").GetString() == selected.GetProperty("started").GetString());
        if (focus >= 0) index = focus / 30;
        if (rows.Length == 0)
        {
            activity.Children.Add(history.GetArrayLength() == 0
                ? RustyUi.Empty("\uE81C", "No update tasks recorded", "Outcomes and exit codes appear here after you authorize a plan.")
                : RustyUi.Empty("\uE721", "No matching tasks", "Reset the outcome and search filters to see all recorded tasks."));
            return;
        }
        activity.Children.Add(Pager(index, rows.Length, (rows.Length + 29) / 30, i => { HistoryPage(i); return Task.CompletedTask; }));
        for (int i = index * 30; i < Math.Min(rows.Length, (index + 1) * 30); i++)
        {
            var entry = rows[i];
            var p = entry.GetProperty("package");
            var status = entry.GetProperty("label").ToString();
            var started = entry.GetProperty("started").GetDateTimeOffset();
            var package = Stack(RustyUi.Cell(p.GetProperty("name").ToString()), RustyUi.Cell(PackageId(p), muted: true));
            var when = Stack(RustyUi.Cell(started.ToLocalTime().ToString("g"), numeric: true),
                RustyUi.Cell(entry.GetProperty("source").ToString(), muted: true));
            package.Spacing = when.Spacing = 2;
            var header = RustyUi.Cells((package, 2.4), (RustyUi.Cell(Transition(p), numeric: true), 1.6),
                (RustyUi.Badge(status), 1.3), (when, 1.65));
            var text = $"{PackageId(p)}   ·   {Transition(p)}\n{p.GetProperty("name")}   ·   {entry.GetProperty("source")}\n{entry.GetProperty("detail")}\nStarted {started:u}";
            if (entry.GetProperty("finished").ValueKind == JsonValueKind.String)
                text += $"  ·  Finished {entry.GetProperty("finished").GetDateTimeOffset():u}";
            if (entry.GetProperty("exit").ValueKind == JsonValueKind.Number)
            {
                var code = entry.GetProperty("exit").GetUInt32();
                text += $"\nExit {code} (0x{code:X8})";
            }
            var item = new Expander { Header = header, Content = Note(text), IsExpanded = i == focus,
                HorizontalAlignment = HorizontalAlignment.Stretch, HorizontalContentAlignment = HorizontalAlignment.Stretch };
            AutomationProperties.SetName(item, $"{status}, {PackageId(p)}, {Transition(p)}, {started.ToLocalTime():g}");
            activity.Children.Add(item);
            if (i == focus) item.Loaded += (_, _) => item.StartBringIntoView();
        }
    }

    private async Task ExportAsync()
    {
        if (history.ValueKind != JsonValueKind.Array || history.GetArrayLength() == 0) { Notify("No task history to export."); return; }
        var path = await OpenFolderAsync();
        if (path == null || hostDialog || hostClosing) return;
        var name = new TextBox { Header = "New JSON file name", Text = $"Patch-updates-{DateTime.UtcNow:yyyyMMdd-HHmmss}.json", MaxLength = 180 };
        var dialog = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = "Export all activity?",
            PrimaryButtonText = "Export", CloseButtonText = "Cancel", DefaultButton = ContentDialogButton.Close,
            Content = new ScrollViewer { MaxHeight = 300, Content = new StackPanel { Spacing = 10, Children =
            {
                Note($"All {history.GetArrayLength()} tasks include manager names, package IDs, versions, dates and outcomes. Filters do not limit this export."),
                Note(path), name, Note("Use a new file name. Existing files are never replaced.")
            }}}
        };
        name.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = name.Text.Length > 5 && name.Text.EndsWith(".json", StringComparison.OrdinalIgnoreCase);
        hostDialog = true;
        try { if (await dialog.ShowAsync() != ContentDialogResult.Primary) return; }
        finally { hostDialog = false; }
        var saved = await CallAsync(new { op = "export", path, name = name.Text, approved = true });
        Notify($"Saved {saved}", InfoBarSeverity.Success);
    }
}
