// Renders crates/app/icon/AppIcon.svg for Windows and Linux: a PNG of each
// size, and scrollback.ico holding the sizes Windows asks for.
//
//   swift scripts/render-other-icons.swift crates/app/icon
//
// AppIcon.svg has the wide empty border every Mac icon has. Windows and Linux
// do not expect one, and an icon that has it looks a fifth too small beside
// the others there, so most of it is cut off here.
import AppKit

let arguments = CommandLine.arguments
guard arguments.count == 2, let image = NSImage(contentsOfFile: arguments[1] + "/AppIcon.svg") else {
    FileHandle.standardError.write("usage: render-other-icons.swift <icon folder>\n".data(using: .utf8)!)
    exit(1)
}
let folder = URL(fileURLWithPath: arguments[1])

/// How much of its 1024 the drawing's square takes, and how much of the
/// finished icon it should.
let drawn = 824.0 / 1024.0
let wanted = 0.94

func render(_ pixels: Int) -> NSBitmapImageRep {
    let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    NSGraphicsContext.current?.imageInterpolation = .high
    let side = Double(pixels) * wanted / drawn
    let corner = (Double(pixels) - side) / 2
    image.draw(in: NSRect(x: corner, y: corner, width: side, height: side))
    NSGraphicsContext.restoreGraphicsState()
    return bitmap
}

func png(_ bitmap: NSBitmapImageRep) -> Data { bitmap.representation(using: .png, properties: [:])! }

func little<T: FixedWidthInteger>(_ value: T) -> Data { withUnsafeBytes(of: value.littleEndian) { Data($0) } }

/// A picture as an .ico holds its smaller ones: a header, the pixels from the
/// bottom row up, then a mask that is all clear, as the pixels carry their
/// own transparency.
func bmp(_ bitmap: NSBitmapImageRep) -> Data {
    let side = bitmap.pixelsWide
    var data = little(UInt32(40)) + little(Int32(side)) + little(Int32(side * 2))
    data += little(UInt16(1)) + little(UInt16(32)) + Data(count: 24)
    for y in (0..<side).reversed() {
        for x in 0..<side {
            let color = bitmap.colorAt(x: x, y: y)!
            for part in [color.blueComponent, color.greenComponent, color.redComponent, color.alphaComponent] {
                data.append(UInt8((part * 255).rounded()))
            }
        }
    }
    return data + Data(count: (side + 31) / 32 * 4 * side)
}

for pixels in [16, 32, 48, 64, 128, 256, 512] {
    try png(render(pixels)).write(to: folder.appendingPathComponent("png/\(pixels).png"))
}

// An .ico is a list of where each picture is, then the pictures: a PNG for
// the largest, and bitmaps for the rest, which older tools expect.
let sizes = [16, 32, 48, 64, 256]
let pictures = sizes.map { $0 == 256 ? png(render($0)) : bmp(render($0)) }
var ico = little(UInt16(0)) + little(UInt16(1)) + little(UInt16(sizes.count))
var offset = 6 + 16 * sizes.count
for (pixels, picture) in zip(sizes, pictures) {
    let side = UInt8(pixels == 256 ? 0 : pixels)
    ico += Data([side, side, 0, 0]) + little(UInt16(1)) + little(UInt16(32))
    ico += little(UInt32(picture.count)) + little(UInt32(offset))
    offset += picture.count
}
pictures.forEach { ico += $0 }
try ico.write(to: folder.appendingPathComponent("scrollback.ico"))
