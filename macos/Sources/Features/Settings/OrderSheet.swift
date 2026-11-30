import AppKit
import SwiftUI

/// Sets the order of providers, and of each provider's accounts, in one outline: drag a
/// provider to move it with its accounts, or an account within its provider. Nothing is
/// saved until OK.
struct OrderSheet: View {
    let save: ([Provider], [Int64]) throws -> Void
    @State private var draft: OrderDraft
    @State private var collapsed = false
    @State private var error: String?
    @Environment(\.dismiss) private var dismiss

    init(overview: Overview, save: @escaping ([Provider], [Int64]) throws -> Void) {
        self.save = save
        _draft = State(initialValue: OrderDraft(overview: overview))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .firstTextBaseline) {
                    Text("Set Account Order").font(.headline)
                    Spacer()
                    if draft.groups.count > 1 {
                        Button(collapsed ? "Expand All" : "Collapse All") { collapsed.toggle() }
                            .buttonStyle(.link)
                    }
                }
                Text("Drag providers to reorder them, or drag accounts within a provider.")
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding([.horizontal, .top], 20)
            OrderOutline(draft: draft, collapsed: $collapsed)
                .frame(height: draft.height)
                .background(.background.secondary, in: .rect(cornerRadius: 10, style: .continuous))
                .overlay {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .strokeBorder(.separator, lineWidth: 0.5)
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
            Divider()
            HStack {
                if let error {
                    Text(error).font(.subheadline).foregroundStyle(.red)
                }
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Button("OK", action: apply)
                    .keyboardShortcut(.defaultAction)
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 12)
        }
        .frame(width: 460)
    }

    private func apply() {
        do {
            try save(draft.groups.map(\.provider), draft.groups.flatMap(\.accounts).map(\.id))
            dismiss()
        } catch {
            self.error = userMessage(error)
        }
    }
}

/// The order being edited: providers with accounts, each with its accounts.
final class OrderDraft {
    final class Group: NSObject {
        let provider: Provider
        var accounts: [AccountRow]

        init(provider: Provider, accounts: [AccountRow]) {
            self.provider = provider
            self.accounts = accounts
        }
    }

    var groups: [Group]

    init(overview: Overview) {
        groups = overview.providers.compactMap { provider in
            let accounts = overview.accounts.filter { $0.provider == provider }
            return accounts.isEmpty ? nil : Group(provider: provider, accounts: accounts)
        }
    }

    static let providerHeight: CGFloat = 32
    static let accountHeight: CGFloat = 28

    /// Tall enough for every row expanded, up to what fits in the window's sheet; past
    /// that the outline scrolls.
    var height: CGFloat {
        let rows = CGFloat(groups.count) * Self.providerHeight
            + CGFloat(groups.reduce(0) { $0 + $1.accounts.count }) * Self.accountHeight
        return min(rows + 12, 310)
    }
}

/// The outline itself. SwiftUI's lists cannot keep a drag inside one level of a
/// hierarchy on macOS 15, so this is an NSOutlineView.
private struct OrderOutline: NSViewRepresentable {
    let draft: OrderDraft
    @Binding var collapsed: Bool

    func makeCoordinator() -> Coordinator {
        Coordinator(draft: draft, collapsed: $collapsed)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let outline = NSOutlineView()
        let column = NSTableColumn(identifier: .init("row"))
        outline.addTableColumn(column)
        outline.outlineTableColumn = column
        outline.headerView = nil
        outline.style = .plain
        outline.backgroundColor = .clear
        outline.selectionHighlightStyle = .none
        outline.focusRingType = .none
        outline.intercellSpacing = NSSize(width: 0, height: 0)
        outline.indentationPerLevel = 22
        outline.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        outline.dataSource = context.coordinator
        outline.delegate = context.coordinator
        outline.registerForDraggedTypes([Coordinator.dragType])
        outline.setDraggingSourceOperationMask(.move, forLocal: true)
        outline.draggingDestinationFeedbackStyle = .regular
        context.coordinator.outline = outline
        outline.reloadData()
        outline.expandItem(nil, expandChildren: true)

        let scroll = NSScrollView()
        scroll.documentView = outline
        scroll.drawsBackground = false
        scroll.borderType = .noBorder
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.contentInsets = NSEdgeInsets(top: 6, left: 0, bottom: 6, right: 0)
        scroll.automaticallyAdjustsContentInsets = false
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.collapsed = $collapsed
        context.coordinator.apply(collapsed: collapsed)
    }

