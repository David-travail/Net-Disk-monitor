// Dessine l'icône 1024×1024 de NetDiskMonitor.app (utilisé par creer_app_mac.sh).
// Usage : swift macos/icone.swift sortie.png
import AppKit

let sortie = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icone.png"
let taille: CGFloat = 1024

guard let bitmap = NSBitmapImageRep(
    bitmapDataPlanes: nil, pixelsWide: Int(taille), pixelsHigh: Int(taille),
    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
) else { exit(1) }

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)

// Fond : carré arrondi façon macOS, dégradé bleu nuit → bleu.
let marge: CGFloat = 100
let cadre = NSRect(x: marge, y: marge, width: taille - 2 * marge, height: taille - 2 * marge)
let fond = NSBezierPath(roundedRect: cadre, xRadius: 185, yRadius: 185)
NSGradient(
    starting: NSColor(calibratedRed: 0.09, green: 0.16, blue: 0.32, alpha: 1),
    ending: NSColor(calibratedRed: 0.15, green: 0.45, blue: 0.85, alpha: 1)
)?.draw(in: fond, angle: 90)

// Pictogramme SF Symbols : disque relié au réseau.
let configuration = NSImage.SymbolConfiguration(pointSize: 470, weight: .regular)
    .applying(NSImage.SymbolConfiguration(paletteColors: [.white]))
if let symbole = NSImage(systemSymbolName: "externaldrive.connected.to.line.below",
                         accessibilityDescription: nil)?
    .withSymbolConfiguration(configuration) {
    let s = symbole.size
    symbole.draw(in: NSRect(x: (taille - s.width) / 2, y: (taille - s.height) / 2,
                            width: s.width, height: s.height))
}

NSGraphicsContext.restoreGraphicsState()

guard let png = bitmap.representation(using: .png, properties: [:]) else { exit(1) }
try png.write(to: URL(fileURLWithPath: sortie))
