import Foundation
import TypicaFFI

public enum WorkspaceError: Error, Equatable, Sendable, LocalizedError {
    case storage(String)
    case crypto(String)
    case format(String)
    case sync(String)
    case auth(String)
    case notFound(String)
    case conflict(String)
    case invalidInput(String)
    case vaultLocked(String)
    case unimplemented(String)

    public var errorDescription: String? {
        switch self {
        case .storage(let message),
             .crypto(let message),
             .format(let message),
             .sync(let message),
             .auth(let message),
             .notFound(let message),
             .conflict(let message),
             .invalidInput(let message),
             .vaultLocked(let message),
             .unimplemented(let message):
            return message
        }
    }

    init(ffiError: FfiError) {
        switch ffiError {
        case .Storage(let message):
            self = .storage(message)
        case .Crypto(let message):
            self = .crypto(message)
        case .Format(let message):
            self = .format(message)
        case .Sync(let message):
            self = .sync(message)
        case .Auth(let message):
            self = .auth(message)
        case .NotFound(let message):
            self = .notFound(message)
        case .Conflict(let message):
            self = .conflict(message)
        case .InvalidInput(let message):
            self = .invalidInput(message)
        case .VaultLocked(let message):
            self = .vaultLocked(message)
        }
    }
}

public enum ItemKind: String, CaseIterable, Hashable, Sendable {
    case markdown
    case plaintext
    case link
    case html
    case json
    case jsonl
    case xml
    case image
    case audio
    case video
    case file

    init(ffi: FfiItemKind) {
        switch ffi {
        case .markdown: self = .markdown
        case .plaintext: self = .plaintext
        case .link: self = .link
        case .html: self = .html
        case .json: self = .json
        case .jsonl: self = .jsonl
        case .xml: self = .xml
        case .image: self = .image
        case .audio: self = .audio
        case .video: self = .video
        case .file: self = .file
        }
    }

    var ffiValue: FfiItemKind {
        switch self {
        case .markdown: return .markdown
        case .plaintext: return .plaintext
        case .link: return .link
        case .html: return .html
        case .json: return .json
        case .jsonl: return .jsonl
        case .xml: return .xml
        case .image: return .image
        case .audio: return .audio
        case .video: return .video
        case .file: return .file
        }
    }

    public var displayTitle: String {
        switch self {
        case .markdown: return "Markdown"
        case .plaintext: return "Plain Text"
        case .link: return "Link"
        case .html: return "HTML"
        case .json: return "JSON"
        case .jsonl: return "JSONL"
        case .xml: return "XML"
        case .image: return "Image"
        case .audio: return "Audio"
        case .video: return "Video"
        case .file: return "File"
        }
    }

    public var systemImageName: String {
        switch self {
        case .markdown: return "doc.richtext"
        case .plaintext: return "doc.plaintext"
        case .link: return "link"
        case .html: return "chevron.left.forwardslash.chevron.right"
        case .json: return "curlybraces"
        case .jsonl: return "tablecells"
        case .xml: return "chevron.left.slash.chevron.right"
        case .image: return "photo"
        case .audio: return "waveform"
        case .video: return "play.rectangle"
        case .file: return "doc"
        }
    }
}

public enum EncryptionMode: String, Hashable, Sendable {
    case none
    case e2eeV1

    init(ffi: FfiEncryptionMode) {
        switch ffi {
        case .none: self = .none
        case .e2eeV1: self = .e2eeV1
        }
    }
}

public enum LinkType: String, Hashable, Sendable {
    case reference
    case embed

    init(ffi: FfiLinkType) {
        switch ffi {
        case .reference: self = .reference
        case .embed: self = .embed
        }
    }
}

public enum KeymapMode: String, CaseIterable, Hashable, Sendable {
    case `default`
    case vim
    case emacs

    init(ffi: FfiKeymapMode) {
        switch ffi {
        case .default: self = .default
        case .vim: self = .vim
        case .emacs: self = .emacs
        }
    }

    public var ffiValue: FfiKeymapMode {
        switch self {
        case .default: return .default
        case .vim: return .vim
        case .emacs: return .emacs
        }
    }

    public var displayTitle: String {
        switch self {
        case .default: return "Default"
        case .vim: return "Vim"
        case .emacs: return "Emacs"
        }
    }
}

public enum ThemeAppearance: String, Hashable, Sendable {
    case light
    case dark

    init(ffi: FfiThemeAppearance) {
        switch ffi {
        case .light: self = .light
        case .dark: self = .dark
        }
    }
}

public enum FolderAiPolicy: String, CaseIterable, Hashable, Sendable {
    case inherit
    case enabled
    case disabled

    init(ffi: FfiFolderAiPolicy) {
        switch ffi {
        case .inherit: self = .inherit
        case .enabled: self = .enabled
        case .disabled: self = .disabled
        }
    }

    var ffiValue: FfiFolderAiPolicy {
        switch self {
        case .inherit: return .inherit
        case .enabled: return .enabled
        case .disabled: return .disabled
        }
    }

    public var displayTitle: String {
        switch self {
        case .inherit: return "Inherit Global Policy"
        case .enabled: return "Enabled"
        case .disabled: return "Disabled"
        }
    }
}

public struct WorkspaceFolder: Identifiable, Hashable, Sendable {
    public let id: String
    public let parentId: String?
    public let name: String
    public let icon: String?
    public let sortOrder: Int64
    public let isVault: Bool
    public let aiIndexPolicy: FolderAiPolicy
    public let createdAt: Int64
    public let updatedAt: Int64
    public let deletedAt: Int64?

    init(ffi: FfiFolder) {
        self.id = ffi.id
        self.parentId = ffi.parentId
        self.name = ffi.name
        self.icon = ffi.icon
        self.sortOrder = ffi.sortOrder
        self.isVault = ffi.isVault
        self.aiIndexPolicy = FolderAiPolicy(ffi: ffi.aiIndexPolicy)
        self.createdAt = ffi.createdAt
        self.updatedAt = ffi.updatedAt
        self.deletedAt = ffi.deletedAt
    }
}

