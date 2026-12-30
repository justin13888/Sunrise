import SwiftUI

/// What a view drew, pixel by pixel, for measuring its contrast.
struct Picture {
    private let (width, height): (Int, Int)
    private let bytes: [UInt8]

    /// How many pixels a point is.
    private static let scale: CGFloat = 3

    #if os(iOS)
    /// `window`, or only what is in `part` of it: a whole iPad takes seconds.
    @MainActor
    init?(of window: UIWindow, in part: CGRect? = nil) {
        let format = UIGraphicsImageRendererFormat()
        (format.scale, format.preferredRange) = (Self.scale, .standard)
        let image = UIGraphicsImageRenderer(bounds: part ?? window.bounds, format: format).image { _ in
            window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
        }
        guard let drawn = image.cgImage else { return nil }
        self.init(drawn)
    }
    #else
    /// `view`, in the appearance it is in.
    @MainActor
    init?(of view: NSView) {
        guard let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(view.bounds.width * Self.scale),
            pixelsHigh: Int(view.bounds.height * Self.scale), bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
        )?.retagging(with: .sRGB) else { return nil }
        bitmap.size = view.bounds.size
        view.cacheDisplay(in: view.bounds, to: bitmap)
        guard let drawn = bitmap.cgImage else { return nil }
        self.init(drawn)
    }
    #endif

    private init?(_ drawn: CGImage) {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
        (width, height) = (drawn.width, drawn.height)
        var bytes = [UInt8](repeating: 0, count: drawn.width * drawn.height * 4)
        let isDrawn = bytes.withUnsafeMutableBytes { buffer in
            let context = CGContext(
                data: buffer.baseAddress, width: drawn.width, height: drawn.height, bitsPerComponent: 8,
                bytesPerRow: drawn.width * 4, space: space,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
            context?.draw(drawn, in: CGRect(x: 0, y: 0, width: drawn.width, height: drawn.height))
            return context != nil
        }
        guard isDrawn else { return nil }
        self.bytes = bytes
    }

    /// How far each letter in `frame` stands out from what is around it: the
    /// contrast of its strongest pixel, since its edges are blended. A shape cut
    /// by the frame is a divider or a corner of the row's own background.
    func contrasts(in frame: CGRect) -> [Double] { read(frame).contrasts }

    /// The luminance of most of `frame`: what its letters are drawn on.
    func ground(in frame: CGRect) -> Double? { read(frame).ground }

    private func read(_ frame: CGRect) -> (ground: Double?, contrasts: [Double]) {
        let box = CGRect(
            x: frame.minX * Self.scale, y: frame.minY * Self.scale,
            width: frame.width * Self.scale, height: frame.height * Self.scale
        ).integral.intersection(CGRect(x: 0, y: 0, width: width, height: height))
        let (columns, lines) = (Int(box.width), Int(box.height))
        guard columns > 2, lines > 2 else { return (nil, []) }
        let light = (0 ..< columns * lines).map { index in
            luminance(x: Int(box.minX) + index % columns, y: Int(box.minY) + index / columns)
        }
        let common = Dictionary(grouping: light, by: { $0 }).max { $0.value.count < $1.value.count }
        guard let ground = common?.key else { return (nil, []) }
        let ratios = light.map { (max($0, ground) + 0.05) / (min($0, ground) + 0.05) }

        var isSeen = ratios.map { $0 < 1.2 }
        var found: [Double] = []
        for start in ratios.indices where !isSeen[start] {
            var (next, size, strongest, isCut) = ([start], 0, 1.0, false)
            isSeen[start] = true
            while let index = next.popLast() {
                let (x, y) = (index % columns, index / columns)
                (size, strongest) = (size + 1, max(strongest, ratios[index]))
                guard x > 0, y > 0, x < columns - 1, y < lines - 1 else {
                    isCut = true
                    continue
                }
                for near in [index - 1, index + 1, index - columns, index + columns] where !isSeen[near] {
                    isSeen[near] = true
                    next.append(near)
                }
            }
            if !isCut, size > 30 { found.append(strongest) }
        }
        return (ground, found)
    }

    /// How far what is drawn at one point stands out from what is at another.
    func contrast(at point: CGPoint, with other: CGPoint) -> Double {
        let light = [point, other].map { luminance(x: Int($0.x * Self.scale), y: Int($0.y * Self.scale)) }
        return ((light.max() ?? 0) + 0.05) / ((light.min() ?? 0) + 0.05)
    }

    private func luminance(x: Int, y: Int) -> Double {
        let at = (y * width + x) * 4
        return Self.luminance((0 ..< 3).map { Double(bytes[at + $0]) / 255 })
    }

    /// WCAG's relative luminance of an sRGB colour.
    static func luminance(_ colour: [Double]) -> Double {
        let parts = colour.map { value -> Double in
            return value <= 0.04045 ? value / 12.92 : pow((value + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2]
    }
}
