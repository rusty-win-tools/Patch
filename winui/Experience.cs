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
    private static StackPanel Line(params UIElement[] children)
    {
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var child in children) row.Children.Add(child);
        return row;
    }

    private Grid PageBody(StackPanel body, FrameworkElement? tools = null)
    {
        var label = Caption("");
        var meter = new ProgressBar { IsIndeterminate = true };
        var status = new StackPanel { Spacing = 7, Visibility = Visibility.Collapsed, Children =
        {
            Row(new ProgressRing { Width = 22, Height = 22, IsActive = true }, label,
                Line(ActionButton("Progress", () => Navigate(applyingBatch ? 1 : 2)), ActionButton("Stop after current", StopAsync))),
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
        var scroll = new ScrollViewer { Content = body };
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
        AddPage("Updates", "\uE895", PageBody(updates, Row(manager, search, Line(scope, ActionButton("Reset", ResetFiltersAsync)))), () => ShowAsync(0),
            Line(PlanButton(), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Review plan", "\uE9D5", PageBody(new StackPanel { Spacing = 14, Children = { plan, batchPanel } }), () => ShowAsync(1),
            Line(ActionButton("Clear plan", ClearPlanAsync), ActionButton("Check updates", () => CheckAsync(false))));
        AddPage("Managers", "\uE8B7", PageBody(managers), () => ShowAsync(2),
            Line(PlanButton(), ActionButton("Refresh sources…", () => CheckAsync(true)), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Exclusions", "\uE711", PageBody(exclusions, findExcluded), () => ShowAsync(3),
            Line(PlanButton(), ActionButton("Check updates", () => CheckAsync(false), true)));
        AddPage("Activity", "\uE81C", PageBody(activity, Row(outcome, findActivity, ActionButton("Reset", () =>
        {
            findActivity.Text = "";
            outcome.SelectedIndex = 0;
            return Task.CompletedTask;
        }))), () => ShowAsync(4),
            Line(PlanButton(), ActionButton("Export all JSON", () => ExclusiveAsync(ExportAsync)), ActionButton("Check updates", () => CheckAsync(false))));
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
        foreach (var button in planButtons) button.Content = $"Plan ({Selected})";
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

    private void ManagersPage()
    {
        managers.Children.Clear();
        managers.Children.Add(Card(Note("Choose sources for this session. Changes clear prior checks and the plan. No manager is installed or enabled in Windows by Patch.")));
        foreach (var m in Managers)
        {
            var name = m.GetProperty("name").ToString();
            var enabled = !disabled.Contains(name);
            var toggle = ActionButton(enabled ? "Turn off" : "Turn on", () => ExclusiveAsync(async () =>
            {
                if (Selected != 0 && !await ConfirmAsync("Change managers?", "The current plan and listings will be cleared.", "Change")) return;
                state = await CallAsync(new { op = "reset" });
                if (enabled) disabled.Add(name); else disabled.Remove(name);
                page = 0;
                await ShowAsync(view);
            }));
            AutomationProperties.SetName(toggle, $"{toggle.Content} {name}");
            var card = new StackPanel { Spacing = 7, Children =
            {
                Row(Heading(name), Caption(enabled ? ManagerStatus(m) : "Off for this session"), toggle),
                Label(m.GetProperty("source").ToString()), Note(m.GetProperty("setup").ToString())
            }};
            if (m.GetProperty("at").ValueKind == JsonValueKind.String)
                card.Children.Add(Caption($"{m.GetProperty("version")}  ·  {m.GetProperty("at").GetDateTimeOffset().ToLocalTime():g}"));
            if (m.GetProperty("skipped").ValueKind == JsonValueKind.Number && m.GetProperty("skipped").GetInt32() > 0)
                card.Children.Add(Note("Partial listing. Ambiguous, held annotations with unsupported formats and truncated rows are never guessed."));
            if (m.GetProperty("error").GetString() is string error) card.Children.Add(Note(error));
            managers.Children.Add(Card(card));
        }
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
                panel.Children.Add(Card(new StackPanel { Spacing = 8, Children =
                {
                    Note(applying ? "Review individual outcomes while the manager finishes. Activity reloads after the batch." :
                        "Source checks are in progress. Listings will be available after the checks finish."),
                    ActionButton(applying ? "View batch" : "View sources", () => Navigate(applying ? 1 : 2))
                }}));
            RenderBatch(batchPage);
            GoTo(applying ? 1 : 2);
            while (true)
            {
                await Task.Delay(240);
                var result = await CallAsync(new { op = "poll" });
                foreach (var report in result.GetProperty("managers").EnumerateArray())
                {
                    var card = new StackPanel { Spacing = 7, Children =
                    {
                        Heading(report.GetProperty("name").ToString()), Label(ManagerStatus(report)),
                        Caption($"{report.GetProperty("version")}  ·  {report.GetProperty("source")}")
                    }};
                    if (report.GetProperty("error").GetString() is string error) card.Children.Add(Note(error));
                    managers.Children.Add(Card(card));
                }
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
        previous.Visibility = ShowIf(index > 0);
        var next = ActionButton("Next", () => show(index + 1));
        next.Visibility = ShowIf(index + 1 < pages);
        return Row(previous, Caption($"{count} matches  ·  Page {index + 1} of {pages}"), next);
    }

    private static string Transition(JsonElement p) => $"{p.GetProperty("installed")} → {p.GetProperty("available")}";
    private static string PackageId(JsonElement p) => $"{p.GetProperty("manager")}  ·  {p.GetProperty("id")}";
    private static StackPanel Description(JsonElement p) => new() { Spacing = 3, Children =
    {
        Label(p.GetProperty("name").ToString()), Note(PackageId(p)), Note(Transition(p))
    }};

    private async Task UpdatesAsync(int index)
    {
        if (running || state.ValueKind != JsonValueKind.Object) return;
        int token = ++revision;
        if (!state.GetProperty("checked").GetBoolean())
        {
            updates.Children.Clear();
            updates.Children.Add(Card(new StackPanel { Spacing = 10, Children =
            {
                Heading("Review available upgrades"),
                Note("Patch starts offline. Checking installed package managers may contact configured feeds. Nothing is updated until you approve the exact plan."),
                Note(Enabled.Length > 0 ? "Selected: " + string.Join(", ", Enabled) : "No managers selected."),
                ActionButton("Choose managers", () => Navigate(2))
            }}));
            foreach (var source in Managers)
            {
                var name = source.GetProperty("name").ToString();
                updates.Children.Add(Card(new StackPanel { Spacing = 5, Children =
                {
                    Label($"{name}   ·   {(disabled.Contains(name) ? "Off" : "Not checked")}"),
                    Caption(source.GetProperty("source").ToString()), Note(source.GetProperty("setup").ToString())
                }}));
            }
            return;
        }
        var data = await CallAsync(Filters("updates", index));
        if (token != revision) return;
        var blocked = data.GetProperty("blocked").GetString();
        ShowProfileWarning(blocked);
        page = data.GetProperty("page").GetInt32();
        updates.Children.Clear();
        var stats = string.Join("   ·   ", Managers.Where(m => !disabled.Contains(m.GetProperty("name").ToString()))
            .Select(m => $"{m.GetProperty("name")}: {ManagerStatus(m)}"));
        updates.Children.Add(Row(new FontIcon { Glyph = "\uE946" }, Note(stats), ActionButton("Sources", () => Navigate(2))));
        var hiddenSelections = data.GetProperty("hidden").GetInt32();
        var addable = data.GetProperty("addable").GetInt32();
        var addCount = Math.Min(addable, 500 - Selected);
        updates.Children.Add(Caption(blocked != null ? "Listings only. Exclusions and eligibility cannot be verified." :
            $"{state.GetProperty("eligible")} eligible  ·  {state.GetProperty("held")} held  ·  {state.GetProperty("excludedUpdates")} excluded" +
            (hiddenSelections > 0 ? $"  ·  {hiddenSelections} selections hidden by filters" : "")));
        var add = ActionButton("Add all matches", () => ChangeAsync(Filters("addMatches")));
        add.IsEnabled = addCount > 0;
        var remove = ActionButton("Remove matches", () => ChangeAsync(Filters("removeMatches")));
        remove.IsEnabled = blocked == null && Selected > hiddenSelections;
        var clear = ActionButton("Clear plan", ClearPlanAsync);
        clear.IsEnabled = Selected > 0;
        updates.Children.Add(Line(add, remove, ActionButton($"Review plan ({data.GetProperty("selected")})", () => Navigate(1), true), clear));
        if (addable > addCount) updates.Children.Add(Caption($"The 500-item limit allows {addCount} of {addable} additional matches. Narrow the search to choose others."));
        int count = data.GetProperty("count").GetInt32();
        if (count == 0)
        {
            updates.Children.Add(Card(Note("No matching recognized updates. Check your filters, exclusions and manager availability before assuming everything is up to date.")));
            return;
        }
        updates.Children.Add(Pager(page, count, data.GetProperty("pages").GetInt32(), UpdatesAsync));
        foreach (var row in data.GetProperty("rows").EnumerateArray())
        {
            var p = row.GetProperty("package");
            var key = row.GetProperty("key");
            bool include = row.GetProperty("selected").GetBoolean(), allowed = row.GetProperty("eligible").GetBoolean();
            bool hidden = row.GetProperty("excluded").GetBoolean();
            var pick = new CheckBox { IsChecked = include, IsEnabled = allowed && (include || Selected < 500), MinWidth = 30 };
            AutomationProperties.SetName(pick, $"Include {PackageId(p)}");
            pick.Click += async (_, _) =>
            {
                pick.IsChecked = include;
                await GuardAsync(() => ChangeAsync(new { op = "select", key, include = !include }));
            };
            var actions = Line();
            if (p.GetProperty("held").GetBoolean()) actions.Children.Add(Caption("Held"));
            else if (allowed) actions.Children.Add(ActionButton("Review", () => Navigate(1, key)));
            if (blocked == null)
                actions.Children.Add(ActionButton(hidden ? "Restore" : "Exclude",
                    () => ChangeAsync(new { op = hidden ? "restore" : "exclude", key })));
            var description = Description(p);
            description.Children.Add(Caption(Managers.First(m => m.GetProperty("name").ToString() == p.GetProperty("manager").ToString())
                .GetProperty("source").ToString() + (hidden ? "  ·  Excluded" : "")));
            updates.Children.Add(Card(Row(pick, description, actions)));
        }
    }

    private async Task PlanAsync(JsonElement? key)
    {
        var token = ++planRevision;
        plan.Children.Clear();
        if (key == null && Selected == 0)
        {
            if (lastBatch.Length != 0)
            {
                plan.Children.Add(Line(Caption("No updates selected."), ActionButton("Browse updates", () => Navigate(0))));
                return;
            }
            plan.Children.Add(Card(new StackPanel { Spacing = 8, Children =
            {
                Heading("No updates selected"), Note("Choose updates individually or add all eligible matches across pages. A plan can include up to 500 packages."),
                ActionButton("Browse updates", () => Navigate(0), true)
            }}));
            return;
        }
        var data = await CallAsync(new { op = "review", key });
        if (token != planRevision || running || view != 1) return;
        var items = data.GetProperty("items").EnumerateArray().ToArray();
        var ticket = data.GetProperty("ticket").GetUInt64();
        plan.Children.Clear();
        plan.Children.Add(Heading($"{items.Length} proposed updates"));
        plan.Children.Add(Note(key == null ? "Includes all choices, even those hidden by filters. Each package is rechecked before applying." :
            "This review covers one update only. Starting it clears any other selections."));
        if (key.HasValue) plan.Children.Add(ActionButton($"Back to batch ({Selected})", () => Navigate(1)));
        foreach (var p in items)
        {
            var id = p.GetProperty("id").ToString();
            var name = p.GetProperty("manager").ToString();
            var description = Description(p);
            var feed = Managers.First(m => m.GetProperty("name").ToString() == name);
            description.Children.Add(Caption(feed.GetProperty("source").ToString()));
            FrameworkElement remove = key.HasValue ? new Grid() :
                ActionButton("Remove", () => ChangeAsync(new { op = "select", key = new { manager = name, id }, include = false }));
            plan.Children.Add(Card(Row(new FontIcon { Glyph = "\uE895" }, description, remove)));
        }
        string caution = "Save work and close affected apps. Managers may download and run installers and scripts, add dependencies, request permission or require a restart. There is no automatic rollback.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "WinGet"))
            caution += "\n\nWinGet targets exact IDs and versions from the community catalog. Patch does not accept source or package agreements for you.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "Chocolatey"))
            caution += "\n\nChocolatey uses --yes to approve prompts and scripts. Review package terms before proceeding.";
        if (items.Any(p => p.GetProperty("manager").ToString() == "Scoop"))
            caution += "\n\nScoop targets a package name. Its bucket version may change, and Scoop or its buckets may refresh.";
        var consent = new CheckBox { Content = "I reviewed the targets and authorize these manager actions." };
        var apply = ActionButton("Apply updates", () => ExclusiveAsync(async () =>
        {
            if (token != planRevision || consent.IsChecked != true || !await ConfirmAsync($"Apply {items.Length} reviewed updates?", caution, "Apply updates")) return;
            consent.IsChecked = false;
            await JobAsync(new { op = "apply", approved = true, ticket }, items);
        }), true);
        apply.Visibility = Visibility.Collapsed;
        consent.Checked += (_, _) => apply.Visibility = Visibility.Visible;
        consent.Unchecked += (_, _) => apply.Visibility = Visibility.Collapsed;
        plan.Children.Add(Card(new StackPanel { Spacing = 10, Children = { Note(caution), consent, apply } }));
    }

    private void ExclusionsPage(int index)
    {
        if (excluded.ValueKind != JsonValueKind.Array) return;
        exclusions.Children.Clear();
        exclusions.Children.Add(Note("Excluded manager IDs stay out of plans across restarts. Restoring one does not update it or change manager pins."));
        var rows = excluded.EnumerateArray().Where(e => PackageId(e).Contains(findExcluded.Text.Trim(), StringComparison.OrdinalIgnoreCase)).ToArray();
        if (rows.Length == 0) exclusions.Children.Add(Card(Note("No matching exclusions.")));
        else exclusions.Children.Add(Pager(index, rows.Length, (rows.Length + 29) / 30, i => { ExclusionsPage(i); return Task.CompletedTask; }));
        foreach (var key in rows.Skip(index * 30).Take(30))
            exclusions.Children.Add(Card(Row(new FontIcon { Glyph = "\uE711" }, Note(PackageId(key)),
                ActionButton("Restore", () => ChangeAsync(new { op = "restore", key })))));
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
        activity.Children.Add(Note("Latest 500 update tasks. A successful exit does not verify the installed version. Check updates again to confirm."));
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
        if (rows.Length == 0) activity.Children.Add(Card(Note("No matching task history.")));
        else activity.Children.Add(Pager(index, rows.Length, (rows.Length + 29) / 30, i => { HistoryPage(i); return Task.CompletedTask; }));
        for (int i = index * 30; i < Math.Min(rows.Length, (index + 1) * 30); i++)
        {
            var entry = rows[i];
            var p = entry.GetProperty("package");
            var title = $"{entry.GetProperty("label")}  ·  {PackageId(p)}  ·  {Transition(p)}";
            var text = $"{p.GetProperty("name")}   ·   {entry.GetProperty("source")}\n{entry.GetProperty("detail")}\nStarted {entry.GetProperty("started").GetDateTimeOffset():u}";
            if (entry.GetProperty("finished").ValueKind == JsonValueKind.String)
                text += $"  ·  Finished {entry.GetProperty("finished").GetDateTimeOffset():u}";
            if (entry.GetProperty("exit").ValueKind == JsonValueKind.Number)
            {
                var code = entry.GetProperty("exit").GetUInt32();
                text += $"\nExit {code} (0x{code:X8})";
            }
            var item = new Expander { Header = Note(title), Content = Note(text), IsExpanded = i == focus, HorizontalAlignment = HorizontalAlignment.Stretch };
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