public struct WorkspaceFolderPatch: Hashable, Sendable {
    public var name: String?
    public var parentId: String?
    public var clearParent: Bool
    public var icon: String?
    public var clearIcon: Bool
    public var sortOrder: Int64?
    public var aiIndexPolicy: FolderAiPolicy?

    public init(
        name: String? = nil,
        parentId: String? = nil,
        clearParent: Bool = false,
        icon: String? = nil,
        clearIcon: Bool = false,
        sortOrder: Int64? = nil,
        aiIndexPolicy: FolderAiPolicy? = nil
    ) {
        self.name = name
        self.parentId = parentId
        self.clearParent = clearParent
        self.icon = icon
        self.clearIcon = clearIcon
        self.sortOrder = sortOrder
        self.aiIndexPolicy = aiIndexPolicy
    }

    var ffiValue: FfiFolderPatch {
        FfiFolderPatch(
            name: name,
            parentId: parentId,
            clearParent: clearParent,
            icon: icon,
            clearIcon: clearIcon,
            sortOrder: sortOrder,
            aiIndexPolicy: aiIndexPolicy?.ffiValue
        )
    }
}

public struct WorkspaceTag: Identifiable, Hashable, Sendable {
    public let id: String
    public let name: String
    public let color: String?
    public let createdAt: Int64
    public let deletedAt: Int64?

    init(ffi: FfiTag) {
        self.id = ffi.id
        self.name = ffi.name
        self.color = ffi.color
        self.createdAt = ffi.createdAt
        self.deletedAt = ffi.deletedAt
    }

    init(summary: FfiTagSummary) {
        self.id = summary.id
        self.name = summary.name
        self.color = summary.color
        self.createdAt = 0
        self.deletedAt = nil
    }
}

public struct WorkspaceItem: Identifiable, Hashable, Sendable {
    public let id: String
    public let kind: ItemKind
    public let mimeType: String
    public let title: String
    public let contentInline: String?
    public let blobSha256: String?
    public let folderId: String?
    public let encryptionMode: EncryptionMode
    public let decryptionLocked: Bool
    public let pinned: Bool
    public let revision: UInt64
    public let createdAt: Int64
    public let updatedAt: Int64
    public let deletedAt: Int64?

    public init(
        id: String,
        kind: ItemKind,
        mimeType: String,
        title: String,
        contentInline: String? = nil,
        blobSha256: String? = nil,
        folderId: String? = nil,
        encryptionMode: EncryptionMode = .none,
        decryptionLocked: Bool = false,
        pinned: Bool = false,
        revision: UInt64 = 1,
        createdAt: Int64 = 0,
        updatedAt: Int64 = 0,
        deletedAt: Int64? = nil
    ) {
        self.id = id
        self.kind = kind
        self.mimeType = mimeType
        self.title = title
        self.contentInline = contentInline
        self.blobSha256 = blobSha256
        self.folderId = folderId
        self.encryptionMode = encryptionMode
        self.decryptionLocked = decryptionLocked
        self.pinned = pinned
        self.revision = revision
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.deletedAt = deletedAt
    }

    init(ffi: FfiItem) {
        self.id = ffi.id
        self.kind = ItemKind(ffi: ffi.kind)
        self.mimeType = ffi.mimeType
        self.title = ffi.title
        self.contentInline = ffi.contentInline
        self.blobSha256 = ffi.blobSha256
        self.folderId = ffi.folderId
        self.encryptionMode = EncryptionMode(ffi: ffi.encryptionMode)
        self.decryptionLocked = ffi.decryptionLocked
        self.pinned = ffi.pinned
        self.revision = ffi.revision
        self.createdAt = ffi.createdAt
        self.updatedAt = ffi.updatedAt
        self.deletedAt = ffi.deletedAt
    }
}

public struct WorkspaceLinkedItemSummary: Identifiable, Hashable, Sendable {
    public let id: String
    public let title: String
    public let kind: ItemKind
    public let folderId: String?
    public let updatedAt: Int64

    init(ffi: FfiLinkedItemSummary) {
        self.id = ffi.id
        self.title = ffi.title
        self.kind = ItemKind(ffi: ffi.kind)
        self.folderId = ffi.folderId
        self.updatedAt = ffi.updatedAt
    }
}

public struct WorkspaceItemLinkNeighbor: Hashable, Sendable {
    public let item: WorkspaceLinkedItemSummary
    public let linkType: LinkType
    public let contextSnippet: String?

    init(ffi: FfiItemLinkNeighbor) {
        self.item = WorkspaceLinkedItemSummary(ffi: ffi.item)
        self.linkType = LinkType(ffi: ffi.linkType)
        self.contextSnippet = ffi.contextSnippet
    }
}

public struct WorkspaceItemDetail: Hashable, Sendable {
    public let item: WorkspaceItem
    public let tags: [WorkspaceTag]
    public let backlinks: [WorkspaceItemLinkNeighbor]
    public let outgoingLinks: [WorkspaceItemLinkNeighbor]

    init(ffi: FfiItemDetail) {
        self.item = WorkspaceItem(ffi: ffi.item)
        self.tags = ffi.tags.map(WorkspaceTag.init(summary:))
        self.backlinks = ffi.backlinks.map(WorkspaceItemLinkNeighbor.init(ffi:))
        self.outgoingLinks = ffi.outgoingLinks.map(WorkspaceItemLinkNeighbor.init(ffi:))
    }
}

public struct WorkspaceItemRevision: Identifiable, Hashable, Sendable {
    public var id: String { "\(itemId)@\(revision)" }
    public let itemId: String
    public let revision: UInt64
    public let actor: String
    public let title: String
    public let contentInline: String?
    public let createdAt: Int64

    public init(
        itemId: String,
        revision: UInt64,
        actor: String,
        title: String,
        contentInline: String? = nil,
        createdAt: Int64
    ) {
        self.itemId = itemId
        self.revision = revision
        self.actor = actor
        self.title = title
        self.contentInline = contentInline
        self.createdAt = createdAt
    }

    init(ffi: FfiItemRevision) {
        self.itemId = ffi.itemId
        self.revision = ffi.revision
        self.actor = ffi.actor
        self.title = ffi.title
        self.contentInline = ffi.contentInline
        self.createdAt = ffi.createdAt
    }
}

