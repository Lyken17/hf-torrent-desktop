// Draw the app's vector mark at each macOS icon resolution.
import AppKit

func render(_ pixels: Int) -> Data {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let context = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    let scale = CGFloat(pixels) / 1024
    context.cgContext.scaleBy(x: scale, y: scale)
    let tile = NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 190, yRadius: 190)
    let blue = NSColor(srgbRed: 0.025, green: 0.24, blue: 0.42, alpha: 1)
    let teal = NSColor(srgbRed: 0.03, green: 0.76, blue: 0.66, alpha: 1)
    NSGradient(starting: blue, ending: teal)!.draw(in: tile, angle: 64)
    NSColor.white.withAlphaComponent(0.33).setStroke()
    tile.lineWidth = 6
    tile.stroke()
    func line(_ points: [(Int, Int)], _ width: CGFloat, _ color: NSColor) {
        let path = NSBezierPath()
        path.lineJoinStyle = .round
        path.lineCapStyle = .round
        path.lineWidth = width
        for (i, p) in points.enumerated() {
            let next = NSPoint(x: p.0, y: p.1)
            if i == 0 { path.move(to: next) } else { path.line(to: next) }
        }
        color.setStroke()
        path.stroke()
    }
    let mint = NSColor(srgbRed: 0.58, green: 1, blue: 0.89, alpha: 1)
    line([(270, 500),(270, 345),(512, 223),(754, 345),(754, 500)], 45, mint)
    for xy in [(270, 506),(754, 506),(512, 236)] {
        mint.setFill()
        NSBezierPath(ovalIn: NSRect(x: xy.0-59, y: xy.1-59, width: 118, height: 118)).fill()
    }
    line([(512, 763),(512, 427)], 85, .white)
    line([(387, 530),(512, 405),(637, 530)], 85, .white)
    NSGraphicsContext.restoreGraphicsState()
    return bitmap.representation(using: .png, properties: [:])!
}

for size in [16, 32, 128, 256, 512] {
    for factor in 1...2 {
        let suffix = factor == 2 ? "@2x" : ""
        let url = URL(fileURLWithPath: CommandLine.arguments[1])
            .appendingPathComponent("icon_\(size)x\(size)\(suffix).png")
        try render(size * factor).write(to: url)
    }
}
