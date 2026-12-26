#if os(macOS)
import AVKit
import SwiftUI
import TypicaCore

struct MacAVMediaPlayer: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    @State private var model: MediaPlayerViewModel
    @State private var draft = DocumentDraftSession()
    @State private var isVisible = false
    @State private var playback = MacMediaPlayback()
    @State private var showsInspector = true
    @State private var section = Section.notes
    @State private var download: UUID?
    @State private var scrubbingTime: Double?

    init(item: WorkspaceItem, sourceText: Binding<String>, bridge: TypicaWorkspaceBridge?, theme: WorkspaceTheme) {
        self.item = item
        self._sourceText = sourceText
        self.bridge = bridge
        self.theme = theme
        self._model = State(initialValue: MediaPlayerViewModel(kind: item.kind))
    }

    private enum Section: Hashable {
        case notes
        case transcript
        case chapters
    }

    private var isAudio: Bool { item.kind == .audio }

    var body: some View {
        Group {
            if item.decryptionLocked {
                Label(documentText("Preview unavailable"), systemImage: "lock")
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            } else if draft.matches(item: item, source: sourceText), let token = draft.token {
                VStack(spacing: 12) {
                    header(token: token)
                    if isAudio && playback.player != nil {
                        playerPane(token: token)
                        if showsInspector {
                            inspector(token: token)
                        } else {
                            Spacer(minLength: 0)
                        }
                    } else {
                        DocumentReadingLayout(showsInspector: showsInspector) {
                            playerPane(token: token)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                            if showsInspector {
                                inspector(token: token)
                            }
                        }
                    }
                }
                .padding(.bottom, 6)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
        .tint(Color(viewerHex: theme.tokens.accent))
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .environment(\.colorScheme, theme.appearance == .dark ? .dark : .light)
        .onAppear {
            isVisible = true
            synchronizeMedia()
        }
        .onChange(of: item) { _, _ in synchronizeMedia() }
        .onChange(of: sourceText) { _, _ in synchronizeMedia() }
        .onDisappear {
            isVisible = false
            draft.clear()
            model.invalidateMediaSelection()
            playback.detach()
            download = nil
            scrubbingTime = nil
        }
        .task(id: draft.target) {
            guard draft.target == DocumentPreviewTarget(item) else { return }
            await model.loadPosterThumbnail(item: item, bridge: bridge)
        }
        .task(id: download) {
            guard let download, download == draft.token else { return }
            await downloadMedia(request: download)
        }
    }

    private func header(token: UUID) -> some View {
        HStack(spacing: 10) {
            Label {
                Text(documentText(isAudio ? "Audio" : "Video"))
                    .font(.headline)
            } icon: {
                Image(systemName: isAudio ? "waveform" : "play.rectangle")
                    .foregroundStyle(Color(viewerHex: theme.tokens.accent))
            }
            let format = BlobTempFileStore.fileExtension(forMimeType: item.mimeType)
            if format != "bin" {
                Text(format.uppercased())
                    .font(.caption)
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))
            }
            Spacer(minLength: 4)

            ViewThatFits(in: .horizontal) {
                timestampButton(token: token)
                    .labelStyle(.titleAndIcon)
                    .fixedSize()
                timestampButton(token: token)
                    .labelStyle(.iconOnly)
            }

            DocumentInspectorButton(isPresented: $showsInspector)
        }
        .buttonStyle(.bordered)
        .padding(.horizontal, 4)
        .padding(.vertical, 3)
    }

    private func timestampButton(token: UUID) -> some View {
        let title = documentText("Insert timestamp")
        return Button(title, systemImage: "clock") {
            editDraft(token: token) {
                model.seek(toSeconds: playback.currentTime)
                model.insertTimestampAtCurrentTime()
                section = .transcript
                showsInspector = true
                return true
            }
        }
        .help(title)
    }

    @ViewBuilder
    private func playerPane(token: UUID) -> some View {
        if let player = playback.player, !playback.playbackFailed {
            VStack(spacing: 10) {
                if !isAudio {
                    ZStack {
                        Color.black
                        MacVideoSurface(player: player)
                        if !playback.hasStarted, playback.currentTime == 0, hasPoster {
                            poster.allowsHitTesting(false)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
                }
                HStack(spacing: 12) {
                    if isAudio && hasPoster {
                        poster
                            .frame(width: 62, height: 62)
                            .clipShape(RoundedRectangle(cornerRadius: 7))
                    }
                    transport(player)
                }
            }
            .padding(12)
            .background(Color(viewerHex: theme.tokens.bgSecondary), in: RoundedRectangle(cornerRadius: 10))
        } else {
            unavailableMedia(token: token)
        }
    }

    private func unavailableMedia(token: UUID) -> some View {
        ScrollView {
            VStack(spacing: 10) {
                if hasPoster {
                    poster
                        .frame(maxHeight: 220)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                }
                unavailableMediaLabel
                    .font(.headline)
                if draft.target?.allowsPreview == true, item.blobSha256 != nil, bridge != nil, !model.isUsingLocalCache {
                    Button(documentText("Download media"), systemImage: "arrow.down.circle") {
                        guard draft.token == token else { return }
                        download = token
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(download != nil)

                    if download != nil {
                        ProgressView().controlSize(.small)
                    } else if model.playbackError != nil {
                        Text(documentText("Download failed"))
                            .font(.caption)
                            .foregroundStyle(Color(viewerHex: theme.tokens.error))
                    }
                }
            }
            .frame(maxWidth: .infinity)
            .padding(16)
        }
        .defaultScrollAnchor(.center)
        .scrollBounceBehavior(.basedOnSize)
        .background(Color(viewerHex: theme.tokens.bgSecondary), in: RoundedRectangle(cornerRadius: 10))
    }

    @ViewBuilder
    private var unavailableMediaLabel: some View {
        if draft.target?.allowsPreview == false {
            Label(documentText("Protected attachment"), systemImage: "lock")
        } else {
            Label(
                documentText(isAudio ? "Audio unavailable" : "Video unavailable"),
                systemImage: isAudio ? "waveform" : "play.rectangle"
            )
        }
    }

    private var hasPoster: Bool {
        guard draft.target?.allowsPreview == true else { return false }
        return model.posterImageData != nil || model.posterURL != nil
    }

    @ViewBuilder
    private var poster: some View {
        if let data = model.posterImageData, let image = PlatformImageDecoder.image(from: data) {
            image.resizable().scaledToFit()
        } else if let url = model.posterURL {
            AsyncImage(url: url) { phase in
                if case .success(let image) = phase {
                    image.resizable().scaledToFit()
                }
            }
        }
    }

    private var duration: Double {
        playback.duration > 0 ? playback.duration : max(0, model.durationSeconds)
    }

    private func transport(_ player: AVPlayer) -> some View {
        let playLabel = documentText(playback.isPlaying ? "Pause" : "Play")
        let muteLabel = documentText(playback.isMuted ? "Unmute" : "Mute")
        return VStack(spacing: 7) {
            HStack(spacing: 8) {
                Text(MediaPlayerViewModel.formatTimestamp(scrubbingTime ?? playback.currentTime))
                slider(player)
                Text(MediaPlayerViewModel.formatTimestamp(duration))
            }
            .font(.caption.monospacedDigit())
            .foregroundStyle(Color(viewerHex: theme.tokens.fgSecondary))

            HStack(spacing: 8) {
                Button(playLabel, systemImage: playback.isPlaying ? "pause.fill" : "play.fill") {
                    playback.togglePlayback(player)
                }
                .buttonStyle(.borderedProminent)
                .labelStyle(.iconOnly)
                .help(playLabel)

                Spacer(minLength: 2)

                Button(muteLabel, systemImage: playback.isMuted ? "speaker.slash" : "speaker.wave.2") {
                    playback.toggleMute(player)
                }
                .labelStyle(.iconOnly)
                .help(muteLabel)

                Menu {
                    Picker(documentText("Playback speed"), selection: speedBinding(player)) {
                        ForEach([Float(1), 1.25, 1.5, 2], id: \.self) { rate in
                            Text(formattedRate(rate)).tag(rate)
                        }
                    }
                } label: {
                    Text(formattedRate(playback.rate))
                        .monospacedDigit()
                        .fixedSize()
                }
                .fixedSize()
                .accessibilityLabel(documentText("Playback speed"))
                .help(documentText("Playback speed"))
            }
        }
    }

    private func speedBinding(_ player: AVPlayer) -> Binding<Float> {
        Binding(get: { playback.rate }, set: { playback.setRate($0, for: player) })
    }

    private func formattedRate(_ rate: Float) -> String {
        rate.formatted(.number.precision(.fractionLength(0...2))) + "×"
    }

    private func slider(_ player: AVPlayer) -> some View {
        let upper = max(1, duration)
        let position = Binding(
            get: { min(scrubbingTime ?? playback.currentTime, upper) },
            set: { value in
                guard playback.player === player else { return }
                if scrubbingTime != nil {
                    scrubbingTime = value
                } else {
                    playback.seek(to: value, in: player)
                }
            }
        )
        return Slider(value: position, in: 0...upper) {
            Text(documentText("Playback position"))
        } onEditingChanged: { isEditing in
            guard playback.player === player else { return }
            if isEditing {
                scrubbingTime = playback.currentTime
            } else if let scrubbingTime {
                playback.seek(to: scrubbingTime, in: player)
                self.scrubbingTime = nil
            }
        }
        .labelsHidden()
        .accessibilityValue(MediaPlayerViewModel.formatTimestamp(position.wrappedValue))
        .disabled(duration <= 0)
    }

    private func inspector(token: UUID) -> some View {
        VStack(spacing: 8) {
            Picker(documentText("Media notes"), selection: $section) {
                Text(documentText("Notes")).tag(Section.notes)
                Text(documentText("Transcript")).tag(Section.transcript)
                if !model.segments.isEmpty {
                    Text(documentText("Chapters")).tag(Section.chapters)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()

            switch section {
            case .notes:
                editor("Notes", prompt: "Add a note…", field: \.notesText, token: token)
            case .transcript:
                editor("Transcript", prompt: "Add a transcript…", field: \.transcriptText, token: token)
            case .chapters:
                chapters
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(Color(viewerHex: theme.tokens.bgSecondary), in: RoundedRectangle(cornerRadius: 10))
    }

    private var chapters: some View {
        let player = playback.player
        return ScrollView {
            LazyVStack(alignment: .leading, spacing: 4) {
                ForEach(model.segments) { segment in
                    Button {
                        guard let player else { return }
                        playback.seek(to: segment.timestampSeconds, in: player)
                    } label: {
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(segment.formattedTimestamp)
                                .font(.callout.monospacedDigit().weight(.semibold))
                                .foregroundStyle(Color(viewerHex: theme.tokens.accent))
                            Text(segment.text)
                                .multilineTextAlignment(.leading)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.vertical, 4)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .disabled(player == nil || playback.playbackFailed)
                }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
    }

    private func editor(
        _ title: String,
        prompt: String,
        field: ReferenceWritableKeyPath<MediaPlayerViewModel, String>,
        token: UUID
    ) -> some View {
        let text = Binding(
            get: { draft.token == token ? model[keyPath: field] : "" },
            set: { value in
                editDraft(token: token) {
                    guard model[keyPath: field] != value else { return false }
                    model[keyPath: field] = value
                    return true
                }
            }
        )
        return DocumentNoteEditor(title: documentText(title), prompt: documentText(prompt), text: text, theme: theme)
    }

    private func editDraft(token: UUID, update: () -> Bool) {
        guard let edited = draft.edit(token: token, source: sourceText, update: {
            update() ? model.serializedContentInline() : nil
        }) else { return }
        sourceText = edited
        synchronizeMedia()
    }

    private func synchronizeMedia() {
        let target = DocumentPreviewTarget(item)
        let source = target.isLocked ? "" : sourceText
        guard isVisible, !draft.matches(item: item, source: source) else { return }
        let selectionChanged = draft.target != target
        let previousURL = model.playbackURL
        if selectionChanged {
            playback.detach()
            download = nil
        }
        draft.load(item: item, source: source)
        model.load(item: item, bridge: bridge, contentOverride: source)
        if selectionChanged || model.playbackURL != previousURL || playback.player == nil {
            scrubbingTime = nil
            playback.replace(with: model.playbackURL)
        }
        if selectionChanged {
            section = model.transcriptText.isEmpty ? .notes : .transcript
        } else if section == .chapters && model.segments.isEmpty {
            section = .transcript
        }
    }

    private func downloadMedia(request: UUID) async {
        let target = DocumentPreviewTarget(item)
        guard draft.target == target, download == request, !Task.isCancelled else { return }
        let previousURL = model.playbackURL
        await model.fetchMediaBlob(item: item, bridge: bridge)
        guard draft.target == target, download == request, !Task.isCancelled else { return }
        if model.playbackURL != previousURL {
            scrubbingTime = nil
            playback.replace(with: model.playbackURL)
        }
        download = nil
    }
}
#endif