public struct WorkspaceItemFilter: Hashable, Sendable {
    public var folderId: String?
    public var kind: ItemKind?
    public var pinnedOnly: Bool
    public var archived: Bool?
    public var includeDeleted: Bool
    public var limit: UInt32
    public var offset: UInt32

    public init(
        folderId: String? = nil,
        kind: ItemKind? = nil,
        pinnedOnly: Bool = false,
        archived: Bool? = nil,
        includeDeleted: Bool = false,
        limit: UInt32 = 200,
        offset: UInt32 = 0
    ) {
        self.folderId = folderId
        self.kind = kind
        self.pinnedOnly = pinnedOnly
        self.archived = archived
        self.includeDeleted = includeDeleted
        self.limit = limit
        self.offset = offset
    }

    var ffiValue: FfiItemFilter {
        FfiItemFilter(
            folderId: folderId,
            kind: kind?.ffiValue,
            pinnedOnly: pinnedOnly,
            archived: archived,
            includeDeleted: includeDeleted,
            limit: limit,
            offset: offset
        )
    }
}

public struct WorkspaceItemCreate: Hashable, Sendable {
    public var id: String?
    public var kind: ItemKind
    public var title: String
    public var contentInline: String?
    public var folderId: String?
    public var tagNames: [String]
    public var pinned: Bool
    public var encrypt: Bool

    public init(
        id: String? = nil,
        kind: ItemKind = .markdown,
        title: String,
        contentInline: String? = nil,
        folderId: String? = nil,
        tagNames: [String] = [],
        pinned: Bool = false,
        encrypt: Bool = false
    ) {
        self.id = id
        self.kind = kind
        self.title = title
        self.contentInline = contentInline
        self.folderId = folderId
        self.tagNames = tagNames
        self.pinned = pinned
        self.encrypt = encrypt
    }

    var ffiValue: FfiItemCreate {
        FfiItemCreate(
            id: id,
            kind: kind.ffiValue,
            title: title,
            contentInline: contentInline,
            folderId: folderId,
            tagNames: tagNames,
            pinned: pinned,
            encrypt: encrypt
        )
    }
}

public struct WorkspaceItemPatch: Hashable, Sendable {
    public var title: String?
    public var contentInline: String?
    public var clearContent: Bool
    public var folderId: String?
    public var clearFolder: Bool
    public var pinned: Bool?
    public var archived: Bool?
    public var tagNames: [String]?
    public var baseRevision: UInt64

    public init(
        title: String? = nil,
        contentInline: String? = nil,
        clearContent: Bool = false,
        folderId: String? = nil,
        clearFolder: Bool = false,
        pinned: Bool? = nil,
        archived: Bool? = nil,
        tagNames: [String]? = nil,
        baseRevision: UInt64
    ) {
        self.title = title
        self.contentInline = contentInline
        self.clearContent = clearContent
        self.folderId = folderId
        self.clearFolder = clearFolder
        self.pinned = pinned
        self.archived = archived
        self.tagNames = tagNames
        self.baseRevision = baseRevision
    }

    var ffiValue: FfiItemPatch {
        FfiItemPatch(
            title: title,
            contentInline: contentInline,
            clearContent: clearContent,
            folderId: folderId,
            clearFolder: clearFolder,
            pinned: pinned,
            archived: archived,
            tagNames: tagNames,
            baseRevision: baseRevision
        )
    }
}

public enum SearchMode: String, CaseIterable, Identifiable, Hashable, Sendable {
    case localFts
    case hybrid
    case semantic

    public var id: String { rawValue }

    public var displayTitle: String {
        switch self {
        case .localFts: return "Local FTS"
        case .hybrid: return "Hybrid"
        case .semantic: return "Semantic"
        }
    }

    public var remoteMode: RemoteSearchMode? {
        switch self {
        case .localFts: return nil
        case .hybrid: return .hybrid
        case .semantic: return .semantic
        }
    }
}

public enum RemoteSearchMode: String, CaseIterable, Hashable, Sendable {
    case fts
    case semantic
    case hybrid

    init(ffi: FfiRemoteSearchMode) {
        switch ffi {
        case .fts: self = .fts
        case .semantic: self = .semantic
        case .hybrid: self = .hybrid
        }
    }

    var ffiValue: FfiRemoteSearchMode {
        switch self {
        case .fts: return .fts
        case .semantic: return .semantic
        case .hybrid: return .hybrid
        }
    }
}

public struct WorkspaceRemoteSearchHit: Identifiable, Hashable, Sendable {
    public var id: String { itemId }
    public let itemId: String
    public let title: String
    public let kind: ItemKind
    public let mimeType: String
    public let folderId: String?
    public let snippet: String
    public let score: Double
    public let ftsRank: UInt32?
    public let vectorRank: UInt32?
    public let vectorScore: Double?
    public let tags: [String]
    public let fromVault: Bool
    public let createdAt: Int64
    public let updatedAt: Int64

    public init(
        itemId: String,
        title: String,
        kind: ItemKind,
        mimeType: String,
        folderId: String?,
        snippet: String,
        score: Double,
        ftsRank: UInt32? = nil,
        vectorRank: UInt32? = nil,
        vectorScore: Double? = nil,
        tags: [String] = [],
        fromVault: Bool = false,
        createdAt: Int64 = 0,
        updatedAt: Int64 = 0
    ) {
        self.itemId = itemId
        self.title = title
        self.kind = kind
        self.mimeType = mimeType
        self.folderId = folderId
        self.snippet = snippet
        self.score = score
        self.ftsRank = ftsRank
        self.vectorRank = vectorRank
        self.vectorScore = vectorScore
        self.tags = tags
        self.fromVault = fromVault
        self.createdAt = createdAt
        self.updatedAt = updatedAt
    }

    init(ffi: FfiRemoteSearchHit) {
        self.itemId = ffi.itemId
        self.title = ffi.title
        self.kind = ItemKind(ffi: ffi.kind)
        self.mimeType = ffi.mimeType
        self.folderId = ffi.folderId
        self.snippet = ffi.snippet
        self.score = ffi.score
        self.ftsRank = ffi.ftsRank
        self.vectorRank = ffi.vectorRank
        self.vectorScore = ffi.vectorScore
        self.tags = ffi.tags
        self.fromVault = ffi.fromVault
        self.createdAt = ffi.createdAt
        self.updatedAt = ffi.updatedAt
    }
}

