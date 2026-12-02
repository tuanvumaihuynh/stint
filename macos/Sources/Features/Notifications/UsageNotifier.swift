import AppKit
import Observation
import UserNotifications

/// Posts 5-hour usage alerts as macOS notifications and tracks whether macOS allows them.
@MainActor
@Observable
final class UsageNotifier: NSObject {
    /// Whether macOS shows Stint's notifications.
    enum Permission {
        case allowed
        case notRequested
        case denied
    }

    private(set) var permission: Permission = .notRequested

    /// Runs when a notification is clicked.
    @ObservationIgnored var onOpen: (() -> Void)?

    // `nil` for previews, which never touch the notification center.
    @ObservationIgnored private let center: UNUserNotificationCenter?

    private static let thread = "usage-alerts"

    private init(center: UNUserNotificationCenter?) {
        self.center = center
        super.init()
    }

    static func start() -> UsageNotifier {
        let notifier = UsageNotifier(center: .current())
        notifier.center?.delegate = notifier
        notifier.refreshPermission()
        return notifier
    }

    /// Rereads the permission, such as when the window becomes active after a visit to System
    /// Settings.
    func refreshPermission() {
        guard let center else { return }
        Task {
            let settings = await center.notificationSettings()
            permission = Self.permission(settings.authorizationStatus)
        }
    }

    /// Asks macOS for permission unless it was already asked.
    func requestPermission() {
        guard let center else { return }
        Task {
            _ = try? await center.requestAuthorization(options: [.alert, .sound])
            let settings = await center.notificationSettings()
            permission = Self.permission(settings.authorizationStatus)
        }
    }

    /// Posts one notification per alert. The first alert asks for permission if it was never
    /// asked, so an empty first launch asks nothing.
    func post(_ alerts: [UsageAlert]) {
        guard let center, !alerts.isEmpty else { return }
        Task {
            if await center.notificationSettings().authorizationStatus == .notDetermined {
                _ = try? await center.requestAuthorization(options: [.alert, .sound])
            }
            permission = Self.permission(await center.notificationSettings().authorizationStatus)
            for alert in alerts {
                let content = UNMutableNotificationContent()
                content.title = alert.title
                content.subtitle = alert.subtitle
                content.body = alert.body
                content.sound = .default
                content.threadIdentifier = Self.thread
                let request = UNNotificationRequest(identifier: alert.identifier, content: content, trigger: nil)
                do {
                    try await center.add(request)
                } catch {
                    NSLog("stint: post a usage alert: %@", error.localizedDescription)
                }
            }
        }
    }

    /// Opens Notifications in System Settings.
    func openSystemSettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension") {
            NSWorkspace.shared.open(url)
        }
    }

    private static func permission(_ status: UNAuthorizationStatus) -> Permission {
        switch status {
        case .notDetermined: .notRequested
        case .denied: .denied
        default: .allowed
        }
    }

    #if DEBUG
        /// A notifier showing `permission`, for snapshots.
        static func preview(_ permission: Permission) -> UsageNotifier {
            let notifier = UsageNotifier(center: nil)
            notifier.permission = permission
            return notifier
        }

        func preview(_ permission: Permission) {
            self.permission = permission
        }
    #endif
}

extension UsageNotifier: UNUserNotificationCenterDelegate {
    // Shows alerts as banners even while Stint's window is in front.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        [.banner, .sound, .list]
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse
    ) async {
        await MainActor.run { onOpen?() }
    }
}
