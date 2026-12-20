using Typica.Core.Ffi;

namespace Typica.Core;

public static class CommandPaletteEngine
{
    private static readonly Dictionary<string, string> ShortcutHints = new(StringComparer.Ordinal)
    {
        ["nav.command_palette"] = "Ctrl+K",
        ["emacs.execute_extended_command"] = "Alt+X",
        ["nav.quick_open"] = "Ctrl+P",
        ["nav.search"] = "Ctrl+Shift+F",
        ["editor.toggle_preview"] = "Ctrl+Shift+E",
        ["editor.toggle_split"] = "Ctrl+Shift+\\",
        ["editor.find"] = "Ctrl+F",
        ["editor.find_next"] = "F3",
        ["editor.find_prev"] = "Shift+F3",
        ["editor.replace"] = "Ctrl+H",
        ["emacs.isearch_forward"] = "Ctrl+S",
        ["emacs.isearch_backward"] = "Ctrl+R",
        ["emacs.find_file"] = "Ctrl+X Ctrl+F",
        ["vim.search_forward"] = "/",
        ["vim.search_backward"] = "?",
        ["vim.search_next"] = "n",
        ["vim.search_prev"] = "N",
        ["nav.toggle_sidebar"] = "Ctrl+B",
        ["nav.toggle_inspector"] = "Ctrl+Shift+I",
        ["nav.focus_sidebar"] = "Ctrl+1",
        ["nav.focus_list"] = "Ctrl+2",
        ["nav.focus_editor"] = "Ctrl+3",
        ["nav.focus_inspector"] = "Ctrl+4",
        ["nav.back"] = "Alt+Left",
        ["nav.forward"] = "Alt+Right",
        ["nav.next_tab"] = "Ctrl+Tab",
        ["nav.prev_tab"] = "Ctrl+Shift+Tab",
        ["nav.close_tab"] = "Ctrl+W",
        ["emacs.switch_buffer"] = "Ctrl+X B",
        ["emacs.kill_buffer"] = "Ctrl+X K",
        ["emacs.split_window_below"] = "Ctrl+X 2",
        ["emacs.split_window_right"] = "Ctrl+X 3",
        ["emacs.delete_other_windows"] = "Ctrl+X 1",
        ["emacs.other_window"] = "Ctrl+X O",
        ["item.new"] = "Ctrl+N",
        ["item.quick_capture"] = "Ctrl+Shift+N",
        ["item.save"] = "Ctrl+S",
        ["emacs.save_buffer"] = "Ctrl+X Ctrl+S",
        ["item.pin_toggle"] = "Ctrl+Shift+P",
        ["item.revisions"] = "Ctrl+Shift+H",
        ["item.delete"] = "Del",
        ["folder.new"] = "Ctrl+Shift+M",
        ["sync.trigger"] = "Ctrl+Shift+S",
        ["app.theme_studio"] = "Ctrl+Shift+T",
        ["studio.keymap"] = string.Empty,
        ["app.security_center"] = "Ctrl+Shift+U",
        ["app.settings"] = "Ctrl+,",
        ["app.lock_workspace"] = "Ctrl+Shift+L",
        ["app.lock_vault"] = "Ctrl+Shift+L"
    };