public struct WorkspaceRemoteSearchResult: Hashable, Sendable {
    public let query: String
    public let modeRequested: RemoteSearchMode
    public let modeUsed: String
    public let degraded: Bool
    public let total: UInt64
    public let limit: UInt32
    public let offset: UInt32
    public let results: [WorkspaceRemoteSearchHit]

    public init(
        query: String,
        modeRequested: RemoteSearchMode,
        modeUsed: String,
        degraded: Bool,
        total: UInt64,
        limit: UInt32,
        offset: UInt32,
        results: [WorkspaceRemoteSearchHit]
    ) {
        self.query = query
        self.modeRequested = modeRequested
        self.modeUsed = modeUsed
        self.degraded = degraded
        self.total = total
        self.limit = limit
        self.offset = offset
        self.results = results
    }

    init(ffi: FfiRemoteSearchResult) {
        self.query = ffi.query
        self.modeRequested = RemoteSearchMode(ffi: ffi.modeRequested)
        self.modeUsed = ffi.modeUsed
        self.degraded = ffi.degraded
        self.total = ffi.total
        self.limit = ffi.limit
        self.offset = ffi.offset
        self.results = ffi.results.map(WorkspaceRemoteSearchHit.init(ffi:))
    }
}

public struct WorkspaceSearchHit: Identifiable, Hashable, Sendable {
    public var id: String { itemId }
    public let itemId: String
    public let title: String
    public let kind: ItemKind
    public let folderId: String?
    public let snippet: String
    public let score: Double
    public let fromVault: Bool
    public let ftsRank: UInt32?
    public let vectorRank: UInt32?
    public let vectorScore: Double?
    public let isRemote: Bool

    public init(
        itemId: String,
        title: String,
        kind: ItemKind,
        folderId: String?,
        snippet: String,
        score: Double,
        fromVault: Bool = false,
        ftsRank: UInt32? = nil,
        vectorRank: UInt32? = nil,
        vectorScore: Double? = nil,
        isRemote: Bool = false
    ) {
        self.itemId = itemId
        self.title = title
        self.kind = kind
        self.folderId = folderId
        self.snippet = snippet
        self.score = score
        self.fromVault = fromVault
        self.ftsRank = ftsRank
        self.vectorRank = vectorRank
        self.vectorScore = vectorScore
        self.isRemote = isRemote
    }

    init(ffi: FfiSearchHit) {
        self.itemId = ffi.itemId
        self.title = ffi.title
        self.kind = ItemKind(ffi: ffi.kind)
        self.folderId = ffi.folderId
        self.snippet = ffi.snippet
        self.score = ffi.score
        self.fromVault = ffi.fromVault
        self.ftsRank = nil
        self.vectorRank = nil
        self.vectorScore = nil
        self.isRemote = false
    }

    public init(remote: WorkspaceRemoteSearchHit) {
        self.itemId = remote.itemId
        self.title = remote.title
        self.kind = remote.kind
        self.folderId = remote.folderId
        self.snippet = remote.snippet
        self.score = remote.score
        self.fromVault = remote.fromVault
        self.ftsRank = remote.ftsRank
        self.vectorRank = remote.vectorRank
        self.vectorScore = remote.vectorScore
        self.isRemote = true
    }
}

public struct WorkspaceGraphNode: Identifiable, Hashable, Sendable {
    public let id: String
    public let title: String
    public let kind: ItemKind
    public let folderId: String?
    public let pinned: Bool
    public let updatedAt: Int64
    public let fromVault: Bool

    public init(
        id: String,
        title: String,
        kind: ItemKind,
        folderId: String? = nil,
        pinned: Bool = false,
        updatedAt: Int64 = 0,
        fromVault: Bool = false
    ) {
        self.id = id
        self.title = title
        self.kind = kind
        self.folderId = folderId
        self.pinned = pinned
        self.updatedAt = updatedAt
        self.fromVault = fromVault
    }

    init(ffi: FfiGraphNode) {
        self.id = ffi.id
        self.title = ffi.title
        self.kind = ItemKind(ffi: ffi.kind)
        self.folderId = ffi.folderId
        self.pinned = ffi.pinned
        self.updatedAt = ffi.updatedAt
        self.fromVault = ffi.fromVault
    }
}

public struct WorkspaceGraphEdge: Identifiable, Hashable, Sendable {
    public var id: String { "\(source)->\(target):\(linkType.rawValue)" }
    public let source: String
    public let target: String
    public let linkType: LinkType
    public let contextSnippet: String?

    public init(
        source: String,
        target: String,
        linkType: LinkType,
        contextSnippet: String? = nil
    ) {
        self.source = source
        self.target = target
        self.linkType = linkType
        self.contextSnippet = contextSnippet
    }

    init(ffi: FfiGraphEdge) {
        self.source = ffi.source
        self.target = ffi.target
        self.linkType = LinkType(ffi: ffi.linkType)
        self.contextSnippet = ffi.contextSnippet
    }
}

public struct WorkspaceGraphSnapshot: Hashable, Sendable {
    public let nodes: [WorkspaceGraphNode]
    public let edges: [WorkspaceGraphEdge]

    public init(nodes: [WorkspaceGraphNode] = [], edges: [WorkspaceGraphEdge] = []) {
        self.nodes = nodes
        self.edges = edges
    }

    init(ffi: FfiGraphSnapshot) {
        self.nodes = ffi.nodes.map(WorkspaceGraphNode.init(ffi:))
        self.edges = ffi.edges.map(WorkspaceGraphEdge.init(ffi:))
    }
}

public enum AiIndexStatus: String, CaseIterable, Hashable, Sendable {
    case disabled
    case pending
    case indexed
    case failed

    init(ffi: FfiAiIndexStatus) {
        switch ffi {
        case .disabled: self = .disabled
        case .pending: self = .pending
        case .indexed: self = .indexed
        case .failed: self = .failed
        }
    }

