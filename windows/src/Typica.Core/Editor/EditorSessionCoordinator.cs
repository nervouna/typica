using Typica.Core.Ffi;

namespace Typica.Core.Editor;

public enum SelectItemOutcome
{
    Switched,
    SameItemPreserved,
    AbortedConflict,
    AbortedSaveError,
    NotFound
}

public sealed record EmbedPreviewModel(
    string ItemId,
    string Title,
    FfiItemKind Kind,
    string Snippet,
    string? BlobSha256
);

public sealed class EditorSessionCoordinator
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore _store;

    public EditorSessionCoordinator(TypicaWorkspaceBridge bridge, WorkspaceStore store)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _store = store ?? throw new ArgumentNullException(nameof(store));
    }

    public string? ActiveItemId => _store.SelectedItemDetail?.Item.Id;

    public SelectItemOutcome SelectItem(string? nextItemId)
    {
        var currentId = ActiveItemId;
        if (string.Equals(currentId, nextItemId, StringComparison.Ordinal))
        {
            _store.InvalidatePendingSelection();
            return SelectItemOutcome.SameItemPreserved;
        }

        if (_store.ActiveConflict is not null)
        {
            return SelectItemOutcome.AbortedConflict;
        }

        if (_store.HasUnsavedChanges && !string.IsNullOrWhiteSpace(currentId))
        {
            var saved = _store.SaveDraft();
            if (!saved)
            {
                return _store.ActiveConflict is not null
                    ? SelectItemOutcome.AbortedConflict
                    : SelectItemOutcome.AbortedSaveError;
            }
        }

        _store.SelectItem(nextItemId);
        return SelectItemOutcome.Switched;
    }

    public async Task<SelectItemOutcome> SelectItemAsync(
        string? nextItemId,
        CancellationToken cancellationToken = default)
    {
        var currentId = ActiveItemId;
        if (string.Equals(currentId, nextItemId, StringComparison.Ordinal))
        {
            _store.InvalidatePendingSelection();
            return SelectItemOutcome.SameItemPreserved;
        }

        if (_store.ActiveConflict is not null)
        {
            return SelectItemOutcome.AbortedConflict;
        }

        if (_store.HasUnsavedChanges && !string.IsNullOrWhiteSpace(currentId))
        {
            var saved = _store.SaveDraft();
            if (!saved)
            {
                return _store.ActiveConflict is not null
                    ? SelectItemOutcome.AbortedConflict
                    : SelectItemOutcome.AbortedSaveError;
            }
        }

        if (string.IsNullOrWhiteSpace(nextItemId))
        {
            _store.SelectItem(null);
            return SelectItemOutcome.Switched;
        }

        return await _store.SelectItemOrPullOutcomeAsync(nextItemId, cancellationToken);
    }

    public FfiItemDetail? ResolveConflictAsCopy()
    {
        if (_store.SelectedItemDetail is null)
        {
            return null;
        }

        var original = _store.SelectedItemDetail.Item;
        var baseTitle = string.IsNullOrWhiteSpace(_store.DraftTitle) ? original.Title : _store.DraftTitle.Trim();
        var stamp = DateTimeOffset.UtcNow.ToString("yyyy-MM-dd HH:mm");
        var conflictTitle = $"{baseTitle} (Conflict {stamp})";
        var draftContent = _store.DraftContent;

        var copy = _store.CreateItem(
            title: conflictTitle,
            content: draftContent,
            kind: original.Kind,
            folderId: original.FolderId,
            tagNames: _store.SelectedItemDetail.Tags.Select(t => t.Name).ToArray(),
            pinned: original.Pinned,
            encrypt: original.EncryptionMode == FfiEncryptionMode.E2eeV1);

        if (copy is not null)
        {
            _store.ResolveConflictDiscardLocalDraft();
            _store.SelectItem(copy.Item.Id);
        }

        return copy;
    }

    public IReadOnlyList<FfiExtractedLink> GetCurrentOutgoingLinks()
    {
        if (_store.SelectedItemDetail is null)
        {
            return Array.Empty<FfiExtractedLink>();
        }
        return TypicaWorkspaceBridge.ExtractLinks(_store.DraftContent);
    }

    public IReadOnlyList<FfiItemLinkNeighbor> GetCurrentBacklinks()
    {
        if (_store.SelectedItemDetail is not { } detail)
        {
            return Array.Empty<FfiItemLinkNeighbor>();
        }
        return _bridge.GetBacklinks(detail.Item.Id);
    }

    public IReadOnlyList<FfiItemRevision> GetCurrentRevisions()
    {
        if (_store.SelectedItemDetail is not { } detail)
        {
            return Array.Empty<FfiItemRevision>();
        }
        return _bridge.ListItemRevisions(detail.Item.Id);
    }

    public FfiItemDetail? RestoreRevision(ulong revision)
    {
        if (_store.SelectedItemDetail is not { } detail)
        {
            return null;
        }

        var restored = _bridge.RestoreItemRevision(detail.Item.Id, revision);
        _store.RefreshFromStorage();
        _store.SelectItem(restored.Item.Id);
        return restored;
    }

    public string? ResolveTargetItemId(string targetIdOrTitle)
    {
        if (string.IsNullOrWhiteSpace(targetIdOrTitle))
        {
            return null;
        }

        var trimmed = targetIdOrTitle.Trim();
        var byId = _bridge.GetItem(trimmed);
        if (byId is not null && byId.Item.DeletedAt is null)
        {
            return byId.Item.Id;
        }

        uint offset = 0;
        const uint pageSize = 200;
        while (true)
        {
            var page = _bridge.ListItems(new FfiItemFilter(null, null, false, null, false, pageSize, offset));
            if (page.Count == 0)
            {
                break;
            }
            var match = page.FirstOrDefault(i => string.Equals(i.Title, trimmed, StringComparison.OrdinalIgnoreCase));
            if (match is not null)
            {
                return match.Id;
            }
            if (page.Count < pageSize)
            {
                break;
            }
            offset += pageSize;
        }

        return null;
    }

    public SelectItemOutcome? NavigateToWikiLink(string targetIdOrTitle)
    {
        var resolved = ResolveTargetItemId(targetIdOrTitle);
        return resolved is null ? null : SelectItem(resolved);
    }

    public EmbedPreviewModel? ResolveEmbedPreview(string targetIdOrTitle)
    {
        var resolved = ResolveTargetItemId(targetIdOrTitle);
        if (resolved is null)
        {
            return null;
        }
        var detail = _bridge.GetItem(resolved);
        if (detail is null)
        {
            return null;
        }
        var raw = detail.Item.ContentInline ?? string.Empty;
        var snippet = raw.Length > 240 ? raw[..240] : raw;
        return new EmbedPreviewModel(
            detail.Item.Id,
            detail.Item.Title,
            detail.Item.Kind,
            snippet,
            detail.Item.BlobSha256);
    }
}
