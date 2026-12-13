# AGENTS.md

Instructions for AI agents (Claude Code, Codex and others) working in this repository. `CLAUDE.md` only imports this file: edit here.

## Commands

One codebase for macOS, Windows and Linux: Tauri, logic in Rust (`src-tauri/src`), panel in HTML (`ui/`).

```bash
npm run preflight                                 # what CI checks: tests, then a release build without bundles
cargo test --manifest-path src-tauri/Cargo.toml   # tests; on macOS the file-based account switch is skipped, CI runs it on Linux and Windows
npx @tauri-apps/cli@^2 dev                        # runs the app
npx @tauri-apps/cli@^2 build --bundles app        # builds the macOS app (deb,appimage on Linux, --no-bundle on Windows)
"src-tauri/target/release/bundle/macos/Claude Usage Bar.app/Contents/MacOS/ClaudeUsageBar" --demo   # the real app on sample data
python3 -m http.server -d ui 8765                 # the panel alone with ui/sample.json; add ?options for the gear section
```

Logic stays in Rust: the page only lays out the `view` the app sends.

## Commit messages decide releases

Every merge to main publishes a release when a commit it brings asks for one, so every commit subject follows Conventional Commits and its type is the release decision: `feat!:` major, `feat:` minor, `fix:`/`perf:` patch, anything else no release. PRs merge by rebase (the only method the repo allows), so each commit of the branch lands on main as is: no merge commits, rebase onto main instead. The PR title follows the same format and names the highest type among its commits. A change users do not see is never `feat` or `fix`.

Installed apps update themselves from each release (`latest.json`, signed with the `TAURI_SIGNING_PRIVATE_KEY` secret). A bad `feat` or `fix` merge reaches every user within hours, so it needs the same evidence as any release.

## Pull requests need evidence

Every PR shows how the change works, not only that it compiles:

- **What was run, and its result**: tests, build, and any manual check, one line each.
- **Screenshots of every visible change** (panel, menu, menu bar text, notification), embedded in the PR body.
- **What was not tested**, said plainly, with the reason.

The repository is public, so a screenshot never shows a real account, e-mail or usage:

- The panel comes from `ui/index.html` served locally, which shows `ui/sample.json`; take it at 2x, in dark and light.
- The menu bar or tray comes from the app started with `--demo`, which uses sample data and never touches credentials or the network.
- New UI that neither covers gets sample data in `ui/sample.json` or in the `--demo` model, not a screenshot of the real app.

Save screenshots in `docs/` on the PR branch and embed them with the raw URL at the commit SHA, which keeps working after the branch is deleted. An image the README shows is regenerated in the same PR.
