# Mobile audio

UseMemo's capture, WAV, ASR, and diarization layers are portable Rust. Mobile builds add
a thin native layer for microphone consent and the platform audio session. This page
separates what is implemented from what has actually been compiled and run.

## Status

- **Implemented:** the first-party `crates/memo-mobile-audio` Tauri plugin, a generated
  `Info.ios.plist`, and the recording-dialog consent/session flow.
- **Verified here:** the plugin's Rust wire models and desktop no-op (5 tests), TypeScript
  typecheck, `swiftc -parse` on the Swift source, `plutil -lint` on the plist, `xmllint`
  on the Android manifest, and the full desktop gate. The Android arm64 debug APK was also
  compiled and run on an API 36 emulator: the native microphone prompt, transient-exclusive
  audio focus, capture start, WAV/SQLite finalization, and focus release all completed.
- **Verified here:** `cargo check -p use-memo --target aarch64-linux-android` and
  `scripts/build-android-debug.sh` with the default ASR feature enabled. transcribe.cpp now
  cross-compiles and links into the arm64 Android debug APK, so the old `whisper-rs-sys`
  host-BLAS blocker no longer applies. An x86_64 API 36 emulator run also verified the
  safe-area-aware phone shell, collapsed-by-default assistant sheet, header controls, and
  recording dialog.
- **Not verified here:** iOS native compilation/runtime, a physical Android device, audible
  microphone input (the emulator input was near-silence), Bluetooth/interruption/background
  recording, and on-device LLM summaries/chat in Android or iOS builds. Mobile synthesis
  still needs a native provider architecture; the desktop worker-process design is not portable.

## Recording flow

```text
New recording
  ├─ request_microphone_permission   (native consent; desktop reports granted)
  ├─ configure_audio_session         (iOS AVAudioSession / Android audio focus)
  ├─ create_meeting
  ├─ start_recording                 (existing cpal capture session)
  └─ stop_recording
       └─ deactivate_audio_session   (release session/focus, even on failure)
```

A denied microphone prompt aborts before the meeting row is created, so a refusal cannot
leave an empty take in the vault.

## Platform behavior

### Android

- The plugin manifest declares `RECORD_AUDIO` and `MODIFY_AUDIO_SETTINGS`, and marks the
  microphone feature optional so the app still installs on devices without one.
- Consent uses Tauri's native permission alias (`microphone`); the command maps
  `PermissionState` to `granted` / `denied` / `prompt`.
- The session requests transient-exclusive audio focus so other playback does not bleed
  into the microphone. Focus is advisory: capture still proceeds if the request is denied.
- The Android build is configured for a single `main` WebView via
  `frontend/src-tauri/tauri.android.conf.json`. The desktop `main` + `hud` list created a
  second WebView on Android and broke native IPC callback delivery.
- Android app UIDs have no passwd/HOME entry, so startup seeds `XDG_DATA_HOME` and
  `XDG_CACHE_HOME` from Tauri's app directories before storage initializes.
- Android capture is microphone-only. System-audio loopback and automatic screenshots
  return typed not-implemented errors; the take continues without them.
- The phone shell uses `viewport-fit=cover` plus safe-area padding so Android edge-to-edge
  status bars do not cover the header. Desktop window drag regions are disabled on mobile
  because Android and iOS do not use window dragging.
- `deactivate_audio_session` abandons the focus request.

### iOS

- `Info.ios.plist` is generated from the brand manifest with
  `NSMicrophoneUsageDescription` and `UIBackgroundModes: audio`, so the prompt has the
  required purpose string and a take can continue while the screen is locked.
- Consent uses `AVAudioApplication.requestRecordPermission` on iOS 17+ and
  `AVAudioSession.requestRecordPermission` on earlier versions.
- The session uses the `.playAndRecord` category with `.allowBluetooth` and
  `.defaultToSpeaker`, activates it before capture, and releases it with
  `.notifyOthersOnDeactivation` afterward.
- Requires deployment target iOS 15 or newer.

### Desktop

The plugin is a no-op: the capture backend prompts directly, and no session needs to be
activated. The same commands keep the UI platform-neutral.

## Building the native projects

Generated projects live under `frontend/src-tauri/gen/` and are gitignored; rerun the
relevant `init` after changing the brand or plugin. Both commands use the Tauri CLI already
installed in `frontend/`.

### Android

