import AVKit
import SwiftUI
import TypicaCore

public struct AVMediaPlayerView: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    #if !os(macOS)
    @State private var viewModel: MediaPlayerViewModel
    @State private var player: AVPlayer?
    @State private var timeObserverToken: Any?
    @State private var draftSyncCoordinator = ViewerDraftSyncCoordinator()

    #endif

    public init(
        item: WorkspaceItem,
        sourceText: Binding<String>,
        bridge: TypicaWorkspaceBridge?,
        theme: WorkspaceTheme
    ) {
        self.item = item
        self._sourceText = sourceText
        self.bridge = bridge
        self.theme = theme
        #if !os(macOS)
        self._viewModel = State(initialValue: MediaPlayerViewModel(kind: item.kind))
        #endif
    }

    public var body: some View {
        #if os(macOS)
        MacAVMediaPlayer(item: item, sourceText: $sourceText, bridge: bridge, theme: theme)
        #else
        legacyBody
        #endif
    }

    #if !os(macOS)
    private var legacyBody: some View {
        VStack(spacing: 0) {
            toolbarBar
            Divider()
            HSplitOrStack {
                playerPane
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                Divider()
                transcriptPane
                    .frame(minWidth: 260, idealWidth: 320, maxWidth: 400, maxHeight: .infinity)
            }
        }
        .background(Color(viewerHex: theme.tokens.bgPrimary))
        .onAppear {
            loadMedia()
        }
        .onDisappear {
            detachPlayer()
        }
        .onChange(of: item.id) { _, _ in
            loadMedia()
        }
        .onChange(of: sourceText) { _, newValue in
            guard draftSyncCoordinator.shouldReloadForSourceTextChange(newValue) else {
                return
            }
            reloadFromExternalSourceText()
        }
        .task(id: "\(item.id):\(item.blobSha256 ?? "")") {
            await viewModel.loadPosterThumbnail(item: item, bridge: bridge)
        }
    }

    private var toolbarBar: some View {
        HStack(spacing: 10) {
            Label(
                item.kind == .audio ? "Audio Player" : "Video Player",
                systemImage: item.kind == .audio ? "waveform" : "play.rectangle"
            )
            .font(.headline)

            if viewModel.isUsingLocalCache {
                Text("Cached Blob")
                    .font(.caption)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(Color(viewerHex: theme.tokens.bgElevated))
                    .clipShape(Capsule())
            }

            Spacer()

            Text(
                "\(MediaPlayerViewModel.formatTimestamp(viewModel.currentTimeSeconds)) / \(MediaPlayerViewModel.formatTimestamp(viewModel.durationSeconds))"
            )
            .font(.caption.monospaced())
            .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))

            Button("Insert Timestamp") {
                viewModel.insertTimestampAtCurrentTime()
                syncDraft()
            }
            .buttonStyle(.bordered)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(Color(viewerHex: theme.tokens.bgSecondary))
    }

    @ViewBuilder
    private var playerPane: some View {
        if let player {
            VStack(spacing: 12) {
                if item.kind == .audio && hasPosterVisual {
                    posterVisualView
                        .frame(maxHeight: 200)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                }

                ZStack {
                    VideoPlayer(player: player)
                    if item.kind == .video && !viewModel.isPlaying && viewModel.currentTimeSeconds == 0 && hasPosterVisual {
                        posterVisualView
                            .allowsHitTesting(false)
                    }
                }
                .frame(minHeight: item.kind == .audio ? 140 : 280, maxHeight: .infinity)
                .clipShape(RoundedRectangle(cornerRadius: 8))

                HStack(spacing: 12) {
                    Button {
                        if viewModel.isPlaying {
                            player.pause()
                            viewModel.isPlaying = false
                        } else {
                            player.play()
                            player.rate = viewModel.playbackRate
                            viewModel.isPlaying = true
                        }
                    } label: {
                        Label(viewModel.isPlaying ? "Pause" : "Play", systemImage: viewModel.isPlaying ? "pause.fill" : "play.fill")
                    }
                    .buttonStyle(.borderedProminent)

                    Picker("Speed", selection: $viewModel.playbackRate) {
                        Text("1.0x").tag(Float(1.0))
                        Text("1.25x").tag(Float(1.25))
                        Text("1.5x").tag(Float(1.5))
                        Text("2.0x").tag(Float(2.0))
                    }
                    .frame(maxWidth: 100)
                    .onChange(of: viewModel.playbackRate) { _, newRate in
                        if viewModel.isPlaying {
                            player.rate = newRate
                        }
                    }

                    Spacer()
                }
            }
            .padding(14)
        } else {
            VStack(spacing: 14) {
                if hasPosterVisual {
                    posterVisualView
                        .frame(maxHeight: 280)
                        .clipShape(RoundedRectangle(cornerRadius: 8))
                } else {
                    ContentUnavailableView(
                        item.kind == .audio ? "Audio Stream Unavailable" : "Video Stream Unavailable",
                        systemImage: item.kind == .audio ? "waveform" : "play.rectangle",
                        description: Text("Cache the media blob or attach a streaming URL to play with AVKit.")
                    )
                }

                if let error = viewModel.playbackError {
                    Text(error)
                        .font(.caption)
                        .foregroundStyle(Color(viewerHex: theme.tokens.error))
                }

                if item.blobSha256 != nil, bridge != nil {
                    Button {
                        Task {
                            await viewModel.fetchMediaBlob(item: item, bridge: bridge)
                            if let nextURL = viewModel.playbackURL ?? viewModel.sourceURL {
                                detachPlayer()
                                rebuildPlayer(for: nextURL)
                            }
                        }
                    } label: {
                        if viewModel.isFetchingMediaBlob {
                            ProgressView()
                                .controlSize(.small)
                        } else {
                            Label("Download Media", systemImage: "arrow.down.circle")
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(viewModel.isFetchingMediaBlob)
                }
            }
            .padding(14)
        }
    }

    private var hasPosterVisual: Bool {
        if let data = viewModel.posterImageData, PlatformImageDecoder.image(from: data) != nil {
            return true
        }
        return viewModel.posterURL != nil
    }

    @ViewBuilder
    private var posterVisualView: some View {
        if let data = viewModel.posterImageData, let poster = PlatformImageDecoder.image(from: data) {
            poster
                .resizable()
                .aspectRatio(contentMode: .fit)
        } else if let posterURL = viewModel.posterURL {
            AsyncImage(url: posterURL) { phase in
                if case .success(let image) = phase {
                    image
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                }
            }
        }
    }

    private var transcriptPane: some View {
        VStack(alignment: .leading, spacing: 10) {
            if !viewModel.segments.isEmpty {
                Text("Chapters & Timestamps")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))

                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 4) {
                        ForEach(viewModel.segments) { segment in
                            Button {
                                seek(to: segment.timestampSeconds)
                            } label: {
                                HStack(alignment: .top, spacing: 6) {
                                    Text(segment.formattedTimestamp)
                                        .font(.caption.monospaced().weight(.semibold))
                                        .foregroundStyle(Color(viewerHex: theme.tokens.accent))
                                    Text(segment.text)
                                        .font(.caption)
                                        .foregroundStyle(Color(viewerHex: theme.tokens.fgPrimary))
                                        .multilineTextAlignment(.leading)
                                    Spacer()
                                }
                                .padding(.vertical, 3)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .frame(maxHeight: 160)

                Divider()
            }

            Text("Transcript")
                .font(.caption.weight(.semibold))
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
            TextEditor(text: $viewModel.transcriptText)
                .font(.body)
                .frame(minHeight: 140)
                .padding(6)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .onChange(of: viewModel.transcriptText) { _, _ in
                    syncDraft()
                }

            Text("Notes")
                .font(.caption.weight(.semibold))
                .foregroundStyle(Color(viewerHex: theme.tokens.fgMuted))
            TextEditor(text: $viewModel.notesText)
                .font(.body)
                .frame(minHeight: 90)
                .padding(6)
                .background(Color(viewerHex: theme.tokens.bgSecondary))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .onChange(of: viewModel.notesText) { _, _ in
                    syncDraft()
                }
        }
        .padding(14)
        .background(Color(viewerHex: theme.tokens.bgElevated))
    }

    private func loadMedia() {
        draftSyncCoordinator.reset()
        detachPlayer()
        viewModel.load(item: item, bridge: bridge, contentOverride: sourceText)
        draftSyncCoordinator.recordLoadedBaseline(viewModel.serializedContentInline())
        rebuildPlayer(for: viewModel.playbackURL ?? viewModel.sourceURL)
    }

    private func reloadFromExternalSourceText() {
        let previousURL = viewModel.playbackURL ?? viewModel.sourceURL
        let previousDuration = viewModel.durationSeconds
        viewModel.load(item: item, bridge: bridge, contentOverride: sourceText)
        let nextURL = viewModel.playbackURL ?? viewModel.sourceURL
        if nextURL != previousURL || (player == nil && nextURL != nil) {
            detachPlayer()
            rebuildPlayer(for: nextURL)
        } else if player != nil, viewModel.durationSeconds == 0, previousDuration > 0 {
            viewModel.durationSeconds = previousDuration
        }
        draftSyncCoordinator.recordLoadedBaseline(viewModel.serializedContentInline())
    }

    private func rebuildPlayer(for url: URL?) {
        guard let url else {
            return
        }
        let asset = AVURLAsset(url: url)
        let playerItem = AVPlayerItem(asset: asset)
        let avPlayer = AVPlayer(playerItem: playerItem)
        let interval = CMTime(seconds: 0.5, preferredTimescale: 600)
        let vm = viewModel
        timeObserverToken = avPlayer.addPeriodicTimeObserver(forInterval: interval, queue: .main) { time in
            Task { @MainActor in
                vm.currentTimeSeconds = max(0, CMTimeGetSeconds(time))
                if let duration = avPlayer.currentItem?.duration,
                   duration.isNumeric {
                    vm.durationSeconds = max(0, CMTimeGetSeconds(duration))
                }
            }
        }
        player = avPlayer
    }

    private func detachPlayer() {
        if let token = timeObserverToken, let player {
            player.removeTimeObserver(token)
        }
        timeObserverToken = nil
        player?.pause()
        player = nil
        viewModel.isPlaying = false
    }

    private func seek(to seconds: Double) {
        viewModel.seek(toSeconds: seconds)
        let target = CMTime(seconds: seconds, preferredTimescale: 600)
        player?.seek(to: target)
    }

    private func syncDraft() {
        let serialized = viewModel.serializedContentInline()
        draftSyncCoordinator.pushModelDraft(serialized, into: &sourceText)
    }
    #endif
}
