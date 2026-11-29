#if DEBUG
    import AppKit

    /// Photographs the status menu with every mock scenario, in light and dark mode, for
    /// design review: `Stint --snapshot <dir>` (debug builds only).
    ///
    /// The menu is opened for real and its window captured while it is open. An app may
    /// capture its own windows without the Screen Recording permission.
    @MainActor
    final class MenuSnapshotter: NSObject, NSApplicationDelegate {
        // Waits that let the status item appear and an opened menu finish drawing.
        private static let startupDelay: TimeInterval = 0.5
        private static let drawDelay: TimeInterval = 0.4
        // Menus sit at the pop-up menu window level.
        private static let menuWindowLayer = 101

        private let directory: URL
        private var current: Menu?
        private var controller: StatusMenuController?
        private let updates = Updates.preview(available: nil, lastChecked: .now)

        /// The output directory when the app was started with `--snapshot <dir>`.
        static func requestedDirectory() -> URL? {
            let arguments = CommandLine.arguments
            guard let flag = arguments.firstIndex(of: "--snapshot"), flag + 1 < arguments.count else {
                return nil
            }
            return URL(fileURLWithPath: arguments[flag + 1], isDirectory: true)
        }

        init(directory: URL) {
            self.directory = directory
        }

        func applicationDidFinishLaunching(_ notification: Notification) {
            controller = StatusMenuController(menu: { [weak self] in
                self?.current ?? Menu(entries: [], offline: false, statusText: nil)
            }, perform: { _ in }, updates: updates)
            Timer.scheduledTimer(withTimeInterval: Self.startupDelay, repeats: false) { _ in
                MainActor.assumeIsolated {
                    do {
                        try self.photographAll()
                        exit(0)
                    } catch {
                        FileHandle.standardError.write(Data("stint: snapshot: \(error)\n".utf8))
                        exit(1)
                    }
                }
            }
        }

        private func photographAll() throws {
            guard let controller else { return }
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            for (name, mode) in [(NSAppearance.Name.aqua, "light"), (.darkAqua, "dark")] {
                let appearance = NSAppearance(named: name)
                NSApp.appearance = appearance
                controller.setAppearance(appearance)
                for scenario in mockScenarios() {
                    current = mockMenu(scenario: scenario)
                    controller.update()
                    let file = directory.appendingPathComponent("menu-\(scenario)-\(mode).png")
                    try photograph(to: file)
                    print("wrote \(file.path)")
                    let item = directory.appendingPathComponent("status-item-\(scenario)-\(mode).png")
                    try Self.captureStatusItem(controller.statusButton, dark: mode == "dark", to: item)
                    print("wrote \(item.path)")
                }
                // A scheduled check found a new version.
                current = mockMenu(scenario: "default")
                updates.preview(available: "0.2.0")
                controller.update()
                let file = directory.appendingPathComponent("menu-update-\(mode).png")
                try photograph(to: file)
                print("wrote \(file.path)")
                updates.preview(available: nil)
            }
        }

        /// Opens the menu, captures it once drawn, and closes it.
        private func photograph(to file: URL) throws {
            guard let controller else { return }
            var outcome: Result<Void, Error>?
            // Common modes let the timer fire while the menu tracks the mouse.
            let timer = Timer(timeInterval: Self.drawDelay, repeats: false) { _ in
                MainActor.assumeIsolated {
                    outcome = Result { try Self.captureMenu(to: file) }
                    controller.close()
                }
            }
            RunLoop.main.add(timer, forMode: .common)
            controller.open()
            guard let outcome else { throw SnapshotError("the menu closed before it was captured") }
            try outcome.get()
        }

        private static func captureMenu(to file: URL) throws {
            guard let window = ownWindow(layer: menuWindowLayer) else { throw SnapshotError("no open menu window") }
            guard let image = createWindowImage(window) else {
                throw SnapshotError("capture the menu window")
            }
            let bitmap = NSBitmapImageRep(cgImage: image)
            guard let png = bitmap.representation(using: .png, properties: [:]) else {
                throw SnapshotError("encode the capture as PNG")
            }
            try png.write(to: file)
        }

        /// The status item as the menu bar draws it: the template icon and the title in the
        /// label color of the appearance, dimmed as the button is, over a plain bar color.
        /// Drawn here because the menu bar's own window cannot be captured.
        private static func captureStatusItem(_ button: NSStatusBarButton?, dark: Bool, to file: URL) throws {
            guard let button, let icon = button.image else { throw SnapshotError("no status item button") }
            let scale: CGFloat = 2
            let height: CGFloat = 24
            let padding: CGFloat = 8
            let gap: CGFloat = 4
            let title = NSAttributedString(string: button.title, attributes: [.font: button.font as Any])
            let titleWidth = button.title.isEmpty ? 0 : gap + ceil(title.size().width)
            let size = NSSize(width: 2 * padding + icon.size.width + titleWidth, height: height)
            guard
                let output = NSBitmapImageRep(
                    bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
                    bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                    colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0
                )
            else { throw SnapshotError("draw the status item") }
            // Points, so the drawing fills the bitmap at 2x.
            output.size = size
            guard let context = NSGraphicsContext(bitmapImageRep: output) else {
                throw SnapshotError("draw the status item")
            }
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = context
            NSAppearance(named: dark ? .darkAqua : .aqua)?.performAsCurrentDrawingAppearance {
                NSColor(white: dark ? 0.13 : 0.93, alpha: 1).setFill()
                NSRect(origin: .zero, size: size).fill()
                let ink = NSColor.labelColor.withAlphaComponent(button.alphaValue)
                let iconRect = NSRect(
                    x: padding, y: (height - icon.size.height) / 2, width: icon.size.width, height: icon.size.height
                )
                // A template image is drawn as a mask in the ink color.
                let tinted = NSImage(size: icon.size, flipped: false) { rect in
                    icon.draw(in: rect)
                    ink.set()
                    rect.fill(using: .sourceIn)
                    return true
                }
                tinted.draw(in: iconRect)
                if !button.title.isEmpty {
                    let inked = NSAttributedString(
                        string: button.title, attributes: [.font: button.font as Any, .foregroundColor: ink]
                    )
                    let textSize = inked.size()
                    inked.draw(at: NSPoint(x: iconRect.maxX + gap, y: (height - textSize.height) / 2))
                }
            }
            NSGraphicsContext.restoreGraphicsState()
            guard let png = output.representation(using: .png, properties: [:]) else {
                throw SnapshotError("encode the status item as PNG")
            }
            try png.write(to: file)
        }

        /// The window number of this process's on-screen window at `layer`.
        private static func ownWindow(layer: Int) -> CGWindowID? {
            let pid = Int(ProcessInfo.processInfo.processIdentifier)
            let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]]
            return windows?.first { info in
                info[kCGWindowOwnerPID as String] as? Int == pid
                    && info[kCGWindowLayer as String] as? Int == layer
            }.flatMap { $0[kCGWindowNumber as String] as? CGWindowID }
        }

        /// `CGWindowListCreateImage`, looked up at run time: Swift marks it unavailable in
        /// favor of ScreenCaptureKit, which needs the Screen Recording permission even for
        /// the app's own windows.
        private static func createWindowImage(_ window: CGWindowID) -> CGImage? {
            typealias CreateImage = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?
            guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else {
                return nil
            }
            let create = unsafeBitCast(symbol, to: CreateImage.self)
            let includingWindow = CGWindowListOption.optionIncludingWindow.rawValue
            let options = CGWindowImageOption([.boundsIgnoreFraming, .bestResolution]).rawValue
            return create(.null, includingWindow, window, options)?.takeRetainedValue()
        }
    }

    private struct SnapshotError: Error, CustomStringConvertible {
        let description: String

        init(_ description: String) {
            self.description = description
        }
    }
#endif
