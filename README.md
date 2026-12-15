# Stint

Stint is a macOS menu bar app that tracks subscription usage limits across several Claude, Codex, and Antigravity accounts.

It keeps each login in the macOS Keychain, stores usage history in one local SQLite database, and shows it in a native Swift app built on a Rust core.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/menu-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/menu-light.png">
  <img alt="Stint menu bar menu showing Claude, Codex, and Antigravity account usage" src="assets/menu-light.png" width="380">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/window-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/window-light.png">
  <img alt="Stint Accounts window showing connected accounts and usage limits" src="assets/window-light.png" width="720">
</picture>

## Install

Requires macOS 15 or later (Apple silicon or Intel).

1. Download `Stint-<version>.dmg` from [GitHub Releases](https://github.com/tuanvumaihuynh/stint/releases/latest).
2. Open the disk image and drag **Stint** to **Applications**.

### Opening Stint the first time

Release builds are ad-hoc signed and are not notarized with an Apple Developer ID, so macOS Gatekeeper blocks the first launch. Either:

- Clear the quarantine attribute in Terminal:

  ```sh
  xattr -dr com.apple.quarantine /Applications/Stint.app
  ```

- Or try opening Stint once, then open **System Settings → Privacy & Security** and choose **Open Anyway**.

Later in-app updates downloaded through Sparkle are verified with EdDSA and install without repeating this step.

## Using Stint

The Stint icon appears in the menu bar. Click it to open the menu, or choose **Open Stint** for the window, where you add, sign in again, rename, and remove accounts. Stint shows in the Dock only while the window is open. It refreshes every account when it starts and every five minutes.

How accounts sign in:

- **Claude and Codex:** Stint runs the provider's own sign-in (`claude auth login` or `codex login`) in a private directory, so your normal CLI login is untouched. The CLI must be installed.
- **Antigravity:** Stint runs the [Antigravity CLI](https://antigravity.google/docs/getting-started/) (`agy`) with a private home directory. Sign in to Google in your browser, then paste the code it shows into Stint within a minute. `agy` must be installed.

Stint then saves the login to your Keychain. It renews Claude and Codex logins as they expire; for Antigravity, it reads quota by running `agy usage --json` (or `agy -p /usage` on older `agy` versions) with the saved login in a private home, reads the plan once a day from a session opened with `agy acp`, and `agy` renews the login itself.

Usage history is stored in `~/Library/Application Support/Stint/stint.db`.

## Build from source

Requirements: macOS, Xcode, [rustup](https://rustup.rs) (the pinned toolchain installs on first build), and [just](https://github.com/casey/just).

```sh
just app
```

## Development

Run `just --list` for every task. The ones you will use most:

| Command | What it does |
| --- | --- |
| `just check` | Formatting, clippy, and Rust unit tests. Run it before opening a pull request. |
| `just app-test` | The macOS app's unit tests. |
| `just app-snapshot` | Photographs the menu and the window in every mock scenario, light and dark, into `target/snapshots/`. |
| `just vuln` | Audits dependencies against the RustSec advisory database. |
| `just web` | Serves the landing page locally. |

### Mock accounts and throwaway data

Pass a mock scenario to see the app with made-up accounts: `default`, `refreshing`, `single`, `busy`, `offline`, `empty`, or `antigravity`.

```sh
just app default
```

Set `STINT_DATA_DIR` to run against a throwaway database instead of your real one:

```sh
STINT_DATA_DIR=/tmp/stint-try just app
```

### Accounts from the terminal

Debug builds can add and remove accounts, and print an account's live quota:

```sh
just add-account claude Personal
just usage claude Personal
just remove-account claude Personal
```

### Releases

```sh
just release 0.1.0     # universal, ad-hoc signed Stint-0.1.0.zip and .dmg in target/dist/
just smoke-test 0.1.0  # open the disk image against an older database and check it migrates
just appcast 0.1.0     # sign the zip and write target/dist/appcast.xml
```

The build number is the branch's commit count. Set `STINT_SMOKE_INTEL=1` to also smoke-test the Intel slice under Rosetta; macOS shows a notice about Intel apps afterwards.

Release builds update themselves with [Sparkle](https://sparkle-project.org). They read the appcast attached to the latest GitHub release, and install only archives signed with the EdDSA key whose public half is in `macos/sparkle-public-key.txt`. Debug builds never update.

## Acknowledgements

- [Pitboard](https://github.com/datlechin/pitboard) by datlechin, where the idea for Stint came from.
- [Sparkle](https://sparkle-project.org) for in-app updates.
- [UniFFI](https://github.com/mozilla/uniffi-rs) for the bridge between the Rust core and Swift.

## License

Stint is licensed under the [Apache License 2.0](LICENSE).
