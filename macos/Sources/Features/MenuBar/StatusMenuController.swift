import AppKit

/// The status bar item and its native menu, drawn from the core's menu entries.
@MainActor
final class StatusMenuController: NSObject, NSMenuDelegate {
    // Sizes in points.
    private static let statusIconSize: CGFloat = 18
    private static let headerIconSize: CGFloat = 28
    private static let menuWidth: CGFloat = 298
    private static let titleSize: CGFloat = 13
    private static let statusSize: CGFloat = 11.5
    // macOS draws item subtitles at this size.
    private static let subtitleSize: CGFloat = 11
    private static let readingLineHeight: CGFloat = 15
    // The account name's line, which the pin sits beside.
    private static let titleLineHeight: CGFloat = 16
    private static let pinSize: CGFloat = 11
    // A template image keeps its alpha, so the pin reads as secondary text and still turns
    // white on a highlighted row.
    private static let pinAlpha: CGFloat = 0.55
    // The status icon is dimmed while every account is offline.
    private static let offlineAlpha: CGFloat = 0.45

    private let statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
    private let statusMenu = NSMenu()
    private let source: () -> Menu
    private let perform: (Command) -> Void
    private let pin: (Int64) -> Void
    // `nil` in builds that do not update themselves.
    private let updates: Updates?
    // The command of each command item, by its tag.
    private var commands: [Command] = []

    /// `menu` is read every time the menu opens; `perform` runs a chosen command and `pin`
    /// shows a chosen account in the menu bar.
    init(
        menu: @escaping () -> Menu,
        perform: @escaping (Command) -> Void,
        pin: @escaping (Int64) -> Void = { _ in },
        updates: Updates? = nil
    ) {
        source = menu
        self.perform = perform
        self.pin = pin
        self.updates = updates
        super.init()
        if let icon = NSImage(named: AssetNames.statusIcon) {
            icon.size = NSSize(width: Self.statusIconSize, height: Self.statusIconSize)
            // Tinted by macOS for light and dark menu bars.
            icon.isTemplate = true
            statusItem.button?.image = icon
            statusItem.button?.imagePosition = .imageLeading
        }
        statusItem.button?.font = .monospacedDigitSystemFont(ofSize: NSFont.menuBarFont(ofSize: 0).pointSize, weight: .regular)
        // Items without an action stay enabled instead of being dimmed.
        statusMenu.autoenablesItems = false
        statusMenu.minimumWidth = Self.menuWidth
        statusMenu.delegate = self
        statusItem.menu = statusMenu
    }

    /// Shows the current menu, also in a menu that is open right now.
    func update() {
        let menu = source()
        statusItem.button?.alphaValue = menu.offline ? Self.offlineAlpha : 1
        // Plain text in the button's own color, so it follows every menu bar appearance.
        statusItem.button?.title = menu.statusText ?? ""
        statusItem.button?.imagePosition = menu.statusText == nil ? .imageOnly : .imageLeading
        rebuild(from: menu)
    }

    // Rebuilt on every open, so relative times like "Updated 2m ago" are current.
    func menuNeedsUpdate(_ menu: NSMenu) {
        rebuild(from: source())
    }

    private func rebuild(from menu: Menu) {
        statusMenu.removeAllItems()
        commands.removeAll()
        for entry in menu.entries {
            statusMenu.addItem(item(for: entry))
            if updates != nil, case .command(.settings, _, _) = entry {
                statusMenu.addItem(updateItem(title: "Check for Updates…", image: nil))
            }
            // An update a scheduled check found sits right under the header.
            if let version = updates?.available, case .header = entry {
                statusMenu.addItem(.separator())
                statusMenu.addItem(updateItem(
                    title: "Update Available: Stint \(version)…",
                    image: NSImage(systemSymbolName: "arrow.down.circle", accessibilityDescription: nil)
                ))
            }
        }
    }

    private func item(for entry: Entry) -> NSMenuItem {
        switch entry {
        case .separator:
            return .separator()
        case .section(let title):
            return .sectionHeader(title: title)
        case .header(let status, let dot):
            let item = passive("Stint")
            item.attributedTitle = Self.headerTitle(status: status, dot: dot)
            if let icon = NSImage(named: AssetNames.menuHeaderIcon) {
                icon.size = NSSize(width: Self.headerIconSize, height: Self.headerIconSize)
                item.image = icon
            }
            return item
        case .account(let id, let name, let plan, let subtitle, let pinned):
            let plain = plan.map { "\(name) · \($0)" } ?? name
            let item = NSMenuItem(title: plain, action: #selector(pinAccount(_:)), keyEquivalent: "")
            item.target = self
            item.representedObject = NSNumber(value: id)
            item.attributedTitle = Self.accountTitle(name: name, plan: plan, readings: subtitle)
            item.onStateImage = Self.pinImage(readingLines: subtitle.split(separator: "\n").count)
            item.state = pinned ? .on : .off
            return item
        case .notice(let title, let subtitle):
            return passive(title, subtitle: subtitle)
        case .command(let command, let subtitle, let enabled):
            // A custom selector: system ones such as `terminate:` get automatic icons.
            let item = NSMenuItem(
                title: commandTitle(command: command),
                action: #selector(runCommand(_:)),
                keyEquivalent: commandKey(command: command)
            )
            item.target = self
            item.tag = commands.count
            commands.append(command)
            item.subtitle = subtitle
            item.isEnabled = enabled
            return item
        }
    }

    private func updateItem(title: String, image: NSImage?) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: #selector(checkForUpdates), keyEquivalent: "")
        item.target = self
        item.image = image
        return item
    }