    private static readonly PaletteCommandEntry[] DesktopCommands =
    [
        new PaletteCommandEntry("nav.command_palette", "Open Command Palette", "Navigation", "Ctrl+K"),
        new PaletteCommandEntry("nav.toggle_sidebar", "Toggle Sidebar", "Navigation", "Ctrl+B"),
        new PaletteCommandEntry("nav.toggle_inspector", "Toggle Inspector", "Navigation", "Ctrl+Shift+I"),
        new PaletteCommandEntry("nav.focus_sidebar", "Focus Sidebar", "Navigation", "Ctrl+1"),
        new PaletteCommandEntry("nav.focus_list", "Focus Item List", "Navigation", "Ctrl+2"),
        new PaletteCommandEntry("nav.focus_editor", "Focus Editor", "Navigation", "Ctrl+3"),
        new PaletteCommandEntry("nav.focus_inspector", "Focus Inspector", "Navigation", "Ctrl+4"),
        new PaletteCommandEntry("nav.back", "Navigate Back", "Navigation", "Alt+Left"),
        new PaletteCommandEntry("nav.forward", "Navigate Forward", "Navigation", "Alt+Right"),
        new PaletteCommandEntry("nav.next_tab", "Next Tab", "Navigation", "Ctrl+Tab"),
        new PaletteCommandEntry("nav.prev_tab", "Previous Tab", "Navigation", "Ctrl+Shift+Tab"),
        new PaletteCommandEntry("nav.close_tab", "Close Tab", "Navigation", "Ctrl+W"),
        new PaletteCommandEntry("emacs.switch_buffer", "Emacs Switch Buffer", "Emacs", "Ctrl+X B"),
        new PaletteCommandEntry("emacs.kill_buffer", "Emacs Kill Buffer", "Emacs", "Ctrl+X K"),
        new PaletteCommandEntry("emacs.split_window_below", "Emacs Split Below", "Emacs", "Ctrl+X 2"),
        new PaletteCommandEntry("emacs.split_window_right", "Emacs Split Right", "Emacs", "Ctrl+X 3"),
        new PaletteCommandEntry("emacs.delete_other_windows", "Emacs Delete Other Windows", "Emacs", "Ctrl+X 1"),
        new PaletteCommandEntry("emacs.other_window", "Emacs Other Window", "Emacs", "Ctrl+X O"),
        new PaletteCommandEntry("emacs.isearch_forward", "Emacs Isearch Forward", "Emacs", "Ctrl+S"),
        new PaletteCommandEntry("emacs.isearch_backward", "Emacs Isearch Backward", "Emacs", "Ctrl+R"),
        new PaletteCommandEntry("emacs.find_file", "Emacs Find File", "Emacs", "Ctrl+X Ctrl+F"),
        new PaletteCommandEntry("vim.search_forward", "Vim Search Forward", "Vim", "/"),
        new PaletteCommandEntry("vim.search_backward", "Vim Search Backward", "Vim", "?"),
        new PaletteCommandEntry("vim.search_next", "Vim Search Next", "Vim", "n"),
        new PaletteCommandEntry("vim.search_prev", "Vim Search Previous", "Vim", "N"),
        new PaletteCommandEntry("nav.search", "Search Workspace", "Navigation", "Ctrl+Shift+F"),
        new PaletteCommandEntry("graph.open", "Open Knowledge Graph", "Navigation", "Ctrl+G"),
        new PaletteCommandEntry("item.new", "New Note", "Items", "Ctrl+N"),
        new PaletteCommandEntry("item.quick_capture", "Quick Capture", "Items", "Ctrl+Shift+N"),
        new PaletteCommandEntry("item.save", "Save Current Item", "Items", "Ctrl+S"),
        new PaletteCommandEntry("item.pin_toggle", "Toggle Pin on Selected Item", "Items", "Ctrl+Shift+P"),
        new PaletteCommandEntry("item.share", "Share Item", "Items", string.Empty),
        new PaletteCommandEntry("item.export", "Export Item", "Items", string.Empty),
        new PaletteCommandEntry("item.revisions", "View Item Revisions", "Items", "Ctrl+Shift+H"),
        new PaletteCommandEntry("item.delete", "Move Selected Item to Trash", "Items", "Del"),
        new PaletteCommandEntry("editor.toggle_preview", "Toggle Markdown Live Preview", "Editor", "Ctrl+Shift+E"),
        new PaletteCommandEntry("editor.toggle_split", "Toggle Split Editor", "Editor", "Ctrl+Shift+\\"),
        new PaletteCommandEntry("editor.find", "Find in Current Item", "Editor", "Ctrl+F"),
        new PaletteCommandEntry("editor.replace", "Find and Replace in Current Item", "Editor", "Ctrl+H"),
        new PaletteCommandEntry("folder.new", "New Folder", "Folders", "Ctrl+Shift+M"),
        new PaletteCommandEntry("folder.manage", "Manage Folders & Tags", "Folders", string.Empty),
        new PaletteCommandEntry("trash.open", "Open Trash", "Navigation", string.Empty),
        new PaletteCommandEntry("sync.trigger", "Sync Now", "Sync", "Ctrl+Shift+S"),
        new PaletteCommandEntry("app.theme_studio", "Open Theme Studio", "Appearance", "Ctrl+Shift+T"),
        new PaletteCommandEntry("studio.keymap", "Open Keymap & Overrides Studio", "Editor", string.Empty),
        new PaletteCommandEntry("app.security_center", "Open Security Center", "Security", "Ctrl+Shift+U"),
        new PaletteCommandEntry("app.lock_workspace", "Lock Workspace", "Security", "Ctrl+Shift+L"),
        new PaletteCommandEntry("app.lock_vault", "Lock Privacy Vault", "Security", "Ctrl+Shift+L")
    ];

