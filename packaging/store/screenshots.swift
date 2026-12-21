// swift packaging/store/screenshots.swift INPUT_DIR OUTPUT_DIR mac|windows
// Input contains en/ and zh-Hans/ with four 1290x850 GPUI captures each.
import AppKit

let input = URL(fileURLWithPath: CommandLine.arguments[1])
let output = URL(fileURLWithPath: CommandLine.arguments[2])
let mac = CommandLine.arguments[3] == "mac"
let width = mac ? 2560 : 1920, height = mac ? 1600 : 1080
let titles = [
    "en": ["Point out what matters", "Cover private details", "Show each step", "Keep references in sight"],
    "zh-Hans": ["箭头加方框，重点一眼就懂", "分享前，先遮住个人信息", "按顺序标出每一步", "图片、文字和颜色，贴在手边"]
]
for (locale, labels) in titles {
    let dir = output.appendingPathComponent(locale)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    for (i,title) in labels.enumerated() {
        let shot = NSImage(contentsOf: input.appendingPathComponent("\(locale)/\(i+1).png"))!
        precondition(shot.size.width / shot.size.height > 1.5)
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.saveGraphicsState()
        let ctx = NSGraphicsContext(bitmapImageRep: bitmap)!
        NSGraphicsContext.current = ctx
        ctx.imageInterpolation = .high
        let w = CGFloat(width), h = CGFloat(height)
        let bg = NSGradient(starting: NSColor(srgbRed: 0.84, green: 0.97, blue: 0.94, alpha: 1), ending: NSColor(srgbRed: 0.87, green: 0.92, blue: 1, alpha: 1))!
        bg.draw(in: NSRect(x: 0, y: 0, width: w, height: h), angle: 25)
        let attrs: [NSAttributedString.Key:Any] = [.font:NSFont.systemFont(ofSize:h*0.066, weight:.bold), .foregroundColor:NSColor(srgbRed:0.03,green:0.19,blue:0.24,alpha:1)]
        let str = NSAttributedString(string:title,attributes:attrs)
        str.draw(at:NSPoint(x:(w-str.size().width)/2,y:h*0.866))
        let crop = i == 3 ? NSRect(x:0,y:270,width:1290,height:505) : NSRect(x:65,y:84,width:1160,height:688)
        let sw = min(h*0.756*crop.width/crop.height, w*0.91)
        let sh = sw*crop.height/crop.width
        let box = NSRect(x:(w-sw)/2,y:(h*0.848-sh)/2,width:sw,height:sh)
        let mask = NSBezierPath(roundedRect:box,xRadius:h*0.02,yRadius:h*0.02)
        NSGraphicsContext.saveGraphicsState()
        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.22)
        shadow.shadowOffset = NSSize(width:0,height:-h*0.011)
        shadow.shadowBlurRadius = h*0.022
        shadow.set()
        mask.fill()
        NSGraphicsContext.restoreGraphicsState()
        mask.addClip()
        shot.draw(in:box,from:crop,operation:.copy,fraction:1)
        NSGraphicsContext.restoreGraphicsState()
        try bitmap.representation(using:.png,properties:[:])!.write(to:dir.appendingPathComponent("0\(i+1).png"))
    }
}
