#!/usr/bin/env bash
# Write the Apple apps' asset catalog: the placeholder `AppIcon` and the
# `AccentColor` (#1381).
#
#   tools/app-icon/generate.sh
#
# Output is `apps/apple/Sunrise/Assets.xcassets`, which both app targets
# compile (`Sunrise/` is a source path of each in `apps/apple/project.yml`).
# Everything in the catalog is written here and nowhere else, so the final
# logo replaces the placeholder by changing `draw_glyph`/`draw_background`
# below, or by dropping its own PNGs over the ones this writes, under the same
# names.
#
# **The glyph is drawn, not the SF Symbol.** The app's only "logo" until now is
# the `sunrise` SF Symbol tinted orange, but Apple's SF Symbols licence forbids
# a symbol in an app icon. The placeholder is a sun half-risen over a horizon,
# drawn from Core Graphics paths, on an orange gradient.
#
# **The accent colour is the design system's, not the icon's.** `AccentColor`
# is read from `[surface] accent` in `packages/sunrise-ui-tokens/tokens/color/`
# (light and dark), the same colour the iOS app already tints with
# (`.tint(ThemedColor.accent)`). Only the iOS target sets it as the global
# accent; the Mac keeps the accent colour its user chose. The token contrast
# checks pair `accent` with `accent_text`, not with the white a system control
# may draw on it. Re-run this after changing that token.
#
# Requires macOS with the Xcode command line tools (`xcrun swift`). The PNGs
# are drawn at each pixel size from vectors, not downscaled from one bitmap.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
catalog="$root/apps/apple/Sunrise/Assets.xcassets"
tokens="$root/packages/sunrise-ui-tokens/tokens/color"