Prerequisites: JDK 17, Android SDK platform/build-tools, an NDK (r29 or newer is current),
and the Rust Android targets. Set `JAVA_HOME`, `ANDROID_HOME`, and `NDK_HOME`.

```bash
pnpm android:check
pnpm android:apk
```

The scripts select the newest installed NDK, install the Rust target when needed, export the
matching Android clang/linker, and pass the correct `ANDROID_ABI` plus CMake toolchain to
transcribe.cpp. Android has pthread support inside libc rather than a separate `libpthread.so`,
so the environment script supplies a small linker-script shim for transcribe.cpp's generic
Unix link manifest. It also links `libc++abi` explicitly because the Android Rust link line uses
`libc++_static` without the ABI archive, leaving C++ exception typeinfo undefined at runtime.
The APK script patches Tauri's generated Gradle files to prefer the Google-hosted Maven Central
mirror because the plugin portal redirect can rate limit fresh CI and development machines.
The scripts default to `aarch64-linux-android`; pass `armv7-linux-androideabi` or `x86_64-linux-android` for another ABI. For manual control, source
`scripts/android-env.sh <rust-target>` before invoking Tauri.

`tauri android init` installs the Rust targets unless `--skip-targets-install` is passed.
Install to a device or emulator with:

```bash
pnpm --filter @use-memo/frontend tauri android dev
```

The checked runtime used an arm64 target:

```bash
pnpm --filter @use-memo/frontend tauri android build --debug --apk --target aarch64 --ci
adb install -r frontend/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk
```

The earlier emulator APK was built with NDK 29.0.14206865 and SDK platform 36, but without
ASR because `whisper-rs-sys` selected a host BLAS library during cross-compilation. The ASR
runtime has since moved to transcribe.cpp. With the checked-in scripts, the default arm64
Android cargo check and debug APK build now compile and link transcribe.cpp successfully; no
local Cargo wrapper or feature override is needed.

### iOS

Prerequisites: full Xcode (not only Command Line Tools), an iOS SDK, and a development
team for signing.

```bash
pnpm --filter @use-memo/frontend tauri ios init
pnpm --filter @use-memo/frontend tauri ios build --debug
```

The generated Xcode project merges `frontend/src-tauri/Info.ios.plist`.

## Verification

```bash
cargo test -p memo-mobile-audio
pnpm typecheck
pnpm format:check
xcrun swiftc -parse crates/memo-mobile-audio/ios/Sources/MobileAudioPlugin.swift
plutil -lint frontend/src-tauri/Info.ios.plist
xmllint --noout crates/memo-mobile-audio/android/src/main/AndroidManifest.xml
```

Current evidence:

```text
cargo test -p memo-mobile-audio   5 passed; 0 failed
xcrun swiftc -parse ...           ok
plutil -lint Info.ios.plist       OK
xmllint AndroidManifest.xml       OK
Android arm64 debug APK           built; installed on API 36 arm64-v8a
native permission prompt          WHILE USING THE APP -> RECORD_AUDIO granted
audio focus                       GAIN_TRANSIENT_EXCLUSIVE request -> abandon
capture/finalize                  16 kHz mono WAV; completed SQLite meeting
automatic screenshot              typed not-implemented error; take continued
emulator signal                   99.53% zero samples; peak 8 LSB (near-silence)
```

The emulator run proves the native permission, session, capture, and finalization
plumbing, not audible capture quality. The WAV header was valid (RIFF/WAVE, PCM, mono,
16 kHz, 16-bit) but the input was near-silent.

## Remaining blockers

- **iOS:** the native plugin has not been compiled or run; the host environment is not set
  up with a usable iPhoneOS SDK and signing team.
- **Android:** a physical device with audible microphone input is still required; the
  emulator run was near-silent. Bluetooth routing, interruptions, and background recording
  are also unverified. End-to-end ASR inside the APK still needs a device or emulator run.
- **Mobile AI:** Android and iOS do not yet have a portable summary/chat runtime. System
  model providers and mobile-safe third-party model packaging remain the next implementation
  milestone.
- **Runtime behavior:** audio-session interruption/resumption, Bluetooth routing, and
  background recording still need a device acceptance pass.

See [acceptance.md](./acceptance.md#m813--mobile-permissions-and-audio-sessions) and
[external-blockers.md](./external-blockers.md#mobile-capture).
