#if os(macOS)
import AVKit
import SwiftUI

@MainActor
@Observable
final class MacMediaPlayback {
    private(set) var player: AVPlayer?
    private(set) var currentTime: Double = 0
    private(set) var duration: Double = 0
    private(set) var isPlaying = false
    private(set) var hasStarted = false
    private(set) var playbackFailed = false
    private(set) var rate: Float = 1
    private(set) var isMuted = false

    private var timeObserver: Any?
    private var observations: [NSKeyValueObservation] = []

    func replace(with url: URL?) {
        detach()
        guard let url else { return }

        let item = AVPlayerItem(asset: AVURLAsset(url: url))
        let nextPlayer = AVPlayer(playerItem: item)
        player = nextPlayer
        timeObserver = nextPlayer.addPeriodicTimeObserver(
            forInterval: CMTime(seconds: 0.25, preferredTimescale: 600),
            queue: .main
        ) { [weak self, weak nextPlayer] time in
            Task { @MainActor in
                guard let nextPlayer else { return }
                self?.updateTime(time.seconds, from: nextPlayer)
            }
        }
        observations = [
            item.observe(\.duration, options: [.initial, .new]) { [weak self, weak nextPlayer] _, _ in
                Task { @MainActor in self?.updateStatus(from: nextPlayer) }
            },
            item.observe(\.status, options: [.initial, .new]) { [weak self, weak nextPlayer] _, _ in
                Task { @MainActor in self?.updateStatus(from: nextPlayer) }
            },
            nextPlayer.observe(\.timeControlStatus, options: [.initial, .new]) { [weak self, weak nextPlayer] _, _ in
                Task { @MainActor in self?.updateStatus(from: nextPlayer) }
            },
        ]
    }

    func detach() {
        let previous = player
        player = nil
        observations.removeAll()
        if let timeObserver {
            previous?.removeTimeObserver(timeObserver)
        }
        timeObserver = nil
        previous?.pause()
        previous?.replaceCurrentItem(with: nil)
        currentTime = 0
        duration = 0
        isPlaying = false
        hasStarted = false
        playbackFailed = false
        rate = 1
        isMuted = false
    }

    func updateTime(_ seconds: Double, from source: AVPlayer) {
        guard player === source, seconds.isFinite else { return }
        currentTime = max(0, seconds)
    }

    private func updateStatus(from source: AVPlayer?) {
        guard let source, player === source, let item = source.currentItem else { return }
        if item.duration.seconds.isFinite {
            duration = max(0, item.duration.seconds)
        }
        isPlaying = source.timeControlStatus != .paused
        hasStarted = hasStarted || isPlaying
        playbackFailed = item.status == .failed
    }

    func togglePlayback(_ source: AVPlayer) {
        guard player === source, !playbackFailed else { return }
        if isPlaying {
            source.pause()
            isPlaying = false
        } else {
            if duration > 0, currentTime >= duration - 0.08 {
                seek(to: 0, in: source)
            }
            source.play()
            isPlaying = true
            hasStarted = true
        }
    }

    func seek(to seconds: Double, in source: AVPlayer) {
        guard player === source, seconds.isFinite else { return }
        var target = max(0, seconds)
        if duration > 0 {
            target = min(target, duration)
        }
        source.seek(to: CMTime(seconds: target, preferredTimescale: 600))
        currentTime = target
    }

    func setRate(_ value: Float, for source: AVPlayer) {
        guard player === source else { return }
        rate = value
        source.defaultRate = value
        if isPlaying {
            source.rate = value
        }
    }

    func toggleMute(_ source: AVPlayer) {
        guard player === source else { return }
        isMuted.toggle()
        source.isMuted = isMuted
    }
}

struct MacVideoSurface: NSViewRepresentable {
    let player: AVPlayer

    func makeNSView(context: Context) -> AVPlayerView {
        let view = AVPlayerView()
        view.controlsStyle = .none
        view.videoGravity = .resizeAspect
        view.player = player
        return view
    }

    func updateNSView(_ view: AVPlayerView, context: Context) {
        if view.player !== player {
            view.player = player
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: AVPlayerView, context: Context) -> CGSize? {
        guard let width = proposal.width, let height = proposal.height else { return nil }
        return CGSize(width: width, height: height)
    }

    static func dismantleNSView(_ view: AVPlayerView, coordinator: ()) {
        view.player = nil
    }
}
#endif
