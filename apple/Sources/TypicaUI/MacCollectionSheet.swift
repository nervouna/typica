#if os(macOS)
import SwiftUI
import TypicaCore
import TypicaShareExtension
import UniformTypeIdentifiers

struct MacCollectionSheet: View {
    @Bindable var session: MacCollectionSession
    let store: TypicaWorkspaceStore
    let layout: WorkspaceLayoutState

    @State private var isPickingFile = false
    @State private var fileURL: URL?
    @State private var saveRequested = false
    @State private var message: String?
    @FocusState private var isLinkFocused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Collect into Typica")
                .font(.title2)
            if session.isSaved && !session.isSaving {
                Text(message ?? "Saved to the workspace.")
            } else {
                fields.disabled(saveRequested || session.isSaving)
                if session.isSaving {
                    ProgressView("Saving…")
                        .controlSize(.small)
                } else if let error = message ?? (session.source == .file ? session.fileError : nil) {
                    Text(error)
                        .foregroundStyle(.red)
                }
            }
            HStack {
                Spacer()
                Button(session.isSaved ? "Close" : "Cancel") {
                    layout.collectionSession = nil
                }
                .keyboardShortcut(.cancelAction)
                if !session.isSaved {
                    Button("Save") {
                        saveRequested = true
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(
                        saveRequested || session.isSaving || session.isReadingFile
                            || !session.isCurrent(store: store, layout: layout)
                    )
                }
            }
        }
        .padding(24)
        .frame(width: 460)
        .onAppear { isLinkFocused = true }
        .onChange(of: session.source) { _, source in
            message = nil
            isLinkFocused = source == .link
        }
        .fileImporter(isPresented: $isPickingFile, allowedContentTypes: [.item]) { result in
            guard session.isCurrent(store: store, layout: layout) else { return }
            switch result {
            case .success(let url):
                message = nil
                fileURL = url
            case .failure(let error):
                message = error.localizedDescription
            }
        }
        .task(id: fileURL) {
            if let fileURL {
                await session.loadFile(fileURL, store: store, layout: layout)
                if !Task.isCancelled {
                    self.fileURL = nil
                }
            }
        }
        .task(id: saveRequested) {
            if saveRequested {
                await save()
                saveRequested = false
            }
        }
    }

    private var fields: some View {
        Form {
            Picker("Source", selection: $session.source) {
                Text("Web Link").tag(MacCollectionSession.Source.link)
                Text("File").tag(MacCollectionSession.Source.file)
            }
            .pickerStyle(.segmented)

            switch session.source {
            case .link:
                TextField("URL", text: $session.link, prompt: Text("https://example.com"))
                    .focused($isLinkFocused)
            case .file:
                LabeledContent("File") {
                    HStack {
                        if session.isReadingFile {
                            ProgressView()
                                .controlSize(.small)
                        } else if let filename = session.filePayload?.defaultTitle {
                            Text(filename)
                                .lineLimit(1)
                        }
                        Button("Choose File…") {
                            isPickingFile = true
                        }
                        .disabled(session.isReadingFile)
                    }
                }
            }

            TextField("Title", text: $session.title, prompt: Text("Optional"))
            Picker("Folder", selection: $session.destination) {
                if session.destination == .unspecified {
                    Text("Choose a Non-Vault Destination").tag(MacCollectionSession.Destination.unspecified)
                }
                Text("No Folder").tag(MacCollectionSession.Destination.root)
                ForEach(store.folders.filter { !store.isFolderVaultIsolated($0.id) }) { folder in
                    Text(folder.name).tag(MacCollectionSession.Destination.folder(folder.id))
                }
            }
            TextField("Tags", text: $session.tags, prompt: Text("Comma-separated"))
        }
        .formStyle(.columns)
    }

    private func save() async {
        do {
            let result = try await WorkspaceCommandDispatcher(store: store, layout: layout).saveCollection(session)
            guard session.isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            var confirmation = "Saved “\(result.item.item.title)”."
            if !result.opened {
                confirmation += " The current note is still open."
                if let error = store.lastError { confirmation += " \(error)" }
            }
            if let error = result.uploadStagingError {
                confirmation += " Couldn’t queue the file for upload. \(error)"
            }
            message = confirmation
        } catch {
            guard session.isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            message = error.localizedDescription
        }
    }
}
#endif
