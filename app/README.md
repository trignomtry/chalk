# Chalk for Mac and iPhone (Tauri 2)

One Tauri 2 application builds both the Mac app and the iPhone app from a single shared
frontend. The UI is the web client itself:
`sync-ui.sh` copies it from `../src` before every build, so **edit `../src`, not the copies here**. On the
phone the sidebar becomes a drawer.

The frontend is plain HTML, CSS and JavaScript with **no framework and no build step**; Tauri
renders it in the operating system's own WKWebView, so the app stays small and light on RAM.

## Layout

```
app/
├── sync-ui.sh               copies the web client from ../src into src/
├── src/                     the copy, plus the app-only files:
│   ├── tauri.js             fetch bridge → Rust, sign-in, pull-to-register APNs, Call Chalk, local helper
│   └── tauri.css            macOS title bar, iPhone safe areas, confirm dialog, call orb
├── src-tauri/
│   ├── src/
│   │   ├── lib.rs           Tauri setup, commands, deep-link events
│   │   ├── api.rs           HTTP client, NDJSON streaming over IPC, strict /api path check
│   │   ├── auth.rs          Vortice app sign-in, claim, owner-only session storage, exports
│   │   ├── native.rs        platform glue (Safari sheet, APNs, share sheet, open URL)
│   │   ├── offline.rs       runs llama-server with a model on this Mac
│   │   ├── voice/           Call Chalk's on-device voice: Whisper hears, Kokoro speaks
│   │   └── local_agent.rs   Build Pro "Set up this Mac" (native-engine helper install, pairing, launchd service)
│   ├── tauri.conf.json      Mac bundle (app.chalk.mac), overlay title bar, background throttling
│   ├── tauri.ios.conf.json  iOS bundle id (app.chalk.ios) and team
│   ├── Info.plist           macOS URL scheme chalkmac, ATS local networking, usage strings
│   ├── Info.ios.plist       iOS URL scheme chalk, portrait/dark, usage strings
│   └── gen/apple/           generated Xcode project + project.yml + Objective-C++ bridge
├── build-mac.sh             universal Chalk.app + zip (with Build Pro helpers)
└── build-ios.sh             signed archive + install/launch on a paired iPhone
```

## Build

