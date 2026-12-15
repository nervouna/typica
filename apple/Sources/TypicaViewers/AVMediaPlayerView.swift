import AVKit
import SwiftUI
import TypicaCore

public struct AVMediaPlayerView: View {
    let item: WorkspaceItem
    @Binding var sourceText: String
    let bridge: TypicaWorkspaceBridge?
    let theme: WorkspaceTheme

    @State private var viewModel: MediaPlayerViewModel
    @State private var player: AVPlayer?
    @State private var timeObserverToken: Any?
    @State private var isSyncingFromViewModel: Bool = false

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
        self._viewModel = State(initialValue: MediaPlayerViewModel(kind: item.kind))
    }

    public var body: some View {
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
                VideoPlayer(player: player)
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
            ContentUnavailableView(
                item.kind == .audio ? "Audio Stream Unavailable" : "Video Stream Unavailable",
                systemImage: item.kind == .audio ? "waveform" : "play.rectangle",
                description: Text("Cache the media blob or attach a streaming URL to play with AVKit.")
            )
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
        detachPlayer()
        viewModel.load(item: item, bridge: bridge, contentOverride: sourceText)
        guard let url = viewModel.playbackURL ?? viewModel.sourceURL else {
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
        if serialized != sourceText {
            isSyncingFromViewModel = true
            sourceText = serialized
        }
    }
}
