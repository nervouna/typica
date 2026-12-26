#if os(macOS)
import AppKit
import SwiftUI
import TypicaCore

struct MacCollectionSheet: View {
    private enum FocusedField: Hashable {
        case link
        case file
    }

    @Bindable var session: MacCollectionSession
    let store: TypicaWorkspaceStore
    let layout: WorkspaceLayoutState

    @Environment(\.colorScheme) private var colorScheme
    @FocusState private var focusedField: FocusedField?
    @State private var isPickingFile = false
    @State private var picker: UUID?
    @State private var saveRequested = false
    @State private var message: String?

    private let accent = Color(red: 0.70, green: 0.26, blue: 0.13)

    var body: some View {
        let fileRead = session.fileRead
        VStack(alignment: .leading, spacing: 18) {
            Text(macCollectionText("Collect"))
                .font(headingFont)
                .foregroundStyle(ink)
                .accessibilityAddTraits(.isHeader)

            ViewThatFits(in: .vertical) {
                content.fixedSize(horizontal: false, vertical: true)
                ScrollView {
                    content
                }
            }

            actions
        }
        .padding(24)
        .frame(width: 530)
        .background(paper)
        .onAppear { focusSource() }
        .onChange(of: session.source) {
            message = nil
            focusSource()
        }
        .onChange(of: session.link) { message = nil }
        .onChange(of: session.destination) { message = nil }
        .fileImporter(
            isPresented: $isPickingFile,
            allowedContentTypes: [.item],
            allowsMultipleSelection: false,
            onCompletion: finishChoosingFile,
            onCancellation: cancelChoosingFile
        )
        .task(id: fileRead) {
            if let fileRead {
                await session.loadFile(fileRead, store: store, layout: layout)
            }
        }
        .task(id: saveRequested) {
            if saveRequested {
                await save()
                saveRequested = false
            }
        }
    }

    private var headingFont: Font {
        if Bundle.main.preferredLocalizations.first?.hasPrefix("zh") == true {
            return .custom("Songti SC", size: 29, relativeTo: .largeTitle).weight(.semibold)
        }
        return .system(.largeTitle, design: .serif, weight: .semibold)
    }

    private var ink: Color {
        if colorScheme == .dark { return Color(red: 0.96, green: 0.93, blue: 0.90) }
        return Color(red: 0.17, green: 0.13, blue: 0.11)
    }

    private var paper: Color {
        if colorScheme == .dark { return Color(red: 0.15, green: 0.14, blue: 0.13) }
        return Color(red: 0.99, green: 0.98, blue: 0.96)
    }

    private var availableFolders: [WorkspaceFolder] {
        store.folders.filter { !store.isFolderVaultIsolated($0.id) }
    }