    @MainActor
    final class Coordinator: NSObject, NSOutlineViewDataSource, NSOutlineViewDelegate {
        static let dragType = NSPasteboard.PasteboardType("dev.stint.order-row")

        let draft: OrderDraft
        var collapsed: Binding<Bool>
        weak var outline: NSOutlineView?
        /// What `collapsed` last asked for, so a provider folded by hand is not undone.
        private var applied = false
        private var dragged: AnyObject?
        /// NSOutlineView tells items apart by identity, so each account keeps one object.
        private var accountItems: [Int64: AccountItem] = [:]

        init(draft: OrderDraft, collapsed: Binding<Bool>) {
            self.draft = draft
            self.collapsed = collapsed
        }

        func apply(collapsed: Bool) {
            guard collapsed != applied, let outline else { return }
            applied = collapsed
            for group in draft.groups {
                if collapsed {
                    outline.animator().collapseItem(group)
                } else {
                    outline.animator().expandItem(group)
                }
            }
        }

        // MARK: Rows

        private func item(for row: AccountRow) -> AccountItem {
            if let item = accountItems[row.id] { return item }
            let item = AccountItem(row: row)
            accountItems[row.id] = item
            return item
        }

        func outlineView(_ outlineView: NSOutlineView, numberOfChildrenOfItem item: Any?) -> Int {
            if item == nil { return draft.groups.count }
            return (item as? OrderDraft.Group)?.accounts.count ?? 0
        }

        func outlineView(_ outlineView: NSOutlineView, child index: Int, ofItem item: Any?) -> Any {
            if let group = item as? OrderDraft.Group {
                return self.item(for: group.accounts[index])
            }
            return draft.groups[index]
        }

        func outlineView(_ outlineView: NSOutlineView, isItemExpandable item: Any) -> Bool {
            item is OrderDraft.Group
        }

        func outlineView(_ outlineView: NSOutlineView, heightOfRowByItem item: Any) -> CGFloat {
            item is OrderDraft.Group ? OrderDraft.providerHeight : OrderDraft.accountHeight
        }

        func outlineView(_ outlineView: NSOutlineView, viewFor tableColumn: NSTableColumn?, item: Any) -> NSView? {
            let content: AnyView
            if let group = item as? OrderDraft.Group {
                content = AnyView(ProviderOrderRow(group: group, expanded: outlineView.isItemExpanded(group)))
            } else if let account = item as? AccountItem {
                content = AnyView(AccountOrderRow(account: account.row))
            } else {
                return nil
            }
            let view = NSHostingView(rootView: content.padding(.trailing, 14))
            view.sizingOptions = []
            return view
        }

        func outlineViewItemDidExpand(_ notification: Notification) {
            folded(notification)
        }

        func outlineViewItemDidCollapse(_ notification: Notification) {
            folded(notification)
        }

        /// Shows or hides a provider's account count, and keeps Collapse All in step.
        private func folded(_ notification: Notification) {
            guard let outline, let group = notification.userInfo?["NSObject"] as? OrderDraft.Group else { return }
            outline.reloadItem(group, reloadChildren: false)
            let all = draft.groups.allSatisfy { !outline.isItemExpanded($0) }
            if all != collapsed.wrappedValue {
                applied = all
                collapsed.wrappedValue = all
            }
        }

        // MARK: Dragging

        func outlineView(_ outlineView: NSOutlineView, pasteboardWriterForItem item: Any) -> (any NSPasteboardWriting)? {
            let board = NSPasteboardItem()
            board.setString("", forType: Self.dragType)
            return board
        }

        func outlineView(
            _ outlineView: NSOutlineView,
            draggingSession session: NSDraggingSession,
            willBeginAt screenPoint: NSPoint,
            forItems draggedItems: [Any]
        ) {
            dragged = draggedItems.first as AnyObject?
        }

        func outlineView(
            _ outlineView: NSOutlineView,
            draggingSession session: NSDraggingSession,
            endedAt screenPoint: NSPoint,
            operation: NSDragOperation
        ) {
            dragged = nil
        }

        func outlineView(
            _ outlineView: NSOutlineView,
            validateDrop info: any NSDraggingInfo,
            proposedItem item: Any?,
            proposedChildIndex index: Int
        ) -> NSDragOperation {
            guard let target = target(info, proposedItem: item, index: index, in: outlineView) else { return [] }
            outlineView.setDropItem(target.parent, dropChildIndex: target.index)
            return .move
        }

