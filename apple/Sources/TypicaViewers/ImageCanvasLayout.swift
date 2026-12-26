#if os(macOS)
import Foundation

struct ImageCanvasLayout {
    let viewport: CGSize
    let image: CGSize
    let content: CGSize

    init(image size: CGSize, available: CGSize, zoom: CGFloat) {
        let width = max(1, available.width)
        let height = max(1, available.height)
        let reserved = min(138, height * 0.32)
        let aspect = size.width / size.height
        let fitHeight = min(width / aspect, height - reserved)
        let fitWidth = min(width, fitHeight * aspect)
        viewport = CGSize(width: width, height: fitHeight)
        image = CGSize(width: fitWidth * zoom, height: fitHeight * zoom)
        content = CGSize(width: max(width, image.width), height: max(fitHeight, image.height))
    }
}
#endif