    var ffiValue: FfiAiIndexStatus {
        switch self {
        case .disabled: return .disabled
        case .pending: return .pending
        case .indexed: return .indexed
        case .failed: return .failed
        }
    }

    public var displayTitle: String {
        switch self {
        case .disabled: return "Disabled"
        case .pending: return "Pending"
        case .indexed: return "Indexed"
        case .failed: return "Failed"
        }
    }
}

public struct WorkspaceAiIndexStatus: Equatable, Sendable {
    public let itemId: String
    public let status: AiIndexStatus
    public let aiEnabled: Bool
    public let policyReason: String?
    public let revision: UInt64
    public let updatedAt: Int64

    public init(
        itemId: String,
        status: AiIndexStatus,
        aiEnabled: Bool,
        policyReason: String? = nil,
        revision: UInt64 = 1,
        updatedAt: Int64 = 0
    ) {
        self.itemId = itemId
        self.status = status
        self.aiEnabled = aiEnabled
        self.policyReason = policyReason
        self.revision = revision
        self.updatedAt = updatedAt
    }

    init(ffi: FfiAiIndexStatusResult) {
        self.itemId = ffi.itemId
        self.status = AiIndexStatus(ffi: ffi.aiIndexStatus)
        self.aiEnabled = ffi.aiEnabled
        self.policyReason = ffi.policyReason
        self.revision = ffi.revision
        self.updatedAt = ffi.updatedAt
    }
}

public struct WorkspaceAiReindexResult: Equatable, Sendable {
    public let itemId: String
    public let queued: Bool
    public let status: AiIndexStatus
    public let reason: String?

    public init(
        itemId: String,
        queued: Bool,
        status: AiIndexStatus,
        reason: String? = nil
    ) {
        self.itemId = itemId
        self.queued = queued
        self.status = status
        self.reason = reason
    }

    init(ffi: FfiAiReindexResult) {
        self.itemId = ffi.itemId
        self.queued = ffi.queued
        self.status = AiIndexStatus(ffi: ffi.aiIndexStatus)
        self.reason = ffi.reason
    }
}

public struct WorkspaceSyncConfig: Hashable, Sendable {
    public let baseUrl: String
    public let bearerToken: String?
    public let deviceId: String?

    public init(baseUrl: String, bearerToken: String? = nil, deviceId: String? = nil) {
        self.baseUrl = baseUrl
        self.bearerToken = bearerToken
        self.deviceId = deviceId
    }

    var ffiValue: FfiSyncConfig {
        FfiSyncConfig(baseUrl: baseUrl, bearerToken: bearerToken, deviceId: deviceId)
    }
}

public struct WorkspaceSyncReport: Hashable, Sendable {
    public let pulledChanges: UInt64
    public let pushedAcked: UInt64
    public let pushedRejected: UInt64
    public let lastSyncedSeq: UInt64
    public let outboxPending: UInt64

    public init(
        pulledChanges: UInt64,
        pushedAcked: UInt64,
        pushedRejected: UInt64,
        lastSyncedSeq: UInt64,
        outboxPending: UInt64
    ) {
        self.pulledChanges = pulledChanges
        self.pushedAcked = pushedAcked
        self.pushedRejected = pushedRejected
        self.lastSyncedSeq = lastSyncedSeq
        self.outboxPending = outboxPending
    }

    init(ffi: FfiSyncReport) {
        self.pulledChanges = ffi.pulledChanges
        self.pushedAcked = ffi.pushedAcked
        self.pushedRejected = ffi.pushedRejected
        self.lastSyncedSeq = ffi.lastSyncedSeq
        self.outboxPending = ffi.outboxPending
    }
}

public struct WorkspaceWatchReport: Hashable, Sendable {
    public let eventsReceived: UInt64
    public let pullsRun: UInt64
    public let pushesRun: UInt64
    public let reconnects: UInt64
    public let lastSyncedSeq: UInt64
    public let stopReason: String

    public init(
        eventsReceived: UInt64,
        pullsRun: UInt64,
        pushesRun: UInt64,
        reconnects: UInt64,
        lastSyncedSeq: UInt64,
        stopReason: String
    ) {
        self.eventsReceived = eventsReceived
        self.pullsRun = pullsRun
        self.pushesRun = pushesRun
        self.reconnects = reconnects
        self.lastSyncedSeq = lastSyncedSeq
        self.stopReason = stopReason
    }

    init(ffi: FfiWatchReport) {
        self.eventsReceived = ffi.eventsReceived
        self.pullsRun = ffi.pullsRun
        self.pushesRun = ffi.pushesRun
        self.reconnects = ffi.reconnects
        self.lastSyncedSeq = ffi.lastSyncedSeq
        self.stopReason = ffi.stopReason
    }
}

public struct BlobThumbnailLoadResult: Equatable, Sendable {
    public let bytes: Data
    public let fromCache: Bool

    public init(bytes: Data, fromCache: Bool) {
        self.bytes = bytes
        self.fromCache = fromCache
    }
}

public struct WorkspaceSyncStatus: Equatable, Sendable {
    public var isConfigured: Bool
    public var isSyncing: Bool
    public var outboxPending: UInt64
    public var lastSyncedSeq: UInt64
    public var lastReport: WorkspaceSyncReport?
    public var lastError: String?
    public var lastSyncedAt: Date?
    public var lastRefreshedAt: Date?

    public init(
        isConfigured: Bool = false,
        isSyncing: Bool = false,
        outboxPending: UInt64 = 0,
        lastSyncedSeq: UInt64 = 0,
        lastReport: WorkspaceSyncReport? = nil,
        lastError: String? = nil,
        lastSyncedAt: Date? = nil,
        lastRefreshedAt: Date? = nil
    ) {
        self.isConfigured = isConfigured
        self.isSyncing = isSyncing
        self.outboxPending = outboxPending
        self.lastSyncedSeq = lastSyncedSeq
        self.lastReport = lastReport
        self.lastError = lastError
        self.lastSyncedAt = lastSyncedAt
        self.lastRefreshedAt = lastRefreshedAt
    }
}

public struct WorkspaceVaultSetup: Hashable, Sendable {
    public let vaultKdfSalt: String
    public let vaultKeyCheck: String
    public let recoveryKeyMnemonic: String
    public let recoveryKeyBase32: String

