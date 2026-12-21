import AppKit

// Inspect the compiled light icon, not the source SVG. Icon Composer can
// fill open paths even if their original SVG explicitly sets fill="none".
let icon = NSBitmapImageRep(data: try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))!
precondition(icon.pixelsWide == 128 && icon.pixelsHigh == 128)
for x in [39, 88] {
    for y in [39, 88] {
        let sample = icon.colorAt(x: x, y: y)!.usingColorSpace(.sRGB)!
        if sample.redComponent < 0.75 || sample.alphaComponent < 0.9 {
            print("Expected white space inside the frame at (\(x), \(y))")
            exit(1)
        }
    }
}
