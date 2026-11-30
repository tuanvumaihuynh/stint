import XCTest

@testable import Stint

/// Calls through the generated bindings into the Rust core, so CI covers the link.
final class MenuTests: XCTestCase {
    func testEveryMockScenarioHasAMenu() throws {
        let scenarios = mockScenarios()
        XCTAssertEqual(scenarios.first, "default")
        for scenario in scenarios {
            XCTAssertNotNil(mockMenu(scenario: scenario), scenario)
        }
    }

    func testDefaultMenuStartsWithTheHeader() throws {
        let menu = try XCTUnwrap(mockMenu(scenario: "default"))
        XCTAssertEqual(menu.entries.first, .header(status: "7 accounts · 2 need attention", dot: .attention))
        XCTAssertFalse(menu.offline)
        XCTAssertEqual(menu.statusText, "77%")
    }

    func testFirstAccountIsPinnedByDefault() throws {
        let menu = try XCTUnwrap(mockMenu(scenario: "default"))
        let pinned = menu.entries.compactMap { entry -> String? in
            if case let .account(_, name, _, _, pinned) = entry, pinned { return name }
            return nil
        }
        XCTAssertEqual(pinned, ["Personal"])
    }

    func testReorderingMovesTheMenuAndThePin() throws {
        let stint = try Stint(mock: "default", listener: QuietListener())
        let ids = stint.overview().accounts.map(\.id).reversed()
        try stint.setOrder(providers: [.codex], accounts: Array(ids))

        let overview = stint.overview()
        XCTAssertEqual(overview.providers, [.codex, .claude, .antigravity])
        let codex = overview.accounts.filter { $0.provider == .codex }.map(\.id)
        XCTAssertEqual(codex, ids.filter(codex.contains))
        XCTAssertEqual(overview.pinnedAccount, codex.first)
        let inMenu = stint.menu().entries.compactMap { entry -> Int64? in
            if case let .account(id, _, _, _, _) = entry { return id }
            return nil
        }
        XCTAssertEqual(inMenu, overview.accounts.map(\.id))
    }

    func testCommandsHaveTitlesAndKeys() {
        XCTAssertEqual(commandTitle(command: .openStint), "Open Stint")
        XCTAssertEqual(commandKey(command: .quit), "q")
    }
}

private final class QuietListener: Listener, @unchecked Sendable {
    func changed() {}
}