    public init(
        vaultKdfSalt: String,
        vaultKeyCheck: String,
        recoveryKeyMnemonic: String,
        recoveryKeyBase32: String
    ) {
        self.vaultKdfSalt = vaultKdfSalt
        self.vaultKeyCheck = vaultKeyCheck
        self.recoveryKeyMnemonic = recoveryKeyMnemonic
        self.recoveryKeyBase32 = recoveryKeyBase32
    }

    init(ffi: FfiVaultSetupResult) {
        self.vaultKdfSalt = ffi.vaultKdfSalt
        self.vaultKeyCheck = ffi.vaultKeyCheck
        self.recoveryKeyMnemonic = ffi.recoveryKeyMnemonic
        self.recoveryKeyBase32 = ffi.recoveryKeyBase32
    }
}

public struct WorkspaceVaultRotationResult: Hashable, Sendable {
    public let vaultKdfSalt: String
    public let vaultKeyCheck: String
    public let recoveryKeyMnemonic: String
    public let recoveryKeyBase32: String
    public let rekeyedItems: UInt64
    public let rekeyedRevisionsCount: UInt64
    public let syncedRemote: Bool
    public let pushedAcked: UInt64
    public let pendingOutbox: UInt64
    public let incompleteRemoteRotation: Bool
    public let pushError: String?

    public init(
        vaultKdfSalt: String,
        vaultKeyCheck: String,
        recoveryKeyMnemonic: String,
        recoveryKeyBase32: String,
        rekeyedItems: UInt64 = 0,
        rekeyedRevisionsCount: UInt64 = 0,
        syncedRemote: Bool = false,
        pushedAcked: UInt64 = 0,
        pendingOutbox: UInt64 = 0,
        incompleteRemoteRotation: Bool = false,
        pushError: String? = nil
    ) {
        self.vaultKdfSalt = vaultKdfSalt
        self.vaultKeyCheck = vaultKeyCheck
        self.recoveryKeyMnemonic = recoveryKeyMnemonic
        self.recoveryKeyBase32 = recoveryKeyBase32
        self.rekeyedItems = rekeyedItems
        self.rekeyedRevisionsCount = rekeyedRevisionsCount
        self.syncedRemote = syncedRemote
        self.pushedAcked = pushedAcked
        self.pendingOutbox = pendingOutbox
        self.incompleteRemoteRotation = incompleteRemoteRotation
        self.pushError = pushError
    }

    public init(setup: WorkspaceVaultSetup) {
        self.init(
            vaultKdfSalt: setup.vaultKdfSalt,
            vaultKeyCheck: setup.vaultKeyCheck,
            recoveryKeyMnemonic: setup.recoveryKeyMnemonic,
            recoveryKeyBase32: setup.recoveryKeyBase32
        )
    }

    init(ffi: FfiVaultRotationResult) {
        self.vaultKdfSalt = ffi.vaultKdfSalt
        self.vaultKeyCheck = ffi.vaultKeyCheck
        self.recoveryKeyMnemonic = ffi.recoveryKeyMnemonic
        self.recoveryKeyBase32 = ffi.recoveryKeyBase32
        self.rekeyedItems = ffi.rekeyedItems
        self.rekeyedRevisionsCount = ffi.rekeyedRevisionsCount
        self.syncedRemote = ffi.syncedRemote
        self.pushedAcked = ffi.pushedAcked
        self.pendingOutbox = ffi.pendingOutbox
        self.incompleteRemoteRotation = ffi.incompleteRemoteRotation
        self.pushError = ffi.pushError
    }

    public var vaultSetup: WorkspaceVaultSetup {
        WorkspaceVaultSetup(
            vaultKdfSalt: vaultKdfSalt,
            vaultKeyCheck: vaultKeyCheck,
            recoveryKeyMnemonic: recoveryKeyMnemonic,
            recoveryKeyBase32: recoveryKeyBase32
        )
    }
}

public struct WorkspaceSemanticColors: Hashable, Sendable {
    public let bgPrimary: String
    public let bgSecondary: String
    public let bgElevated: String
    public let bgSelection: String
    public let bgCursorLine: String
    public let bgHover: String
    public let fgPrimary: String
    public let fgSecondary: String
    public let fgMuted: String
    public let accent: String
    public let accentFg: String
    public let border: String
    public let borderFocus: String
    public let success: String
    public let warning: String
    public let error: String
    public let info: String

    public init(
        bgPrimary: String,
        bgSecondary: String,
        bgElevated: String,
        bgSelection: String,
        bgCursorLine: String,
        bgHover: String,
        fgPrimary: String,
        fgSecondary: String,
        fgMuted: String,
        accent: String,
        accentFg: String,
        border: String,
        borderFocus: String,
        success: String,
        warning: String,
        error: String,
        info: String
    ) {
        self.bgPrimary = bgPrimary
        self.bgSecondary = bgSecondary
        self.bgElevated = bgElevated
        self.bgSelection = bgSelection
        self.bgCursorLine = bgCursorLine
        self.bgHover = bgHover
        self.fgPrimary = fgPrimary
        self.fgSecondary = fgSecondary
        self.fgMuted = fgMuted
        self.accent = accent
        self.accentFg = accentFg
        self.border = border
        self.borderFocus = borderFocus
        self.success = success
        self.warning = warning
        self.error = error
        self.info = info
    }

    init(ffi: FfiSemanticColors) {
        self.bgPrimary = ffi.bgPrimary
        self.bgSecondary = ffi.bgSecondary
        self.bgElevated = ffi.bgElevated
        self.bgSelection = ffi.bgSelection
        self.bgCursorLine = ffi.bgCursorLine
        self.bgHover = ffi.bgHover
        self.fgPrimary = ffi.fgPrimary
        self.fgSecondary = ffi.fgSecondary
        self.fgMuted = ffi.fgMuted
        self.accent = ffi.accent
        self.accentFg = ffi.accentFg
        self.border = ffi.border
        self.borderFocus = ffi.borderFocus
        self.success = ffi.success
        self.warning = ffi.warning
        self.error = ffi.error
        self.info = ffi.info
    }
}

