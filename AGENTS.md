# AGENTS.md

Instructions for AI agents (Claude Code, Codex and others) working in this repository. `CLAUDE.md` only imports this file: edit here.

## Commands

```bash
swift build                     # compile
swift test                      # needs Xcode (XCTest); without it, CI is where the tests run
scripts/bundle.sh               # builds "dist/Claude Usage Bar.app"
.build/debug/ClaudeUsageBar --snapshot docs/screenshot.png   # renders the panel offscreen with sample data
open -n "dist/Claude Usage Bar.app" --args --demo            # runs the real menu bar app on sample data
```

## Pull requests need evidence

Every PR shows how the change works, not only that it compiles:

- **What was run, and its result**: tests, build, and any manual check, one line each.
- **Screenshots of every visible change** (panel, menu, menu bar text, notification), embedded in the PR body.
- **What was not tested**, said plainly, with the reason.

The repository is public, so a screenshot never shows a real account, e-mail or usage:

- The panel comes from `--snapshot`, which renders offscreen with sample data.
- Anything that needs a click (the gear menu, a menu bar state) comes from the app started with `--demo`, which uses sample data and never touches the Keychain.
- New UI that neither covers gets sample data in `Snapshot.swift` or in the `--demo` model, not a screenshot of the real app.

Save screenshots in `docs/` on the PR branch and embed them with the raw URL at the commit SHA, which keeps working after the branch is deleted. An image the README shows is regenerated in the same PR.
