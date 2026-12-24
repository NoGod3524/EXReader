// SPDX-License-Identifier: MIT
// Native CoreGraphics icon generator run by the macOS CI build host.
import Foundation
import CoreFoundation
import CoreGraphics
import ImageIO
import Darwin

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

func drawIcon(size: Int, path: String) {
    let colorSpace = CGColorSpaceCreateDeviceRGB()
    guard let context = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8,
                                  bytesPerRow: 0, space: colorSpace,
                                  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else {
        fail("Unable to create icon context")
    }
    let s = CGFloat(size)
    context.setFillColor(red: 0.08, green: 0.27, blue: 0.24, alpha: 1.0)
    context.fill(CGRect(x: 0, y: 0, width: s, height: s))
    context.setFillColor(red: 0.09, green: 0.34, blue: 0.30, alpha: 1.0)
    context.fill(CGRect(x: 0, y: 0, width: s, height: s * 0.34))
    context.setFillColor(red: 0.86, green: 0.68, blue: 0.32, alpha: 1.0)
    context.fillEllipse(in: CGRect(x: s * 0.66, y: s * 0.64, width: s * 0.22, height: s * 0.22))
    let page = CGRect(x: s * 0.16, y: s * 0.20, width: s * 0.68, height: s * 0.50)
    context.setFillColor(red: 0.96, green: 0.94, blue: 0.88, alpha: 1.0)
    context.fill(page)
    context.setFillColor(red: 0.08, green: 0.27, blue: 0.24, alpha: 1.0)
    context.fill(CGRect(x: s * 0.485, y: s * 0.20, width: s * 0.03, height: s * 0.50))
    context.setFillColor(red: 0.30, green: 0.27, blue: 0.22, alpha: 0.78)
    for index in 0..<3 {
        let y = s * 0.56 - CGFloat(index) * s * 0.085
        context.fill(CGRect(x: s * 0.22, y: y, width: s * 0.21, height: s * 0.034))
        context.fill(CGRect(x: s * 0.55, y: y, width: s * 0.21, height: s * 0.034))
    }
    guard let image = context.makeImage(),
          let destination = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL,
                                                           "public.png" as CFString, 1, nil) else {
        fail("Unable to create icon image at \(path)")
    }
    CGImageDestinationAddImage(destination, image, nil)
    guard CGImageDestinationFinalize(destination) else {
        fail("Unable to write icon at \(path)")
    }
}

let arguments = CommandLine.arguments
guard arguments.count == 3 else {
    fail("usage: MakeIcons.swift <output-directory> <mac|ios>")
}
let output = arguments[1]
let mode = arguments[2]
let manager = FileManager.default
do {
    try manager.createDirectory(atPath: output, withIntermediateDirectories: true)
    if mode == "mac" {
        let iconset = output + "/AppIcon.iconset"
        try manager.createDirectory(atPath: iconset, withIntermediateDirectories: true)
        let entries: [(String, Int)] = [
            ("icon_16x16.png", 16), ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32), ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128), ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256), ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512), ("icon_512x512@2x.png", 1024)
        ]
        for (name, size) in entries {
            drawIcon(size: size, path: iconset + "/" + name)
        }
    } else if mode == "ios" {
        try manager.createDirectory(atPath: output, withIntermediateDirectories: true)
        drawIcon(size: 1024, path: output + "/AppIcon-1024.png")
    } else {
        fail("unknown icon mode: \(mode)")
    }
} catch {
    fail("icon generation failed: \(error.localizedDescription)")
}