public struct WorkspaceThemeTypography: Hashable, Sendable {
    public let proseFont: String
    public let uiFont: String
    public let monoFont: String
    public let cjkFallbackFont: String
    public let fontSize: Double
    public let lineHeightMultiple: Double
    public let paragraphSpacing: Double
    public let letterSpacing: Double
    public let maxLineWidthChars: UInt32
    public let cjkLatinAutoSpacing: Bool

    public init(
        proseFont: String,
        uiFont: String,
        monoFont: String,
        cjkFallbackFont: String,
        fontSize: Double,
        lineHeightMultiple: Double,
        paragraphSpacing: Double,
        letterSpacing: Double,
        maxLineWidthChars: UInt32,
        cjkLatinAutoSpacing: Bool
    ) {
        self.proseFont = proseFont
        self.uiFont = uiFont
        self.monoFont = monoFont
        self.cjkFallbackFont = cjkFallbackFont
        self.fontSize = fontSize
        self.lineHeightMultiple = lineHeightMultiple
        self.paragraphSpacing = paragraphSpacing
        self.letterSpacing = letterSpacing
        self.maxLineWidthChars = maxLineWidthChars
        self.cjkLatinAutoSpacing = cjkLatinAutoSpacing
    }

    init(ffi: FfiThemeTypography) {
        self.proseFont = ffi.proseFont
        self.uiFont = ffi.uiFont
        self.monoFont = ffi.monoFont
        self.cjkFallbackFont = ffi.cjkFallbackFont
        self.fontSize = ffi.fontSize
        self.lineHeightMultiple = ffi.lineHeightMultiple
        self.paragraphSpacing = ffi.paragraphSpacing
        self.letterSpacing = ffi.letterSpacing
        self.maxLineWidthChars = ffi.maxLineWidthChars
        self.cjkLatinAutoSpacing = ffi.cjkLatinAutoSpacing
    }
}

public struct WorkspaceSyntaxColors: Hashable, Sendable {
    public let heading: String
    public let link: String
    public let code: String
    public let codeBg: String
    public let blockquote: String
    public let keyword: String
    public let string: String
    public let number: String
    public let comment: String
    public let typeName: String
    public let function: String
    public let `operator`: String
    public let tag: String
    public let attribute: String

    public init(
        heading: String,
        link: String,
        code: String,
        codeBg: String,
        blockquote: String,
        keyword: String,
        string: String,
        number: String,
        comment: String,
        typeName: String,
        function: String,
        `operator`: String,
        tag: String,
        attribute: String
    ) {
        self.heading = heading
        self.link = link
        self.code = code
        self.codeBg = codeBg
        self.blockquote = blockquote
        self.keyword = keyword
        self.string = string
        self.number = number
        self.comment = comment
        self.typeName = typeName
        self.function = function
        self.`operator` = `operator`
        self.tag = tag
        self.attribute = attribute
    }

    init(ffi: FfiSyntaxColors) {
        self.heading = ffi.heading
        self.link = ffi.link
        self.code = ffi.code
        self.codeBg = ffi.codeBg
        self.blockquote = ffi.blockquote
        self.keyword = ffi.keyword
        self.string = ffi.string
        self.number = ffi.number
        self.comment = ffi.comment
        self.typeName = ffi.typeName
        self.function = ffi.function
        self.`operator` = ffi.`operator`
        self.tag = ffi.tag
        self.attribute = ffi.attribute
    }

    public static var fallbackLight: WorkspaceSyntaxColors {
        WorkspaceSyntaxColors(
            heading: "#111827",
            link: "#2563EB",
            code: "#B42318",
            codeBg: "#F3F4F6",
            blockquote: "#4B5563",
            keyword: "#7C3AED",
            string: "#15803D",
            number: "#C2410C",
            comment: "#6B7280",
            typeName: "#0369A1",
            function: "#1D4ED8",
            operator: "#374151",
            tag: "#B91C1C",
            attribute: "#9A3412"
        )
    }
}

public struct WorkspaceTheme: Identifiable, Hashable, Sendable {
    public let version: UInt32
    public let id: String
    public let name: String
    public let appearance: ThemeAppearance
    public let tokens: WorkspaceSemanticColors
    public let typography: WorkspaceThemeTypography
    public let syntax: WorkspaceSyntaxColors

    public init(
        version: UInt32,
        id: String,
        name: String,
        appearance: ThemeAppearance,
        tokens: WorkspaceSemanticColors,
        typography: WorkspaceThemeTypography,
        syntax: WorkspaceSyntaxColors = .fallbackLight
    ) {
        self.version = version
        self.id = id
        self.name = name
        self.appearance = appearance
        self.tokens = tokens
        self.typography = typography
        self.syntax = syntax
    }

    init(ffi: FfiResolvedTheme) {
        self.version = ffi.version
        self.id = ffi.id
        self.name = ffi.name
        self.appearance = ThemeAppearance(ffi: ffi.appearance)
        self.tokens = WorkspaceSemanticColors(ffi: ffi.tokens)
        self.typography = WorkspaceThemeTypography(ffi: ffi.typography)
        self.syntax = WorkspaceSyntaxColors(ffi: ffi.syntax)
    }

    public static var fallbackLight: WorkspaceTheme {
        if let first = TypicaFFI.builtinThemePresets().first {
            return WorkspaceTheme(ffi: first)
        }
        return WorkspaceTheme(
            version: 1,
            id: "light",
            name: "Typica Light",
            appearance: .light,
            tokens: WorkspaceSemanticColors(
                bgPrimary: "#FFFFFF",
                bgSecondary: "#F7F7F5",
                bgElevated: "#FFFFFF",
                bgSelection: "#D7E8FF",
                bgCursorLine: "#F5F7FA",
                bgHover: "#ECECE8",
                fgPrimary: "#1C1B18",
                fgSecondary: "#57554E",
                fgMuted: "#8C897F",
                accent: "#2563EB",
                accentFg: "#FFFFFF",
                border: "#E5E4DF",
                borderFocus: "#2563EB",
                success: "#15803D",
                warning: "#B45309",
                error: "#DC2626",
                info: "#0284C7"
            ),
            typography: WorkspaceThemeTypography(
                proseFont: "New York, Charter, Georgia, serif",
                uiFont: "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
                monoFont: "JetBrains Mono, SF Mono, Menlo, monospace",
                cjkFallbackFont: "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif",
                fontSize: 16.0,
                lineHeightMultiple: 1.6,
                paragraphSpacing: 12.0,
                letterSpacing: 0.0,
                maxLineWidthChars: 72,
                cjkLatinAutoSpacing: true
            )
        )
    }
}

