import Observation
import SwiftUI
import TypicaCore

@MainActor
@Observable
public final class ShareExtensionComposerViewModel {
    public let coordinator: ShareIngestionCoordinator
    public var payloads: [ShareIngestionPayload]
    public var titleOverride: String = ""
    public var notesOverride: String = ""
    public var selectedFolderId: String?
    public var tagsInput: String = ""
    public var folders: [WorkspaceFolder] = []
    public private(set) var lastElapsedMs: Double?
    public var errorMessage: String?

    public init(
        coordinator: ShareIngestionCoordinator,
        initialPayloads: [ShareIngestionPayload] = []
    ) {
        self.coordinator = coordinator
        self.payloads = initialPayloads
        self.titleOverride = initialPayloads.first?.defaultTitle ?? ""
        self.folders = (try? coordinator.listFolders()) ?? []
    }

    public func loadFromExtensionContext(_ context: NSExtensionContext?) async {
        let loaded = await ShareExtensionItemLoader.loadPayloads(from: context)
        if !loaded.isEmpty {
            payloads = loaded
            if titleOverride.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                titleOverride = loaded.first?.defaultTitle ?? ""
            }
        }
    }

    public func saveAll() throws -> [ShareIngestionResult] {
        guard !payloads.isEmpty else {
            throw WorkspaceError.invalidInput("No shared items to save.")
        }
        let tags = tagsInput
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }

        var results: [ShareIngestionResult] = []
        var totalMs = 0.0
        for (idx, rawPayload) in payloads.enumerated() {
            let effectivePayload = applyingNotesOverrideIfSingle(rawPayload, isSingle: payloads.count == 1)
            let overrideTitle = idx == 0 ? titleOverride : nil
            let res = try coordinator.ingest(
                effectivePayload,
                titleOverride: overrideTitle,
                folderId: selectedFolderId,
                tagNames: tags
            )
            totalMs += res.elapsedMilliseconds
            results.append(res)
        }
        lastElapsedMs = totalMs
        errorMessage = nil
        return results
    }

    private func applyingNotesOverrideIfSingle(
        _ payload: ShareIngestionPayload,
        isSingle: Bool
    ) -> ShareIngestionPayload {
        let trimmedNotes = notesOverride.trimmingCharacters(in: .whitespacesAndNewlines)
        guard isSingle, !trimmedNotes.isEmpty else {
            return payload
        }
        switch payload {
        case .url(let url, let title, _):
            return .url(url, title: title, notes: trimmedNotes)
        case .image(let data, let filename, let mimeType, _):
            return .image(data: data, filename: filename, mimeType: mimeType, caption: trimmedNotes)
        case .audio(let data, let filename, let mimeType, _):
            return .audio(data: data, filename: filename, mimeType: mimeType, notes: trimmedNotes)
        case .video(let data, let filename, let mimeType, _):
            return .video(data: data, filename: filename, mimeType: mimeType, notes: trimmedNotes)
        case .file(let data, let filename, let mimeType, _):
            return .file(data: data, filename: filename, mimeType: mimeType, notes: trimmedNotes)
        case .markdown, .text:
            return payload
        }
    }
}

public struct TypicaShareExtensionView: View {
    @State private var viewModel: ShareExtensionComposerViewModel
    private let extensionContext: NSExtensionContext?
    private let onCancel: () -> Void
    private let onComplete: ([ShareIngestionResult]) -> Void

    public init(
        coordinator: ShareIngestionCoordinator,
        initialPayloads: [ShareIngestionPayload] = [],
        extensionContext: NSExtensionContext? = nil,
        onCancel: @escaping () -> Void = {},
        onComplete: @escaping ([ShareIngestionResult]) -> Void = { _ in }
    ) {
        self._viewModel = State(
            initialValue: ShareExtensionComposerViewModel(
                coordinator: coordinator,
                initialPayloads: initialPayloads
            )
        )
        self.extensionContext = extensionContext
        self.onCancel = onCancel
        self.onComplete = onComplete
    }

    public var body: some View {
        NavigationStack {
            Form {
                if let err = viewModel.errorMessage {
                    Section {
                        Label(err, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                    }
                }

                Section("Shared Content (\(viewModel.payloads.count))") {
                    if viewModel.payloads.isEmpty {
                        Text("Waiting for shared items...")
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(Array(viewModel.payloads.enumerated()), id: \.offset) { _, payload in
                            Label(payload.defaultTitle, systemImage: payload.previewKind.systemImageName)
                        }
                    }
                }

                Section("Details") {
                    TextField("Title", text: $viewModel.titleOverride)
                    TextField("Notes / Caption", text: $viewModel.notesOverride, axis: .vertical)
                        .lineLimit(2...4)
                    TextField("Tags (comma-separated)", text: $viewModel.tagsInput)
                    Picker("Folder", selection: $viewModel.selectedFolderId) {
                        Text("Inbox / Root").tag(Optional<String>.none)
                        ForEach(viewModel.folders.filter { !$0.isVault }) { folder in
                            Text(folder.name).tag(Optional(folder.id))
                        }
                    }
                }
            }
            .navigationTitle("Save to Typica")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", action: onCancel)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        do {
                            let results = try viewModel.saveAll()
                            onComplete(results)
                        } catch {
                            viewModel.errorMessage = error.localizedDescription
                        }
                    }
                    .disabled(viewModel.payloads.isEmpty)
                }
            }
            .task {
                if viewModel.payloads.isEmpty, let extensionContext {
                    await viewModel.loadFromExtensionContext(extensionContext)
                }
            }
        }
        #if os(macOS)
        .frame(minWidth: 360, idealWidth: 460, minHeight: 360, idealHeight: 480)
        #endif
    }
}
