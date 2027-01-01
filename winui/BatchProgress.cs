using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using System.Text.Json;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private readonly StackPanel batchPanel = new() { Spacing = 10 };
    private readonly Dictionary<string, JsonElement> batchResults = [];
    private JsonElement[] lastBatch = [];
    private bool applyingBatch;
    private int batchPage;

    private static CheckBox Consent(string text)
    {
        var box = new CheckBox
        {
            Content = new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap },
            HorizontalAlignment = HorizontalAlignment.Stretch
        };
        AutomationProperties.SetName(box, text);
        return box;
    }

    private async Task<bool> AuthorizeRefreshAsync(string message)
    {
        if (hostClosing || hostDialog) return false;
        var consent = Consent("I reviewed and authorize these manager actions.");
        var prompt = new ContentDialog
        {
            XamlRoot = Root.XamlRoot, RequestedTheme = Root.RequestedTheme, Title = "Refresh selected sources?",
            Content = new ScrollViewer { MaxHeight = 315, Content = new StackPanel
                { Spacing = 12, Children = { Note(message), consent } } },
            PrimaryButtonText = "Refresh sources", CloseButtonText = "Cancel", IsPrimaryButtonEnabled = false,
            DefaultButton = ContentDialogButton.Close
        };
        consent.Checked += (_, _) => prompt.IsPrimaryButtonEnabled = true;
        consent.Unchecked += (_, _) => prompt.IsPrimaryButtonEnabled = false;
        hostDialog = true;
        try { return await prompt.ShowAsync() == ContentDialogResult.Primary && consent.IsChecked == true; }
        finally { hostDialog = false; }
    }

    private int CountBatch(params string[] outcomes) =>
        batchResults.Values.Count(result => outcomes.Contains(result.GetProperty("status").ToString()));

    private void NotifyBatchResult()
    {
        int attention = CountBatch("Failed", "FailedCheck", "Changed", "Running", "Interrupted");
        int restart = CountBatch("Restart");
        int stopped = CountBatch("Stopped") + lastBatch.Length - batchResults.Count;
        Notify($"{CountBatch("Completed")} completed  ·  {restart} restart required  ·  {attention} need attention  ·  {stopped} not run. Recheck to verify.",
            restart + stopped + attention > 0 ? InfoBarSeverity.Warning : InfoBarSeverity.Informational);
    }

    private void RenderBatch(int index)
    {
        batchPanel.Children.Clear();
        if (lastBatch.Length == 0) return;
        batchPage = index;
        int done = batchResults.Count - CountBatch("Running");
        var meter = new ProgressBar { Maximum = lastBatch.Length, Value = done };
        AutomationProperties.SetName(meter, "Finished update tasks");
        batchPanel.Children.Add(Row(Heading(applyingBatch ? "Batch in progress" : "Last batch"), new Grid(),
            RustyUi.Badge($"{done:N0} of {lastBatch.Length:N0} finished")));
        batchPanel.Children.Add(meter);
        var restart = CountBatch("Restart");
        if (restart > 0)
            batchPanel.Children.Add(Note($"{restart} package(s) reported a restart is required. Save work and restart when ready."));
        if (!running)
        {
            batchPanel.Children.Add(Hint("Manager exit codes do not prove the installed version. Check updates again before preparing another plan."));
            batchPanel.Children.Add(RustyUi.Toolbar(ActionButton("View activity", () => Navigate(4)), ActionButton("Check again", () => CheckAsync(false))));
        }
        if (lastBatch.Length > 30)
            batchPanel.Children.Add(Pager(index, lastBatch.Length, (lastBatch.Length + 29) / 30,
                next => { RenderBatch(next); return Task.CompletedTask; }));
        Grid Columns(FrameworkElement target, FrameworkElement result, FrameworkElement exit, FrameworkElement action) =>
            running ? RustyUi.Cells((target, 2.8), (result, 3.6), (exit, 1.2))
                : RustyUi.Cells((target, 2.8), (result, 3.6), (exit, 1.2), (action, 1.2));
        var table = Stack(TableHead(Columns(RustyUi.Cell("Target", muted: true), RustyUi.Cell("Outcome", muted: true),
            RustyUi.Cell("Exit code", numeric: true, muted: true), RustyUi.Cell("Activity", muted: true))));
        foreach (var target in lastBatch.Skip(index * 30).Take(30))
        {
            var package = PackageId(target);
            bool recorded = batchResults.TryGetValue(package, out var result);
            bool unconfirmed = recorded && !applyingBatch && result.GetProperty("status").ToString() == "Running";
            var label = !recorded ? applyingBatch ? "Queued" : "Not run" :
                unconfirmed ? "Unconfirmed" : result.GetProperty("label").ToString();
            var details = Detail(target.GetProperty("name").ToString(), $"{package}\n{Transition(target)}");
            var detail = "";
            var exit = RustyUi.Cell("—", numeric: true);
            exit.IsTextSelectionEnabled = true;
            exit.TextWrapping = TextWrapping.Wrap;
            exit.TextTrimming = TextTrimming.None;
            if (recorded)
            {
                detail = unconfirmed ? "No final result was saved. Check installed versions before retrying." : result.GetProperty("detail").ToString();
                if (result.GetProperty("exit").ValueKind == JsonValueKind.Number)
                {
                    uint code = result.GetProperty("exit").GetUInt32();
                    exit.Text = $"{code}\n0x{code:X8}";
                }
            }
            FrameworkElement action = recorded && !running
                ? ActionButton("Details", () => ViewEntryAsync(result))
                : new Grid();
            if (action is Button) AutomationProperties.SetName(action, $"View activity for {package}");
            table.Children.Add(TableRow(Columns(details, Detail(label, detail), exit, action)));
        }
        batchPanel.Children.Add(Card(table));
    }
}
