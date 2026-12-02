<div align="center">
  <img src="brand/assets/icon.svg" width="88" height="88" alt="UseMemo logo" />
  <h1>UseMemo</h1>
  <p><strong>Private meeting notes, transcription, and AI answers on your device.</strong></p>
  <p>
    <a href="https://github.com/itseasy21/UseMemo/releases/latest"><img src="https://img.shields.io/badge/download-latest%20release-35d6d0?style=for-the-badge" alt="Download latest release" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/GPL--3.0-open%20source-8d76ff?style=for-the-badge" alt="GPL-3.0 open source license" /></a>
    <a href="https://github.com/itseasy21/UseMemo/releases/latest"><img src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-desktop-35d6d0?style=for-the-badge" alt="macOS, Windows, and Linux desktop" /></a>
  </p>
  <p><strong><a href="https://github.com/itseasy21/UseMemo/releases/latest">Download UseMemo</a> · <a href="https://usememo.shubham-mathur.me/">Website</a> · <a href="https://github.com/itseasy21/UseMemo/releases">Release notes</a></strong></p>
</div>

---

## Download

Get the newest installer from **[GitHub Releases](https://github.com/itseasy21/UseMemo/releases/latest)**.

| Platform | Recommended download |
| --- | --- |
| macOS Apple silicon | `use-memo_*_macos_arm64.dmg` |
| macOS Intel | `use-memo_*_macos_x86_64.dmg` |
| Windows | `use-memo_*_windows_x86_64.msi` or `.exe` |
| Linux | `use-memo_*_linux_x86_64.AppImage`; `.deb` and `.rpm` are also available |

Every release includes checksums so you can verify the installer before opening it.

## What UseMemo does

- **Records both sides of a meeting**: your microphone plus system/loopback audio where the operating system supports it.
- **Transcribes locally**: choose fast English Parakeet transcription or Whisper for broader language support.
- **Separates speakers**: microphone audio is labeled `You`; remote/system audio is labeled `Them` or separated into speakers when voices are acoustically distinct.
- **Creates useful meeting artifacts**: concise summaries, decisions, action items, notes, and searchable transcripts.
- **Finds meetings by meaning**: optional local embedding models add semantic search while exact keyword search stays available.
- **Answers questions in context**: the assistant uses the meeting transcript and your recent conversation instead of returning isolated summary bullets.
- **Exports what you need**: copy or download the transcript and summary as Markdown or text, and export the original audio.
- **Backs up your vault locally**: create passphrase-encrypted backup archives and restore them after restart.
- **Keeps everything in a local vault**: meetings, transcripts, notes, screenshots, models, and search stay on your machine.

## Private by design

UseMemo has **no account requirement, no telemetry, no analytics, and no cloud inference**. Transcription, search, summaries, and assistant responses run with models installed on your device.

The only intentional internet use is downloading the open model weights you explicitly choose in **AI models**. Meetings and transcripts are not uploaded.

## Get started in four steps

1. **Install UseMemo** for your operating system.
2. Open **AI models** and install one voice-recognition model and one assistant model. Add a semantic search model if you want meaning-based vault search.
3. Start a recording and grant microphone, screen, or system-audio permissions when your OS asks.
4. Stop the recording to generate the transcript, summary, follow-ups, and exportable meeting notes.

> Headphones are recommended when recording calls: system-audio capture does not perform echo cancellation.

## Model guide

### Voice recognition

| Model | Best for | Notes |
| --- | --- | --- |
| **Parakeet Unified EN** | Fast English meetings | Recommended for English-only use; includes punctuation and capitalization. |
| **Whisper Small** | Balanced everyday use | Lightweight local transcription with broader language support. |
| **Whisper Large v3 Turbo** | Difficult audio | Best quality for accents, noise, and multi-speaker meetings; uses more disk and memory. |

### Assistant and summaries

| Model | Best for |
| --- | --- |
| **Qwen 3.5 4B** | Fast, lightweight summaries and chat |
| **Gemma 4 E4B IT** | Higher-quality synthesis when you have more memory |

Models are downloaded once, verified locally, and reused offline.

## Screenshots

<div align="center">
  <img src="website/assets/dashboard-dark.webp" width="48%" alt="UseMemo meetings dashboard" />
  <img src="website/assets/studio-dark.webp" width="48%" alt="UseMemo meeting view with transcript and assistant" />
</div>

## System support

UseMemo is a desktop app for **macOS, Windows, and Linux**. Exact capture permissions vary by platform: macOS may ask for microphone and screen/system-audio access; Linux system-audio capture depends on the active PulseAudio/PipeWire audio server.

## Project links

- **Website:** [usememo.shubham-mathur.me](https://usememo.shubham-mathur.me/)
- **Downloads:** [GitHub Releases](https://github.com/itseasy21/UseMemo/releases/latest)
- **Contributor setup:** [DEVELOPMENT.md](DEVELOPMENT.md)
- **Architecture and technical documentation:** [docs/](docs/)
- **License:** [GPL-3.0-or-later](LICENSE)

## Contributing

Issues, reproducible bug reports, pull requests, design feedback, and platform-testing notes are welcome. See [DEVELOPMENT.md](DEVELOPMENT.md) for the local setup and validation workflow.
