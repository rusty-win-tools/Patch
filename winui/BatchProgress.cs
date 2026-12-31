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

    private async Task<bool> AuthorizeRefreshAsync(string message)
    {
        if (hostClosing || hostDialog) return false;
        var consent = new CheckBox { Content = "I reviewed and authorize these manager actions." };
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
        batchPanel.Children.Add(Heading(applyingBatch ? "Batch in progress" : "Last batch"));
        batchPanel.Children.Add(Label($"{done} of {lastBatch.Length} finished"));
        batchPanel.Children.Add(meter);
        var restart = CountBatch("Restart");
        if (restart > 0)
            batchPanel.Children.Add(Note($"{restart} package(s) reported a restart is required. Save work and restart when ready."));
        if (!running)
        {
            batchPanel.Children.Add(Note("Manager exit codes do not prove the installed version. Check updates again before preparing another plan."));
            batchPanel.Children.Add(Line(ActionButton("View activity", () => Navigate(4)), ActionButton("Check again", () => CheckAsync(false))));
        }
        if (lastBatch.Length > 30)
            batchPanel.Children.Add(Pager(index, lastBatch.Length, (lastBatch.Length + 29) / 30,
                next => { RenderBatch(next); return Task.CompletedTask; }));
        foreach (var target in lastBatch.Skip(index * 30).Take(30))
        {
            var package = PackageId(target);
            bool recorded = batchResults.TryGetValue(package, out var result);
            bool unconfirmed = recorded && !applyingBatch && result.GetProperty("status").ToString() == "Running";
            var label = !recorded ? applyingBatch ? "Queued" : "Not run" :
                unconfirmed ? "Unconfirmed" : result.GetProperty("label").ToString();
            var status = Label(label);
            var details = new StackPanel { Spacing = 4, Children =
            {
                Note(package), Caption($"{target.GetProperty("name")}  ·  {Transition(target)}")
            }};
            if (recorded)
            {
                var detail = unconfirmed ? "No final result was saved. Check installed versions before retrying." : result.GetProperty("detail").ToString();
                if (result.GetProperty("exit").ValueKind == JsonValueKind.Number)
                {
                    uint code = result.GetProperty("exit").GetUInt32();
                    detail += $"   ·   Exit {code} (0x{code:X8})";
                }
                details.Children.Add(Note(detail));
            }
            FrameworkElement action = recorded && !running
                ? ActionButton("Details", () => ViewEntryAsync(result))
                : new Grid();
            if (action is Button) AutomationProperties.SetName(action, $"View activity for {package}");
            batchPanel.Children.Add(Card(Row(status, details, action)));
        }
    }
}
