<p align="center"><img src="docs/icon.png" width="128" alt="Claude Usage Bar icon"></p>

# Claude Usage Bar

[![CI](https://github.com/LeoFalco/claude-usage-bar/actions/workflows/ci.yml/badge.svg)](https://github.com/LeoFalco/claude-usage-bar/actions/workflows/ci.yml)

A tiny tray app for macOS, Windows and Linux that shows your Claude plan usage, the same numbers as `/usage` in Claude Code. One codebase: [Tauri](https://tauri.app), with the logic in Rust and the panel in HTML.

<p align="center"><img src="docs/codex-usage-dark.png" width="280" alt="Claude and Codex usage in dark mode"> <img src="docs/codex-usage-light.png" width="280" alt="Claude and Codex usage in light mode"></p>

- **macOS**: the menu bar shows `✳︎` followed by the highest session % and the highest weekly %, e.g. `✳︎ 23% · 41%`. A trailing `•` means another saved account is at 90% or more.
- **Windows and Linux**: the tray icon shows the highest %, white below 50%, then yellow, orange and red from 50, 70 and 90%. A `!` means an error; hover for the full text.

<p align="center"><img src="docs/tray-icons.png" width="420" alt="Tray icon states: loading, 12, 55, 78, 95 and error"></p>

Click the icon for the panel (on Linux, choose Open panel from its menu):

- the account being measured, at the top;
- one section per window (session, weekly), with a bar per limit, orange at 70% and red with ⚠︎ at 90%;
- the countdown and the exact date and time each window resets, once per section;
- **pace projection**: if usage keeps the average pace it has had since the window started, whether the limit lasts until reset, and roughly where it ends, or the date and time it runs out. It waits until 5% of the window has passed before guessing, and says so meanwhile;
- refresh every 5 minutes, or right away with ↻, Ctrl+R (⌘R);
- the gear holds the accounts, Open at login and Quit, Ctrl+Q (⌘Q). Esc closes the panel.
- Codex 5-hour and weekly usage limits when the Codex CLI is installed and signed in with ChatGPT.

### Alerts

- **Tray**: when a limit's pace runs out before its reset, `✳︎` turns into `⚠︎` on macOS; the number changes color on Windows and Linux.
- **Notifications**: a system notification when a limit's pace runs out before reset, and another when it passes 90%. Each is sent once per limit window, also across restarts.

### Accounts

If you use more than one Claude account, switch the one Claude Code is logged in with from the gear, under Accounts. Switching is always your click: the app never rotates accounts on its own.

<p align="center"><img src="docs/accounts-menu.png" width="280" alt="Gear section with two saved accounts, the active one checked, Forget asking for confirmation, Add account, Open at login and Quit"></p>

- Every refresh keeps a copy of the active login: in your Keychain on macOS (item `Claude Usage Bar account`, one per e-mail), in the app's data folder elsewhere, readable only by you. To add an account, run `claude`, then `/login` with it.
- Switching swaps Claude Code's credentials (Keychain item `Claude Code-credentials` on macOS, `.credentials.json` elsewhere) and `oauthAccount` in `~/.claude.json`. Restart open Claude Code sessions afterwards; a session still running on the old account can write its login back.
- ✕ next to an account that is not active forgets it: after you confirm, its saved copy is deleted.

Every saved account is monitored, not only the active one. Other accounts starts collapsed to keep the panel compact; open it to see each account's fullest limit and which has the most room. Click an account to see all its limits and switch to it.

<p align="center"><img src="docs/other-accounts.png" width="280" alt="Other accounts: one opened with its limits and a Switch button, one at 91%, one with an expired login"></p>

- An inactive account is read with its saved login. When its access token is about to expire, the app renews it with the same request Claude Code makes and saves the new tokens before anything else can use them; a switch waits for a renewal in progress.
- The active account is never renewed by the app: its login belongs to Claude Code, and renewing it would sign out open sessions.
- "Login expired" means the saved copy can no longer be renewed (Claude Code renewed that account after the last copy was taken, for instance): run `claude`, then `/login` with that account.
- Alerts for other accounts start with the account's e-mail.

## Install

macOS and Linux (x86_64):

```bash
curl -fsSL https://raw.githubusercontent.com/LeoFalco/claude-usage-bar/main/install.sh | bash
```

Windows, from PowerShell:

```powershell
irm https://raw.githubusercontent.com/LeoFalco/claude-usage-bar/main/install.ps1 | iex
```

- **macOS** (11+): installs into `/Applications` and clears the quarantine flag, since the app is not notarized.
- **Windows** (10/11): runs the installer for your user, no admin needed. It uses the WebView2 runtime that ships with Windows. The installer is not code-signed, so the script clears the downloaded-file mark to keep SmartScreen quiet. Windows may hide new tray icons under the `^` overflow: drag it onto the taskbar.
- **Linux**: installs the AppImage as `~/.local/bin/claude-usage-bar`. A `.deb` is also in each release, but only the AppImage updates itself. The tray works on KDE, XFCE, Cinnamon and Waybar; GNOME needs the AppIndicator extension, which Ubuntu ships.

### Updates

The app checks for a new release when it starts and every 6 hours (or now, with ⚙︎ → Check for updates), installs it and restarts once the panel is closed, or right away with Restart now; the panel and a notification then say "Updated to vX". On Windows the installer closes and reopens the app. Updates are signed: the app only installs a package signed with the key whose public half is in `tauri.conf.json`.

On first launch the app turns on Open at login; turn it off in the gear. Manual downloads are in the [latest release](https://github.com/LeoFalco/claude-usage-bar/releases/latest).

Claude usage requires [Claude Code](https://docs.claude.com/en/docs/claude-code) logged in with a Claude subscription (`claude` then `/login`). Codex usage requires the Codex CLI logged in with a ChatGPT account.

## How it works

Claude Code stores its OAuth credentials in your login Keychain on macOS (item `Claude Code-credentials`, with a hash of `CLAUDE_CONFIG_DIR` appended when that is set; read with `/usr/bin/security`) and in `~/.claude/.credentials.json` (or under `CLAUDE_CONFIG_DIR`) on Windows and Linux. The app reads the access token and calls the same endpoint `/usage` uses:

```
GET https://api.anthropic.com/api/oauth/usage
Authorization: Bearer <token>
anthropic-beta: oauth-2025-04-20
```

The token never leaves your machine except in that request to Anthropic, and, for inactive saved accounts only, in the renewal request to `https://platform.claude.com/v1/oauth/token`. The active account's token is never renewed by the app: if it shows "Token expired", run Claude Code once. On HTTP 429 it retries after `Retry-After`.

This endpoint is undocumented and may change; the app reads the `limits` list and falls back to the older `five_hour` and `seven_day` fields.

For Codex, the app starts `codex app-server` locally and reads account limits through `account/rateLimits/read`. Codex keeps and refreshes its own credentials; the app does not copy or store them.

## Build from source

Needs [Rust](https://rustup.rs) and, on Linux, the [Tauri system packages](https://tauri.app/start/prerequisites/#linux).

```bash
cargo test --manifest-path tauri/Cargo.toml       # logic, accounts and tray icon tests
npx @tauri-apps/cli@^2 dev                        # runs the app
npx @tauri-apps/cli@^2 build                      # builds the app for this system
```

- `tauri/src/usage.rs`: decoding, menu bar title, countdown, pace projection and alerts.
- `tauri/src/codex.rs`: Codex App Server and rate-limit decoding.
- `tauri/src/accounts.rs`: saving and switching Claude Code logins.
- `tauri/src/tray_icon.rs`: the number drawn in the Windows and Linux tray icon.
- `tauri/src/main.rs`: tray, panel window, refresh loop, notifications and open at login.
- `ui/`: the panel. Open `ui/index.html` through any local web server to see it with `ui/sample.json`; add `?options` for the gear section, `?options&forget` for the Forget confirmation, `?expand` for an other account opened.

## Releases

CI runs the tests and builds the app on macOS, Windows and Linux on every push to main and every pull request.

Every merge to main releases on its own, versioned by the PR title ([Conventional Commits](https://www.conventionalcommits.org)): `feat!:` or a `BREAKING CHANGE` bumps the major, `feat:` the minor, `fix:` and `perf:` the patch; `docs:`, `chore:`, `ci:`, `test:` and `refactor:` release nothing. A release holds a universal macOS app, Windows x64 and arm64 exes and a Linux AppImage and `.deb`. Pushing a `vX.Y.Z` tag by hand still releases that exact version.

## License

MIT. Not affiliated with Anthropic.