Prerequisites: Node 20+ and Rust (rustup), Xcode 16+ for the Apple SDKs, XcodeGen
(`brew install xcodegen`, used to regenerate the iOS project), and CMake (`brew install
cmake`, which `whisper-rs` uses to build whisper.cpp for Call Chalk's voice). For a fresh machine without the
iOS Rust targets, run once:

```bash
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
```

```bash
cd app && npm install        # only needed once for @tauri-apps/cli
./build-mac.sh               # universal release → mac/build/Chalk.app + Chalk-mac-universal.zip
./build-mac.sh --debug       # debug build
./install-mac.sh             # build, quit the running app, and replace /Applications/Chalk.app
open mac/build/Chalk.app
./install-ios.sh             # build, then install + launch on every connected paired iPhone
./install-ios.sh --device "Trig"   # only one phone
./install-ios.sh --no-build        # reinstall the last build
```

The old entry points `./mac/build.sh` and `./ios/install.sh` now forward here. The Mac build
still writes `mac/build/Chalk-mac-universal.zip`, which is what the web download button serves
at `/download/chalk-mac.zip`. Set `CHALK_SKIP_HELPERS=1` for a fast build without the bundled
Chalk Desktop Agent (~25 MB smaller; the native Rust coding engine is compiled into it).

```bash
./build-ios.sh                 # Release build, install and launch on the paired iPhone
./build-ios.sh --debug
./build-ios.sh --device "Trig"
./build-ios.sh --build-only    # compile only; does not touch the phone
TEAM_ID=XXXXXXXXXX ./build-ios.sh
```

The iOS project lives in `src-tauri/gen/apple` (`project.yml` is the source of truth and is
regenerated with `xcodegen` by the build script). Bundle id `app.chalk.ios`, minimum iOS 17,
portrait only, dark appearance.

## How it works

- **Offline-ish transport:** every `/api/*` call from the shared UI is intercepted in
  `tauri.js` and sent through the Rust command `api_request` with `Authorization: Bearer
  <session>` and `X-Chalk-TZ-Offset`. The webview never stores a secret and there is no CORS
  surface. NDJSON streams (`/api/chat/turn/…` and `/api/buildpro/tasks/…/events`) are read by
  Rust and forwarded line by line over a Tauri IPC channel into a `ReadableStream`.
- **Sign-in:** `auth_start` opens `<server>/auth/vortice?app=mac|ios`. On iPhone this uses an
  in-app `ASWebAuthenticationSession`; on Mac it opens the default browser. The server returns
  `chalkmac://auth?code=…` / `chalk://auth?code=…`, which `RunEvent::Opened` (or the native
  session callback) hands to `auth.rs`. The one-time code is claimed at
  `/api/auth/app/claim`, the session is saved to `~/Library/Application Support/Chalk/session`
  (0600) on Mac or the app's private Application Support folder on iPhone, and the UI reloads.
- **Build Pro on Mac:** the release app bundles `Contents/Helpers/chalk-agent` (a universal
  binary with the native Rust coding engine built in; no external engine process or data is
  needed). *Set up this Mac* copies the agent to `~/Library/Application Support/Chalk/Agent`,
  pairs via `/api/buildpro/devices/pair`, allows the chosen folder and enables the launchd
  service, all from Rust with no Terminal. *Add folder…* and *Restart helper* are in the computer
  menu.
- **Push (iPhone):** the Objective-C++ bridge registers the app delegate for APNs and shows
  alerts in the foreground. The hex device token is posted to `/api/push/register` with
  `environment`, `bundleId` and `deviceName`. Notifications still come from the server's
  existing APNs sender.
- **Call Chalk:** a small button in the topbar starts a call. On Mac it opens a
  tiny transparent always-on-top window with the Chalk mark in the top-right of the screen;
  hovering expands the controls (mute, end, speaker, and type-to-talk when voice input is not
  available). On iPhone the call controls appear in-app. Calls use the same chat turn with
  `voice: true` and stream Chalk's reply sentence by sentence into speech. On Apple-silicon
  Macs both directions run on the Mac: Whisper (`whisper-rs`, Metal) transcribes the
  microphone and Kokoro-82M (`loqui-kokoro` on ONNX Runtime) speaks. The models (about
  312 MB) download on the first call and are checked by SHA-256; see
  [docs/CALL_VOICE.md](../docs/CALL_VOICE.md). Intel Macs and iPhone use the WebView's
  speech recognition and system voice, as before.
- **Offline (Mac):** `offline.rs` starts Homebrew's `llama-server` on a random local port with a one-time
  key, using `-ngl 99 --n-cpu-moe 8 -fa on -c 8192 --cache-type-k q4_0 --cache-type-v q4_0`. It starts when
  the connection drops (or when *Use this Mac* is picked from the model button), stops when the
  connection returns, when idle, and on quit. Models are `.gguf` files found in Downloads, or any file
  you choose. Recent messages, memory and calendar are cached in the app for it, and cleared on sign-out.
- **Exports:** `.ics` and account export links are fetched in Rust and saved to Downloads on
  Mac or handed to the iOS share sheet.
- **Dialogs:** WKWebView has no native `confirm()` panel, so confirmations use a small styled
  dialog (`uiConfirm`) matching the rest of the app.

## Memory footprint

The frontend ships as about 600 KB of static text with no React/Vue or runtime dependencies,
and Tauri uses the system WKWebView process (shared WebKit framework) rather than bundling a
browser. The release binary is ~20 MB and the main process has a physical footprint of about
31 MB at idle; the remaining memory belongs to WebKit's system processes. Timers and polling
are suspended when the window is hidden (`backgroundThrottling: "Suspend"`), and the app only
keeps the active thread, and feed in memory.

## Development tips

Debug builds accept the same environment overrides the old native apps had (release builds
compile them out):

```bash
CHALK_DEV_SERVER=http://127.0.0.1:8088 \
CHALK_DEV_SESSION=<session-token> \
CHALK_START_TAB=chat CHALK_START_THREAD=general \
CHALK_SETTINGS_SECTION=memory CHALK_DEV_SEND="hello" \
mac/build/ChalkDebug.app/Contents/MacOS/chalk
```

On a simulator/device, pass them through `SIMCTL_CHILD_CHALK_DEV_SERVER`,
`SIMCTL_CHILD_CHALK_DEV_SESSION`, etc. The server's `X-Chalk-TZ-Offset` header comes from
JavaScript's clock, so timezones work the same as in the web app.

The shared frontend lives in `app/src`. If you change the web client in `src/`, copy the
changed file over (the only deliberate differences are the native hooks in `app.js` and
`buildpro.js`, documented above) and keep `tauri.js` / `tauri.css` in sync.
