import Foundation
import Observation
import SwiftUI
import TypicaCore
import UniformTypeIdentifiers

public struct ExportedItemFileDocument: FileDocument, Sendable {
    public static var readableContentTypes: [UTType] { [.data, .plainText, .json, .item] }
    public static var writableContentTypes: [UTType] { [.data, .plainText, .json, .item] }

    public let data: Data

    public init(data: Data) {
        self.data = data
    }

    public init(configuration: ReadConfiguration) throws {
        self.data = configuration.file.regularFileContents ?? Data()
    }

    public func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

@MainActor
@Observable
public final class ItemExportSheetModel {
    public var selectedFormat: WorkspaceExportFormat = .markdown
    public private(set) var preparedExport: WorkspaceExportedItem?
    public private(set) var exportDocument: ExportedItemFileDocument?
    public private(set) var exportContentType: UTType = .plainText
    public var isPresentingFileExporter: Bool = false
    public var isVaultLockedError: Bool = false
    public var statusMessage: String?
    public var errorMessage: String?

    public init() {}

    public func resetForItemChange() {
        preparedExport = nil
        exportDocument = nil
        exportContentType = .plainText
        isPresentingFileExporter = false
        isVaultLockedError = false
        statusMessage = nil
        errorMessage = nil
    }

    @discardableResult
    public func preparePreview(itemId: String, store: TypicaWorkspaceStore) -> WorkspaceExportedItem? {
        errorMessage = nil
        isVaultLockedError = false
        do {
            let exported = try store.exportItem(id: itemId, format: selectedFormat)
            preparedExport = exported
            exportDocument = ExportedItemFileDocument(data: exported.bytes)
            exportContentType = Self.resolvedUTType(for: exported, format: selectedFormat)
            return exported
        } catch let error as WorkspaceError {
            preparedExport = nil
            exportDocument = nil
            if case .vaultLocked = error {
                isVaultLockedError = true
            }
            errorMessage = error.localizedDescription
            return nil
        } catch {
            preparedExport = nil
            exportDocument = nil
            errorMessage = error.localizedDescription
            return nil
        }
    }

    @discardableResult
    public func prepareExport(itemId: String, store: TypicaWorkspaceStore) -> WorkspaceExportedItem? {
        statusMessage = nil
        return preparePreview(itemId: itemId, store: store)
    }

    public func beginExport(itemId: String, store: TypicaWorkspaceStore) {
        guard prepareExport(itemId: itemId, store: store) != nil else {
            isPresentingFileExporter = false
            return
        }
        isPresentingFileExporter = true
    }

    @discardableResult
    public func exportToURL(
        _ destinationURL: URL,
        itemId: String,
        store: TypicaWorkspaceStore
    ) -> Bool {
        guard let exported = prepareExport(itemId: itemId, store: store) else {
            return false
        }
        do {
            try exported.bytes.write(to: destinationURL, options: .atomic)
            statusMessage = "Exported \(exported.filename) to \(destinationURL.lastPathComponent)."
            errorMessage = nil
            isVaultLockedError = false
            return true
        } catch {
            errorMessage = error.localizedDescription
            statusMessage = nil
            return false
        }
    }

    public func handleFileExporterResult(_ result: Result<URL, any Error>) {
        isPresentingFileExporter = false
        switch result {
        case .success(let url):
            statusMessage = "Exported \(url.lastPathComponent)."
            errorMessage = nil
            isVaultLockedError = false
        case .failure(let error):
            let nsError = error as NSError
            if nsError.domain == NSCocoaErrorDomain && nsError.code == NSUserCancelledError {
                return
            }
            errorMessage = error.localizedDescription
            statusMessage = nil
        }
    }

    public static func resolvedUTType(
        for exported: WorkspaceExportedItem,
        format: WorkspaceExportFormat
    ) -> UTType {
        switch format {
        case .markdown:
            return UTType(filenameExtension: "md", conformingTo: .plainText) ?? .plainText
        case .json:
            return .json
        case .raw:
            let ext = (exported.filename as NSString).pathExtension
            if !ext.isEmpty, let byExt = UTType(filenameExtension: ext) {
                return byExt
            }
            if let byMime = UTType(mimeType: exported.mimeType) {
                return byMime
            }
            return .data
        }
    }
}

public struct ItemExportSheetView: View {
    let item: WorkspaceItem
    @Bindable var store: TypicaWorkspaceStore
    @Bindable var model: ItemExportSheetModel
    let onOpenAuth: () -> Void
    @Environment(\.dismiss) private var dismiss

