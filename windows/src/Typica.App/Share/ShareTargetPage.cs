using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core.Ffi;
using Typica.Core.Share;

namespace Typica.App.Share;

public sealed class ShareTargetPage : Page
{
    private readonly TextBox _titleBox = new() { PlaceholderText = "Title" };
    private readonly TextBox _bodyBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 180, PlaceholderText = "Paste URL, Markdown, or note..." };
    private readonly TextBox _tagsBox = new() { PlaceholderText = "Comma-separated tags" };
    private readonly ComboBox _kindCombo = new();
    private readonly TextBlock _statusText = new();
    private readonly Button _saveButton = new() { Content = "Save to Typica" };
    private ShareTargetHandler? _handler;

    public ShareTargetPage()
    {
        _kindCombo.Items.Add("Auto Detect");
        _kindCombo.Items.Add("Markdown");
        _kindCombo.Items.Add("Plain Text");
        _kindCombo.Items.Add("Web Link");
        _kindCombo.SelectedIndex = 0;

        _saveButton.Click += (_, _) => SubmitQuickCapture();

        var root = new StackPanel { Spacing = 10, Padding = new Thickness(16), MaxWidth = 520 };
        root.Children.Add(new TextBlock { Text = "Typica Share & Quick Capture", FontSize = 20 });
        root.Children.Add(_kindCombo);
        root.Children.Add(_titleBox);
        root.Children.Add(_bodyBox);
        root.Children.Add(_tagsBox);
        root.Children.Add(_saveButton);
        root.Children.Add(_statusText);
        Content = root;
    }

    public void AttachHandler(ShareTargetHandler handler)
    {
        _handler = handler ?? throw new ArgumentNullException(nameof(handler));
    }

    public void SetStatus(string message)
    {
        _statusText.Text = message ?? string.Empty;
    }

    public ShareIngestionResult? SubmitQuickCapture()
    {
        if (_handler is null || string.IsNullOrWhiteSpace(_bodyBox.Text))
        {
            _statusText.Text = "Enter content to capture.";
            return null;
        }

        FfiItemKind? kind = _kindCombo.SelectedIndex switch
        {
            1 => FfiItemKind.Markdown,
            2 => FfiItemKind.Plaintext,
            3 => FfiItemKind.Link,
            _ => null
        };

        var tags = _tagsBox.Text
            .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .ToArray();

        var result = _handler.CaptureQuickNote(_bodyBox.Text, kind, _titleBox.Text, folderId: null, tagNames: tags);
        _statusText.Text = $"Saved {result.Item.Item.Kind} ({result.OutboxPendingCount} queued)";
        return result;
    }
}