public struct WorkspaceColdStartSnapshot: Hashable, Sendable {
    public let lastOpenItemId: String?
    public let lastOpenItem: WorkspaceItemDetail?
    public let recentItems: [WorkspaceItem]
    public let folders: [WorkspaceFolder]
    public let tags: [WorkspaceTag]
    public let theme: WorkspaceTheme
    public let keymapMode: KeymapMode
    public let vaultConfigured: Bool
    public let vaultUnlocked: Bool
    public let pinConfigured: Bool
    public let outboxPending: UInt64
    public let lastSyncedSeq: UInt64

    init(ffi: FfiColdStartSnapshot) {
        self.lastOpenItemId = ffi.lastOpenItemId
        self.lastOpenItem = ffi.lastOpenItem.map(WorkspaceItemDetail.init(ffi:))
        self.recentItems = ffi.recentItems.map(WorkspaceItem.init(ffi:))
        self.folders = ffi.folders.map(WorkspaceFolder.init(ffi:))
        self.tags = ffi.tags.map(WorkspaceTag.init(ffi:))
        self.theme = WorkspaceTheme(ffi: ffi.theme)
        self.keymapMode = KeymapMode(ffi: ffi.keymapMode)
        self.vaultConfigured = ffi.vaultConfigured
        self.vaultUnlocked = ffi.vaultUnlocked
        self.pinConfigured = ffi.pinConfigured
        self.outboxPending = ffi.outboxPending
        self.lastSyncedSeq = ffi.lastSyncedSeq
    }
}

public struct ColdStartTiming: Sendable {
    public let snapshot: WorkspaceColdStartSnapshot
    public let elapsedMilliseconds: Double

    public init(snapshot: WorkspaceColdStartSnapshot, elapsedMilliseconds: Double) {
        self.snapshot = snapshot
        self.elapsedMilliseconds = elapsedMilliseconds
    }
}

public struct WorkspaceCommand: Identifiable, Hashable, Sendable {
    public let id: String
    public let title: String
    public let category: String

    public init(id: String, title: String, category: String) {
        self.id = id
        self.title = title
        self.category = category
    }

    init(ffi: FfiCommandDescriptor) {
        self.id = ffi.id
        self.title = ffi.title
        self.category = ffi.category
    }
}

public struct WorkspaceConfigEntry: Identifiable, Hashable, Sendable {
    public var id: String { key }
    public let key: String
    public let valueJson: String
    public let revision: UInt64
    public let updatedAt: Int64

    public init(
        key: String,
        valueJson: String,
        revision: UInt64,
        updatedAt: Int64
    ) {
        self.key = key
        self.valueJson = valueJson
        self.revision = revision
        self.updatedAt = updatedAt
    }

    init(ffi: FfiConfigEntry) {
        self.key = ffi.key
        self.valueJson = ffi.valueJson
        self.revision = ffi.revision
        self.updatedAt = ffi.updatedAt
    }
}

public struct WorkspaceAiGlobalPolicy: Equatable, Hashable, Sendable {
    public let key: String
    public let enabled: Bool
    public let configured: Bool
    public let revision: UInt64?
    public let updatedAt: Int64?

    public init(
        key: String = TypicaWorkspaceBridge.aiGlobalEnabledConfigKey,
        enabled: Bool = true,
        configured: Bool = false,
        revision: UInt64? = nil,
        updatedAt: Int64? = nil
    ) {
        self.key = key
        self.enabled = enabled
        self.configured = configured
        self.revision = revision
        self.updatedAt = updatedAt
    }

    init(ffi: FfiAiGlobalPolicy) {
        self.key = ffi.key
        self.enabled = ffi.enabled
        self.configured = ffi.configured
        self.revision = ffi.revision
        self.updatedAt = ffi.updatedAt
    }
}

public struct PendingRemoteKeymapOverrides: Equatable, Hashable, Sendable, Codable {
    public let valueJson: String
    public let revision: UInt64
    public let updatedAt: Int64
    public let payloadDigest: String
    public let sensitiveCommands: [String]

    public init(
        valueJson: String,
        revision: UInt64,
        updatedAt: Int64,
        payloadDigest: String,
        sensitiveCommands: [String]
    ) {
        self.valueJson = valueJson
        self.revision = revision
        self.updatedAt = updatedAt
        self.payloadDigest = payloadDigest
        self.sensitiveCommands = sensitiveCommands
    }
}

public enum WorkspaceExportFormat: String, CaseIterable, Identifiable, Hashable, Sendable {
    case markdown
    case raw
    case json

    public var id: String { rawValue }

    init(ffi: FfiExportFormat) {
        switch ffi {
        case .markdown: self = .markdown
        case .raw: self = .raw
        case .json: self = .json
        }
    }

    var ffiValue: FfiExportFormat {
        switch self {
        case .markdown: return .markdown
        case .raw: return .raw
        case .json: return .json
        }
    }

    public var displayTitle: String {
        switch self {
        case .markdown: return "Markdown"
        case .raw: return "Original File"
        case .json: return "JSON"
        }
    }
}

public struct WorkspaceExportedItem: Equatable, Hashable, Sendable {
    public let filename: String
    public let mimeType: String
    public let bytes: Data
    public let textPreview: String?

    public init(
        filename: String,
        mimeType: String,
        bytes: Data,
        textPreview: String? = nil
    ) {
        self.filename = filename
        self.mimeType = mimeType
        self.bytes = bytes
        self.textPreview = textPreview
    }

    init(ffi: FfiExportedItem) {
        self.filename = ffi.filename
        self.mimeType = ffi.mimeType
        self.bytes = ffi.bytes
        self.textPreview = ffi.textPreview
    }
}
