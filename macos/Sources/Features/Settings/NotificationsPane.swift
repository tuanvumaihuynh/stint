import AppKit
import SwiftUI

/// 5-hour usage alerts: on or off, the threshold, and whether macOS delivers them.
struct NotificationsPane: View {
    let core: CoreClient
    // `nil` only where no notifier was set up.
    @Environment(UsageNotifier.self) private var notifier: UsageNotifier?
    @State private var error: String?

    var body: some View {
        let denied = notifier?.permission == .denied
        let enabled = core.overview.alertsEnabled
        Form {
            if denied {
                Section {} header: {
                    DeniedCallout { notifier?.openSystemSettings() }
                        .textCase(nil)
                        .padding(.bottom, 12)
                }
            }
            Section {
                Toggle(isOn: alertsEnabled) {
                    Text("5-hour usage alerts")
                    Text("Send a macOS notification when any account crosses your threshold.")
                }
                .opacity(denied ? 0.5 : 1)
                LabeledContent {
                    HStack(spacing: 6) {
                        TextField("Threshold", value: threshold, format: .number.grouping(.never))
                            .labelsHidden()
                            .textFieldStyle(.roundedBorder)
                            .multilineTextAlignment(.trailing)
                            .monospacedDigit()
                            .frame(width: 48)
                        Text("%").foregroundStyle(.secondary)
                        Stepper("Threshold", value: threshold, in: 50...100, step: 5)
                            .labelsHidden()
                    }
                } label: {
                    Text("Alert when 5-hour usage reaches")
                    Text("One threshold for all accounts (whole percent, 50–100%).")
                }
                .disabled(!enabled)
                .opacity(denied ? 0.5 : 1)
            } header: {
                // Set here too: after the callout's header, the default style is lost.
                Text("Usage Alerts").font(.headline).foregroundStyle(.primary)
            } footer: {
                Text("Notifies at most once per 5-hour reset period for each account. No notification is sent when the window resets.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .disabled(denied)
            if !denied {
                Section("macOS Delivery") {
                    LabeledContent {
                        Button("Notification Settings…") { notifier?.openSystemSettings() }
                    } label: {
                        Text("System notifications")
                        permissionStatus
                    }
                }
            }
        }
        .formStyle(.grouped)
        .onAppear {
            notifier?.refreshPermission()
            if enabled, notifier?.permission == .notRequested {
                notifier?.requestPermission()
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            notifier?.refreshPermission()
        }
        .alert("Couldn't Change the Setting", isPresented: Binding { error != nil } set: { if !$0 { error = nil } }) {
            Button("OK") {}
        } message: {
            Text(error ?? "")
        }
    }

    private var permissionStatus: Text {
        switch notifier?.permission ?? .allowed {
        case .allowed:
            Text(Image(systemName: "checkmark.circle.fill")).foregroundStyle(.green)
                + Text("  Allowed · Managed in System Settings.")
        case .notRequested:
            Text(Image(systemName: "questionmark.circle.fill")).foregroundStyle(.secondary)
                + Text("  Not yet requested")
        case .denied:
            Text(Image(systemName: "xmark.circle.fill")).foregroundStyle(.red)
                + Text("  Off")
        }
    }

    private var alertsEnabled: Binding<Bool> {
        Binding {
            core.overview.alertsEnabled
        } set: { enabled in
            change { try core.setAlertsEnabled(enabled) }
            if enabled, notifier?.permission == .notRequested {
                notifier?.requestPermission()
            }
        }
    }

    private var threshold: Binding<Int> {
        Binding {
            Int(core.overview.alertThreshold)
        } set: { percent in
            change { try core.setAlertThreshold(UInt32(min(max(percent, 50), 100))) }
        }
    }

    private func change(_ action: () throws -> Void) {
        do {
            try action()
        } catch {
            self.error = userMessage(error)
        }
    }
}

/// Says notifications are off for Stint, with the way to turn them on.
private struct DeniedCallout: View {
    let open: () -> Void

    var body: some View {
        // The button sits beside the words when they fit on one line, else below them.
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .center, spacing: 12) {
                icon
                words.fixedSize()
                Spacer(minLength: 12)
                button
            }
            HStack(alignment: .top, spacing: 12) {
                icon
                VStack(alignment: .leading, spacing: 10) {
                    words
                    button
                }
                Spacer(minLength: 0)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 12)
        .frame(maxWidth: .infinity)
        .background(Color.orange.opacity(0.12))
        .overlay {
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(Color.orange.opacity(0.3))
        }
        .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
        .font(.body)
        .foregroundStyle(.primary)
    }

    private var icon: some View {
        Image(systemName: "exclamationmark.triangle.fill")
            .font(.title3)
            .foregroundStyle(.orange)
    }

    private var words: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Notifications are turned off for Stint")
                .font(.body.weight(.semibold))
            Text("Allow notifications in macOS System Settings to receive 5-hour usage alerts.")
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var button: some View {
        Button("Open System Settings…", action: open).fixedSize()
    }
}