# `accent = "#rrggbb"` from one theme file, as `RR GG BB` hex pairs.
accent() {
    local hex
    hex="$(sed -n 's/^accent = "#\([0-9a-fA-F]\{6\}\)"$/\1/p' "$tokens/$1.toml")"
    if [[ ${#hex} -ne 6 ]]; then
        echo "generate.sh: no \`accent = \"#rrggbb\"\` in $tokens/$1.toml" >&2
        exit 1
    fi
    hex="$(printf '%s' "$hex" | tr '[:lower:]' '[:upper:]')"
    printf '%s %s %s' "${hex:0:2}" "${hex:2:2}" "${hex:4:2}"
}

# One `colors` entry; $1 is the appearances line ("" for the default).
color_entry() {
    local appearance="$1" red="$2" green="$3" blue="$4"
    printf '        {\n'
    if [[ -n $appearance ]]; then
        printf '            "appearances": [\n'
        printf '                {\n'
        printf '                    "appearance": "luminosity",\n'
        printf '                    "value": "%s"\n' "$appearance"
        printf '                }\n'
        printf '            ],\n'
    fi
    printf '            "color": {\n'
    printf '                "color-space": "srgb",\n'
    printf '                "components": {\n'
    printf '                    "alpha": "1.000",\n'
    printf '                    "blue": "0x%s",\n' "$blue"
    printf '                    "green": "0x%s",\n' "$green"
    printf '                    "red": "0x%s"\n' "$red"
    printf '                }\n'
    printf '            },\n'
    printf '            "idiom": "universal"\n'
    printf '        }'
}

# Contents.json files are written in the shape Biome formats JSON to (four
# spaces), so the pre-commit hook leaves them as generated.
info='    "info": {
        "author": "xcode",
        "version": 1
    }'

rm -rf "$catalog"
mkdir -p "$catalog/AppIcon.appiconset" "$catalog/AccentColor.colorset"

printf '{\n%s\n}\n' "$info" >"$catalog/Contents.json"

read -r lr lg lb <<<"$(accent light)"
read -r dr dg db <<<"$(accent dark)"
{
    printf '{\n    "colors": [\n'
    color_entry "" "$lr" "$lg" "$lb"
    printf ',\n'
    color_entry "dark" "$dr" "$dg" "$db"
    printf '\n    ],\n%s\n}\n' "$info"
} >"$catalog/AccentColor.colorset/Contents.json"

# macOS takes the ten classic sizes; iOS one 1024 pt image that the system
# scales (Xcode's "single size").
mac_sizes=(16 32 128 256 512)
{
    printf '{\n    "images": [\n'
    for size in "${mac_sizes[@]}"; do
        for scale in 1 2; do
            printf '        {\n'
            printf '            "filename": "mac-%s@%sx.png",\n' "$size" "$scale"
            printf '            "idiom": "mac",\n'
            printf '            "scale": "%sx",\n' "$scale"
            printf '            "size": "%sx%s"\n' "$size" "$size"
            printf '        },\n'
        done
    done
    printf '        {\n'
    printf '            "filename": "ios-1024.png",\n'
    printf '            "idiom": "universal",\n'
    printf '            "platform": "ios",\n'
    printf '            "size": "1024x1024"\n'
    printf '        }\n'
    printf '    ],\n%s\n}\n' "$info"
} >"$catalog/AppIcon.appiconset/Contents.json"

ICON_DIR="$catalog/AppIcon.appiconset" xcrun swift - <<'SWIFT'
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let directory = URL(fileURLWithPath: ProcessInfo.processInfo.environment["ICON_DIR"]!)
let sRGB = CGColorSpace(name: CGColorSpace.sRGB)!

func rgb(_ hex: UInt32) -> CGColor {
    CGColor(
        colorSpace: sRGB,
        components: [
            CGFloat((hex >> 16) & 0xFF) / 255,
            CGFloat((hex >> 8) & 0xFF) / 255,
            CGFloat(hex & 0xFF) / 255,
            1,
        ]
    )!
}

/// The orange gradient, top to bottom, over `rect`.
func drawBackground(_ context: CGContext, in rect: CGRect) {
    let gradient = CGGradient(
        colorsSpace: sRGB,
        colors: [rgb(0xFFB547), rgb(0xF76B1C), rgb(0xE0461A)] as CFArray,
        locations: [0, 0.6, 1]
    )!
    context.drawLinearGradient(
        gradient,
        start: CGPoint(x: rect.midX, y: rect.maxY),
        end: CGPoint(x: rect.midX, y: rect.minY),
        options: []
    )
}

/// The sunrise glyph in a 1024-unit square: a half sun on a horizon, five rays.
func drawGlyph(_ context: CGContext) {
    let white = rgb(0xFFFFFF)
    let center = CGPoint(x: 512, y: 360)
    let stroke: CGFloat = 56

    context.setFillColor(white)
    context.move(to: CGPoint(x: center.x - 190, y: center.y))
    context.addArc(center: center, radius: 190, startAngle: .pi, endAngle: 0, clockwise: true)
    context.closePath()
    context.fillPath()

    context.setStrokeColor(white)
    context.setLineWidth(stroke)
    context.setLineCap(.round)
    context.move(to: CGPoint(x: 212, y: center.y - stroke / 2 - 20))
    context.addLine(to: CGPoint(x: 812, y: center.y - stroke / 2 - 20))
    for degrees in stride(from: 10.0, through: 170.0, by: 40.0) {
        let angle = CGFloat(degrees) * .pi / 180
        context.move(to: CGPoint(x: center.x + 260 * cos(angle), y: center.y + 260 * sin(angle)))
        context.addLine(to: CGPoint(x: center.x + 350 * cos(angle), y: center.y + 350 * sin(angle)))
    }
    context.strokePath()
}

func write(_ name: String, pixels: Int, draw: (CGContext) -> Void, opaque: Bool) {
    let context = CGContext(
        data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
        space: sRGB,
        bitmapInfo: opaque
            ? CGImageAlphaInfo.noneSkipLast.rawValue
            : CGImageAlphaInfo.premultipliedLast.rawValue
    )!
    context.interpolationQuality = .high
    context.setShouldAntialias(true)
    context.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)
    draw(context)
    let url = directory.appendingPathComponent(name)
    let destination = CGImageDestinationCreateWithURL(
        url as CFURL, UTType.png.identifier as CFString, 1, nil
    )!
    CGImageDestinationAddImage(destination, context.makeImage()!, nil)
    guard CGImageDestinationFinalize(destination) else {
        fatalError("could not write \(url.path)")
    }
}

/// macOS: the Big Sur grid's 824-unit rounded square, centred, on transparency.
func macIcon(_ context: CGContext) {
    let tile = CGRect(x: 100, y: 100, width: 824, height: 824)
    context.addPath(CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil))
    context.clip()
    drawBackground(context, in: tile)
    context.translateBy(x: tile.minX, y: tile.minY)
    context.scaleBy(x: tile.width / 1024, y: tile.height / 1024)
    drawGlyph(context)
}

/// iOS: full bleed and opaque; the system applies the mask.
func iosIcon(_ context: CGContext) {
    drawBackground(context, in: CGRect(x: 0, y: 0, width: 1024, height: 1024))
    drawGlyph(context)
}

for size in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        write("mac-\(size)@\(scale)x.png", pixels: size * scale, draw: macIcon, opaque: false)
    }
}
write("ios-1024.png", pixels: 1024, draw: iosIcon, opaque: true)
SWIFT

echo "wrote $catalog"