    public static IReadOnlyList<PaletteCommandEntry> BuildCatalog()
    {
        var seen = new HashSet<string>(StringComparer.Ordinal);
        var entries = new List<PaletteCommandEntry>();

        foreach (var entry in DesktopCommands)
        {
            if (seen.Add(entry.Id))
            {
                entries.Add(entry);
            }
        }

        try
        {
            foreach (var ffiCmd in TypicaWorkspaceBridge.ListKeymapCommands())
            {
                if (seen.Add(ffiCmd.Id))
                {
                    ShortcutHints.TryGetValue(ffiCmd.Id, out var hint);
                    entries.Add(new PaletteCommandEntry(
                        ffiCmd.Id,
                        ffiCmd.Title,
                        ffiCmd.Category,
                        hint ?? string.Empty));
                }
            }
        }
        catch
        {
        }

        return entries;
    }

    public static string NormalizeQuery(string? query)
    {
        if (string.IsNullOrWhiteSpace(query))
        {
            return string.Empty;
        }

        var trimmed = query.Trim();
        if (trimmed.StartsWith(':') || trimmed.StartsWith('>'))
        {
            trimmed = trimmed[1..].TrimStart();
        }
        return trimmed;
    }

    public static IReadOnlyList<PaletteCommandEntry> Filter(
        IReadOnlyList<PaletteCommandEntry> catalog,
        string? query)
    {
        ArgumentNullException.ThrowIfNull(catalog);
        var normalized = NormalizeQuery(query);
        if (string.IsNullOrEmpty(normalized))
        {
            return catalog;
        }

        var scored = new List<(PaletteCommandEntry Entry, int Score)>();
        foreach (var entry in catalog)
        {
            var titleScore = ScoreCandidate(entry.Title, normalized);
            var idScore = ScoreCandidate(entry.Id, normalized);
            var categoryScore = ScoreCandidate(entry.Category, normalized) - 20;
            var best = Math.Max(titleScore, Math.Max(idScore, categoryScore));
            if (best > int.MinValue / 2)
            {
                scored.Add((entry, best));
            }
        }

        return scored
            .OrderByDescending(x => x.Score)
            .ThenBy(x => x.Entry.Title, StringComparer.OrdinalIgnoreCase)
            .Select(x => x.Entry)
            .ToList();
    }

    private static int ScoreCandidate(string candidate, string needle)
    {
        if (string.IsNullOrEmpty(candidate))
        {
            return int.MinValue / 2;
        }

        var c = candidate.ToLowerInvariant();
        var n = needle.ToLowerInvariant();

        if (c == n)
        {
            return 1000;
        }
        if (c.StartsWith(n, StringComparison.Ordinal))
        {
            return 850 - c.Length;
        }

        var words = c.Split([' ', '.', '_', '-', '/'], StringSplitOptions.RemoveEmptyEntries);
        if (words.Any(w => w.StartsWith(n, StringComparison.Ordinal)))
        {
            return 700 - c.Length;
        }

        var idx = c.IndexOf(n, StringComparison.Ordinal);
        if (idx >= 0)
        {
            return 500 - idx * 4 - c.Length;
        }

        var ni = 0;
        var spanScore = 0;
        var lastMatch = -1;
        for (var ci = 0; ci < c.Length && ni < n.Length; ci++)
        {
            if (c[ci] == n[ni])
            {
                if (lastMatch == ci - 1)
                {
                    spanScore += 8;
                }
                else
                {
                    spanScore += 2;
                }
                lastMatch = ci;
                ni++;
            }
        }

        return ni == n.Length ? 100 + spanScore - c.Length : int.MinValue / 2;
    }
}
