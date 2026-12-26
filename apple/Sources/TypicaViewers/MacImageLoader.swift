#if os(macOS)
import Foundation
import ImageIO
import TypicaCore

struct ImagePreview: Sendable {
    let image: CGImage
    let thumbnail: Bool

    var size: CGSize {
        CGSize(width: image.width, height: image.height)
    }
}

actor MacImageLoader {
    static let shared = MacImageLoader()
    private let byteLimit = 128 * 1024 * 1024

    func decode(_ data: Data, thumbnail: Bool = false) -> ImagePreview? {
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard !Task.isCancelled, !data.isEmpty, data.count <= byteLimit,
              let source = CGImageSourceCreateWithData(data as CFData, options),
              CGImageSourceGetStatus(source) == .statusComplete,
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int,
              width > 0, height > 0, width <= 128_000_000 / height else {
            return nil
        }
        let sizing = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: min(4096, max(width, height))
        ] as CFDictionary
        guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, sizing) else {
            return nil
        }
        return ImagePreview(image: image, thumbnail: thumbnail)
    }

    func preview(sha: String?, bridge: TypicaWorkspaceBridge?, url: URL?) async -> ImagePreview? {
        guard !Task.isCancelled else { return nil }
        if let sha, !sha.isEmpty, let bridge {
            if let data = try? bridge.getCachedBlob(sha256: sha), let image = decode(data) {
                return image
            }
            if !Task.isCancelled, let result = try? await bridge.loadBlobThumbnailAsync(sha256: sha),
               let thumbnail = decode(result.bytes, thumbnail: true) {
                return thumbnail
            }
        }
        guard !Task.isCancelled, let url, let scheme = url.scheme?.lowercased(),
              ["http", "https"].contains(scheme), url.host != nil,
              let (file, response) = try? await URLSession.shared.download(from: url) else {
            return nil
        }
        defer { try? FileManager.default.removeItem(at: file) }
        guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode),
              let size = try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize, size <= byteLimit,
              let bytes = try? Data(contentsOf: file, options: .mappedIfSafe) else {
            return nil
        }
        return decode(bytes)
    }
}
#endif
