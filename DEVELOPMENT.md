# UseMemo development guide

This document is for contributors building or modifying UseMemo. The main [README](README.md) is intentionally written for people downloading and using the app.

## Stack

- **Desktop shell:** Tauri 2 + Rust
- **Interface:** Next.js 15 static export, React 19, TypeScript, Tailwind CSS 4
- **Local vault:** SQLite with FTS5 search
- **Speech recognition:** transcribe.cpp runtime using Whisper GGML artifacts or Parakeet Unified EN GGUF
- **Assistant/synthesis:** local GGUF model through the native inference sidecar
- **Packaging:** Tauri bundles for macOS, Windows, and Linux

## Requirements

- Node.js **20.9+**; the repo pins pnpm **12.11.2**
- Rust **1.90+** with `rustfmt` and `clippy`
- Tauri platform prerequisites:
  - macOS: Xcode Command Line Tools
  - Windows: WebView2 and the MSVC build tools
  - Linux: WebKitGTK, PulseAudio/PipeWire development libraries, AppImage packaging tools

## Run locally

```bash
pnpm install
pnpm dev          # browser demo at http://localhost:3000
pnpm tauri:dev    # native desktop app
```

The browser demo uses local demo data. Real recording, transcription, model management, vault storage, and export require the Tauri shell.

## Validation

Run the fast checks before opening a pull request:

```bash
pnpm brand:check
pnpm brand:test
pnpm package:test
pnpm airgap:test
pnpm typecheck
pnpm build
pnpm --filter @use-memo/frontend test
pnpm test:rust
cargo clippy --workspace --all-targets -- -D warnings
```

Use `pnpm format:check` for formatting. Some OS-level audio and screen-capture tests are gated because they require real hardware permissions.

## Repository map

```text
brand/                 Brand manifest, icons, themes, generated artifacts
crates/                Rust audio/DSP and inference bridge crates
docs/                  Architecture, packaging, privacy, acceptance, and platform notes
frontend/src           Next.js interface
frontend/src-tauri     Tauri host, commands, storage, capture, transcription, synthesis
scripts/               Brand generation, packaging, air-gap, and release automation
website/               Static GitHub Pages landing page
```

## Important implementation rules

1. **Do not add cloud inference or telemetry.** The air-gap tests are part of the product contract.
2. **Keep model artifacts verified.** Downloads must declare size and verify SHA-256 when the registry provides a digest.
3. **Preserve dual-channel recording.** Microphone capture must remain independent of system/loopback capture; failure in one channel must not corrupt the other.
4. **Ground assistant output.** Meeting summaries and answers should cite or derive from transcript evidence rather than inventing details.
5. **Regenerate brand outputs intentionally.** Use `pnpm brand:apply` after changing brand assets or `brand.config.json`; `pnpm brand:check` must pass.
6. **Treat platform behavior as real product surface area.** A compile-only backend is not proof of capture; document runtime verification status honestly.

## Release flow

Merges to `main` trigger the release workflow:

1. compute and commit the next patch version,
2. tag the release commit,
3. build macOS, Windows, and Linux packages in the reusable packaging workflow,
4. publish the installers and checksums to GitHub Releases.

The public landing page in `website/` is deployed free through GitHub Pages. The Pages workflow embeds latest-release metadata during deployment, so its download buttons do not need version-number updates. GitHub does not allow the ordinary workflow token to enable Pages for the first time, so either enable **Settings → Pages → Build and deployment → Source → GitHub Actions** once or add a `PAGES_ADMIN_TOKEN` repository secret with a token permitted to administer Pages; when present, the workflow uses it for first-time setup. Later deployments are automatic on `website/` changes, manual dispatch, and release publication.

## Technical documentation

- [Architecture](docs/architecture.md)
- [Offline and privacy policy](docs/offline-policy.md)
- [Packaging and release](docs/packaging.md)
- [Acceptance and verification](docs/acceptance.md)
- [White-label/rebranding](docs/rebranding.md)
- [Mobile audio notes](docs/mobile.md)
- [External blockers](docs/external-blockers.md)

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