        func outlineView(
            _ outlineView: NSOutlineView,
            acceptDrop info: any NSDraggingInfo,
            item: Any?,
            childIndex index: Int
        ) -> Bool {
            guard let target = target(info, proposedItem: item, index: index, in: outlineView) else { return false }
            if let group = dragged as? OrderDraft.Group,
               let from = draft.groups.firstIndex(where: { $0 === group }) {
                let to = from < target.index ? target.index - 1 : target.index
                guard from != to else { return false }
                draft.groups.move(fromOffsets: [from], toOffset: target.index)
                outlineView.animator().moveItem(at: from, inParent: nil, to: to, inParent: nil)
                return true
            }
            if let account = dragged as? AccountItem, let group = target.parent as? OrderDraft.Group,
               let from = group.accounts.firstIndex(where: { $0.id == account.row.id }) {
                let to = from < target.index ? target.index - 1 : target.index
                guard from != to else { return false }
                group.accounts.move(fromOffsets: [from], toOffset: target.index)
                outlineView.animator().moveItem(at: from, inParent: group, to: to, inParent: group)
                return true
            }
            return false
        }

        /// Where a drop lands, moved to the dragged row's own level: providers drop
        /// between providers, accounts only between their provider's accounts.
        private func target(
            _ info: any NSDraggingInfo,
            proposedItem item: Any?,
            index: Int,
            in outline: NSOutlineView
        ) -> (parent: Any?, index: Int)? {
            if dragged is OrderDraft.Group {
                if item == nil { return index >= 0 ? (nil, index) : nil }
                // Over a provider or one of its accounts: before or after that provider,
                // whichever half of it the pointer is in.
                guard let over = (item as? OrderDraft.Group) ?? group(of: item),
                      let position = draft.groups.firstIndex(of: over) else { return nil }
                return (nil, position + (below(info, middleOf: over, in: outline) ? 1 : 0))
            }
            if let account = dragged as? AccountItem {
                if let group = item as? OrderDraft.Group, group.provider == account.row.provider {
                    return (group, index >= 0 ? index : 0)
                }
                // Onto an account of the same provider: before or after it.
                guard let over = item as? AccountItem, let group = group(of: over),
                      group.provider == account.row.provider,
                      let position = group.accounts.firstIndex(where: { $0.id == over.row.id }) else { return nil }
                return (group, position + (below(info, middleOf: over, in: outline) ? 1 : 0))
            }
            return nil
        }

        private func group(of item: Any?) -> OrderDraft.Group? {
            guard let account = item as? AccountItem else { return nil }
            return draft.groups.first { $0.provider == account.row.provider }
        }

        /// Whether the pointer is past the middle of a row, or of a provider with its
        /// accounts.
        private func below(_ info: any NSDraggingInfo, middleOf item: Any, in outline: NSOutlineView) -> Bool {
            var rect = outline.rect(ofRow: outline.row(forItem: item))
            if let group = item as? OrderDraft.Group, outline.isItemExpanded(group),
               let last = group.accounts.last.map({ self.item(for: $0) }) {
                rect = rect.union(outline.rect(ofRow: outline.row(forItem: last)))
            }
            return outline.convert(info.draggingLocation, from: nil).y > rect.midY
        }
    }
}

/// An account row as an outline item.
private final class AccountItem: NSObject {
    let row: AccountRow

    init(row: AccountRow) {
        self.row = row
    }
}

/// A provider: its mark and name, how many accounts it hides when folded, and a grip.
private struct ProviderOrderRow: View {
    let group: OrderDraft.Group
    let expanded: Bool

    var body: some View {
        HStack(spacing: 8) {
            ProviderLogo(provider: group.provider, size: 20)
            Text(group.provider.title).fontWeight(.semibold)
            if !expanded {
                Text(group.accounts.count == 1 ? "1 account" : "\(group.accounts.count) accounts")
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 8)
            Grip()
        }
        .frame(maxHeight: .infinity)
    }
}

/// An account: nickname, plan, email, and a grip.
private struct AccountOrderRow: View {
    let account: AccountRow

    var body: some View {
        HStack(spacing: 7) {
            Text(account.name)
            if let plan = account.plan {
                Badge(text: plan)
            }
            Spacer(minLength: 8)
            if let email = account.email {
                Text(email)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Grip()
        }
        .frame(maxHeight: .infinity)
    }
}

private struct Grip: View {
    var body: some View {
        Image(systemName: "line.3.horizontal")
            .foregroundStyle(.tertiary)
            .padding(.leading, 6)
    }
}