    @objc private func checkForUpdates() {
        updates?.checkForUpdates()
    }

    @objc private func pinAccount(_ sender: NSMenuItem) {
        // Saved even when already marked: the mark may be the first-account fallback.
        guard let id = sender.representedObject as? NSNumber else { return }
        pin(id.int64Value)
    }

    @objc private func runCommand(_ sender: NSMenuItem) {
        guard commands.indices.contains(sender.tag) else { return }
        perform(commands[sender.tag])
    }

    /// An item with no action. It stays enabled so macOS draws it at full contrast; a click
    /// only closes the menu.
    private func passive(_ title: String, subtitle: String? = nil) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.subtitle = subtitle
        item.isEnabled = true
        return item
    }

    /// "Stint" over "● 6 accounts · 2 need attention".
    private static func headerTitle(status: String, dot: Dot) -> NSAttributedString {
        let title = NSMutableAttributedString()
        let regular = NSFont.systemFont(ofSize: statusSize, weight: .regular)
        title.append(styled("Stint\n", .systemFont(ofSize: titleSize, weight: .semibold), .labelColor))
        title.append(styled("● ", regular, dotColor(dot)))
        title.append(styled(status, regular, .secondaryLabelColor))
        return title
    }

    /// "Personal" in the label color, " · Max 5x" in the secondary one, over the readings
    /// drawn like a subtitle. Unlike a subtitle, a reading line never wraps: the menu widens.
    private static func accountTitle(name: String, plan: String?, readings: String) -> NSAttributedString {
        let font = NSFont.menuFont(ofSize: titleSize)
        let title = NSMutableAttributedString(attributedString: styled(name, font, .labelColor))
        if let plan {
            title.append(styled(" · \(plan)", font, .secondaryLabelColor))
        }
        let lines = NSMutableAttributedString(
            attributedString: styled("\n" + readings, .systemFont(ofSize: subtitleSize), .secondaryLabelColor)
        )
        // The spacing of a native subtitle.
        let spacing = NSMutableParagraphStyle()
        spacing.minimumLineHeight = readingLineHeight
        spacing.maximumLineHeight = readingLineHeight
        lines.addAttributes(
            [.paragraphStyle: spacing],
            range: NSRange(location: 0, length: lines.length)
        )
        title.append(lines)
        return title
    }

    /// A small tilted pin, as tall as the whole row and drawn beside the name: AppKit centers
    /// a state image on the row, which would put it between the name and the readings.
    private static func pinImage(readingLines: Int) -> NSImage? {
        let config = NSImage.SymbolConfiguration(pointSize: pinSize - 2, weight: .regular)
        guard
            let symbol = NSImage(systemSymbolName: "pin.fill", accessibilityDescription: "Pinned")?
                .withSymbolConfiguration(config)
        else { return nil }
        let height = titleLineHeight + CGFloat(max(readingLines, 1)) * readingLineHeight
        let image = NSImage(size: NSSize(width: pinSize, height: height), flipped: true) { _ in
            guard let context = NSGraphicsContext.current?.cgContext else { return false }
            context.translateBy(x: pinSize / 2, y: titleLineHeight / 2)
            // Head up and to the right, like a pushed-in pin.
            context.rotate(by: .pi / 4)
            let size = symbol.size
            symbol.draw(
                in: NSRect(x: -size.width / 2, y: -size.height / 2, width: size.width, height: size.height),
                from: .zero,
                operation: .sourceOver,
                fraction: pinAlpha,
                respectFlipped: true,
                hints: nil
            )
            return true
        }
        image.isTemplate = true
        image.accessibilityDescription = "Pinned"
        return image
    }

    private static func dotColor(_ dot: Dot) -> NSColor {
        switch dot {
        case .healthy:
            // Signal Jade, a shade lighter on dark menus.
            return NSColor(name: nil) { appearance in
                let dark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
                return dark ? srgb(0x00, 0xB8, 0x7C) : srgb(0x00, 0xA8, 0x70)
            }
        case .attention:
            return .systemOrange
        case .idle:
            return .tertiaryLabelColor
        }
    }

    private static func styled(_ text: String, _ font: NSFont, _ color: NSColor) -> NSAttributedString {
        NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: color])
    }

    private static func srgb(_ red: Int, _ green: Int, _ blue: Int) -> NSColor {
        NSColor(srgbRed: CGFloat(red) / 255, green: CGFloat(green) / 255, blue: CGFloat(blue) / 255, alpha: 1)
    }

    #if DEBUG
        /// Opens the menu as a click on the item would. Returns once the menu closes.
        func open() {
            statusItem.button?.performClick(nil)
        }

        /// Closes the menu if it is open.
        func close() {
            statusMenu.cancelTracking()
        }

        /// The button drawn in the menu bar.
        var statusButton: NSStatusBarButton? {
            statusItem.button
        }

        /// Draws the menu in `appearance` instead of the system one.
        func setAppearance(_ appearance: NSAppearance?) {
            statusMenu.appearance = appearance
        }
    #endif
}