    private var unavailableDestination: Bool {
        guard case .folder(let id) = session.destination else { return false }
        return !availableFolders.contains { $0.id == id }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 14) {
            if !session.isSaved {
                fields.disabled(saveRequested || session.isSaving)
            }
            if session.isSaving {
                ProgressView(macCollectionText("Saving…"))
                    .controlSize(.small)
            } else if session.isSaved {
                Text(message ?? macCollectionText("Saved to the workspace."))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            } else if let error = message ?? (session.source == .file ? session.fileError : nil) {
                Label(error, systemImage: "exclamationmark.circle")
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var fields: some View {
        VStack(alignment: .leading, spacing: 14) {
            Picker(macCollectionText("Source"), selection: $session.source) {
                Label(macCollectionText("Web Link"), systemImage: "link")
                    .tag(MacCollectionSession.Source.link)
                Label(macCollectionText("Local File"), systemImage: "doc")
                    .tag(MacCollectionSession.Source.file)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .fixedSize(horizontal: true, vertical: false)

            if session.source == .link {
                linkSource
            } else {
                fileSource
            }

            Divider()
            metadataRow("Save to") { destinationPicker }
            metadataRow("Title") {
                TextField(macCollectionText("Title"), text: $session.title, prompt: Text(macCollectionText("Optional")))
                    .textFieldStyle(.roundedBorder)
            }
            metadataRow("Tags") {
                TextField(
                    macCollectionText("Tags"),
                    text: $session.tags,
                    prompt: Text(macCollectionText("Separate with commas"))
                )
                .textFieldStyle(.roundedBorder)
            }
            if session.source == .link {
                noteField("Note", text: $session.linkNotes)
            } else if let file = session.confirmedFile, file.allowsNotes {
                noteField(file.kind == .image ? "Caption" : "Note", text: $session.fileNotes)
            }
        }
    }

    private var linkSource: some View {
        VStack(alignment: .leading, spacing: 10) {
            TextField(
                macCollectionText("URL"), text: $session.link, prompt: Text(macCollectionText("Paste a web link"))
            )
            .textFieldStyle(.roundedBorder)
            .controlSize(.large)
            .focused($focusedField, equals: .link)

            if let host = session.linkHost {
                let title = session.title.trimmingCharacters(in: .whitespacesAndNewlines)
                HStack(spacing: 12) {
                    sourceIcon("link")
                    VStack(alignment: .leading, spacing: 3) {
                        if !title.isEmpty {
                            Text(verbatim: title)
                                .font(.headline)
                                .lineLimit(1)
                        }
                        Text(verbatim: host)
                            .font(title.isEmpty ? .headline : .subheadline)
                            .foregroundStyle(title.isEmpty ? .primary : .secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(host)
                    }
                }
                .modifier(CollectionPreviewCard())
            }
        }
    }

    private var fileSource: some View {
        VStack(alignment: .leading, spacing: 10) {
            Button(macCollectionText(session.confirmedFile == nil ? "Choose File…" : "Change File…")) {
                message = nil
                if let picker = session.beginFilePicker(store: store, layout: layout) {
                    self.picker = picker
                    isPickingFile = true
                }
            }
            .focused($focusedField, equals: .file)
            .disabled(picker != nil)

            if session.isReadingFile {
                ProgressView(macCollectionText("Reading file…"))
                    .controlSize(.small)
                    .modifier(CollectionPreviewCard())
            } else if let file = session.confirmedFile {
                HStack(spacing: 12) {
                    if let thumbnail = file.thumbnail {
                        Image(decorative: thumbnail, scale: 1)
                            .resizable()
                            .scaledToFit()
                            .frame(width: 68, height: 50)
                            .clipShape(.rect(cornerRadius: 5))
                    } else {
                        sourceIcon(fileIcon(file.kind))
                    }
                    VStack(alignment: .leading, spacing: 4) {
                        Text(verbatim: file.filename)
                            .font(.headline)
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(file.filename)
                        HStack(spacing: 12) {
                            Text(file.type?.localizedDescription ?? macCollectionText("File"))
                            Text(Int64(file.byteSize), format: .byteCount(style: .file))
                        }
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                    }
                }
                .modifier(CollectionPreviewCard())
            }
        }
    }

    private var destinationPicker: some View {
        VStack(alignment: .leading, spacing: 4) {
            Picker(macCollectionText("Save to"), selection: $session.destination) {
                if session.destination == .unspecified {
                    Text(macCollectionText("Choose a Folder")).tag(MacCollectionSession.Destination.unspecified)
                }
                if unavailableDestination {
                    Text(macCollectionText("Unavailable Folder")).tag(session.destination)
                }
                Text(macCollectionText("Inbox")).tag(MacCollectionSession.Destination.root)
                ForEach(availableFolders) { folder in
                    Text(verbatim: folder.name).tag(MacCollectionSession.Destination.folder(folder.id))
                }
            }
            .labelsHidden()
            .accessibilityLabel(macCollectionText("Save to"))

            if session.destination == .unspecified {
                Text(macCollectionText("Choose a destination outside the Privacy Vault."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    private var actions: some View {
        HStack {
            Spacer()
            Button(macCollectionText(session.isSaved ? "Close" : "Cancel")) {
                guard !hasMarkedText, layout.collectionSession === session else { return }
                layout.collectionSession = nil
            }
            .keyboardShortcut(.cancelAction)
            if !session.isSaved {
                Button(macCollectionText("Save")) {
                    guard !hasMarkedText, !saveRequested else { return }
                    message = nil
                    saveRequested = true
                }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .tint(accent)
                .disabled(
                    saveRequested || session.isSaving || session.isReadingFile || picker != nil
                        || !session.isCurrent(store: store, layout: layout)
                        || (session.source == .link && session.linkHost == nil)
                )
            }
        }
        .controlSize(.large)
    }

    private var hasMarkedText: Bool {
        let input = NSApp.keyWindow?.firstResponder as? any NSTextInputClient
        return input?.hasMarkedText() == true
    }

    private func metadataRow(_ label: String, @ViewBuilder field: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(macCollectionText(label))
                .foregroundStyle(.secondary)
                .frame(width: 70, alignment: .leading)
                .accessibilityHidden(true)
            field()
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func noteField(_ label: String, text: Binding<String>) -> some View {
        metadataRow(label) {
            TextField(macCollectionText(label), text: text, prompt: Text(macCollectionText("Optional")), axis: .vertical)
                .lineLimit(2...4)
                .textFieldStyle(.roundedBorder)
        }
    }

    private func sourceIcon(_ name: String) -> some View {
        Image(systemName: name)
            .font(.title3)
            .foregroundStyle(ink)
            .frame(width: 34, height: 34)
            .accessibilityHidden(true)
    }

    private func fileIcon(_ kind: ItemKind) -> String {
        switch kind {
        case .image: "photo"
        case .audio: "waveform"
        case .video: "film"
        default: "doc"
        }
    }

    private func focusSource() {
        focusedField = session.source == .link ? .link : .file
    }

    private func finishChoosingFile(_ result: Result<[URL], Error>) {
        guard let picker else { return }
        self.picker = nil
        session.finishFilePicker(picker, result: result, store: store, layout: layout)
    }

    private func cancelChoosingFile() {
        guard let picker else { return }
        self.picker = nil
        session.cancelFilePicker(picker)
    }

    private func save() async {
        do {
            let result = try await WorkspaceCommandDispatcher(store: store, layout: layout).saveCollection(session)
            guard session.isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            var confirmation = [macCollectionText("Saved to the workspace.")]
            if !result.opened {
                confirmation.append(macCollectionText("Your current note is still open."))
                if let error = store.lastError { confirmation.append(error) }
            }
            if let error = result.uploadStagingError {
                confirmation.append(macCollectionText("Couldn’t queue the file for upload. %@", detail: error))
            }
            message = confirmation.joined(separator: "\n")
        } catch {
            guard session.isCurrent(store: store, layout: layout), !Task.isCancelled else { return }
            if case WorkspaceError.invalidInput(let details) = error {
                message = details
            } else {
                message = error.localizedDescription
            }
        }
    }
}

private struct CollectionPreviewCard: ViewModifier {
    func body(content: Content) -> some View {
        content
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(12)
            .background(.primary.opacity(0.05), in: .rect(cornerRadius: 9))
            .overlay {
                RoundedRectangle(cornerRadius: 9)
                    .strokeBorder(.primary.opacity(0.10))
                    .allowsHitTesting(false)
            }
    }
}
#endif