    public init(
        item: WorkspaceItem,
        store: TypicaWorkspaceStore,
        model: ItemExportSheetModel,
        onOpenAuth: @escaping () -> Void = {}
    ) {
        self.item = item
        self.store = store
        self.model = model
        self.onOpenAuth = onOpenAuth
    }

    public var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    itemHeaderCard

                    Picker("Format", selection: $model.selectedFormat) {
                        ForEach(WorkspaceExportFormat.allCases) { format in
                            Text(format.displayTitle).tag(format)
                        }
                    }
                    .pickerStyle(.segmented)

                    if let errorMessage = model.errorMessage {
                        VStack(alignment: .leading, spacing: 8) {
                            HStack(alignment: .top, spacing: 8) {
                                Image(systemName: model.isVaultLockedError ? "lock.shield.fill" : "exclamationmark.triangle.fill")
                                Text(errorMessage)
                                    .font(.caption)
                                Spacer()
                            }
                            if model.isVaultLockedError {
                                Button("Unlock Privacy Vault...") {
                                    dismiss()
                                    onOpenAuth()
                                }
                                .buttonStyle(.bordered)
                                .font(.caption)
                            }
                        }
                        .padding(10)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(typicaHex: store.activeTheme.tokens.error).opacity(0.12))
                        .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.error))
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                    }

                    if let statusMessage = model.statusMessage {
                        Label(statusMessage, systemImage: "checkmark.circle.fill")
                            .font(.caption)
                            .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.success))
                            .padding(10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color(typicaHex: store.activeTheme.tokens.success).opacity(0.12))
                            .clipShape(RoundedRectangle(cornerRadius: 8))
                    }

                    if let exported = model.preparedExport {
                        GroupBox("Export Details") {
                            VStack(alignment: .leading, spacing: 8) {
                                LabeledContent("Filename", value: exported.filename)
                                LabeledContent("MIME Type", value: exported.mimeType)
                                LabeledContent(
                                    "Size",
                                    value: ByteCountFormatter.string(
                                        fromByteCount: Int64(exported.bytes.count),
                                        countStyle: .file
                                    )
                                )
                                if let preview = exported.textPreview {
                                    Divider()
                                    ScrollView {
                                        Text(preview)
                                            .font(.caption.monospaced())
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                            .textSelection(.enabled)
                                    }
                                    .frame(maxHeight: 200)
                                }
                            }
                            .padding(.vertical, 4)
                        }
                    }
                }
                .padding(16)
            }
            .background(Color(typicaHex: store.activeTheme.tokens.bgPrimary))
            .navigationTitle("Export Item")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") {
                        dismiss()
                    }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Export...") {
                        model.beginExport(itemId: item.id, store: store)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(store.isAppLocked || model.isVaultLockedError || model.preparedExport == nil)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 460, idealWidth: 540, minHeight: 380, idealHeight: 500)
        #endif
        .task(id: "\(item.id)-\(model.selectedFormat.rawValue)-\(store.vaultUnlocked)") {
            _ = model.preparePreview(itemId: item.id, store: store)
        }
        .fileExporter(
            isPresented: $model.isPresentingFileExporter,
            document: model.exportDocument,
            contentType: model.exportContentType,
            defaultFilename: model.preparedExport?.filename
        ) { result in
            model.handleFileExporterResult(result)
        }
    }

    private var itemHeaderCard: some View {
        HStack(spacing: 10) {
            Image(systemName: item.kind.systemImageName)
                .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.accent))
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title.isEmpty ? "Untitled" : item.title)
                    .font(.headline)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgPrimary))
                Text("\(item.kind.displayTitle) • \(item.encryptionMode.rawValue)")
                    .font(.caption)
                    .foregroundStyle(Color(typicaHex: store.activeTheme.tokens.fgMuted))
            }
            Spacer()
        }
        .padding(12)
        .background(Color(typicaHex: store.activeTheme.tokens.bgSecondary))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }
}
