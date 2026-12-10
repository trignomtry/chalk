# Chalk for Mac

Chalk for Mac is a **100% native SwiftUI/AppKit client** for your Chalk server. It contains
no WKWebView, no WebKit, and no embedded browser. Every screen talks to the same documented
`/api/*` endpoints the web app uses, with a bearer session kept in a private file in the app's
Application Support folder (owner-only, so a rebuilt app never triggers a Keychain prompt).

The visual language follows the web app: the same dark palette, New York serif display type,
compact sans body text, 18–24 pt cards, quiet accents, and a native glass fallback in the rail,
top bar and floating composer.

## What is in the app

- **Today** — `GET /api/today` drives the greeting, the human date label, the summary, the
  readiness line, memory/event counts and the generated `view.widgets`. Widgets render in a
  responsive hero/side grid with the complete row vocabulary (`check`, `bullet`, `agenda`,
  `stat`, `progress`, `link`, `note`, `heading`, `action`, `divider`) and the mint/coral/
  lilac/sun accents. While the server is still generating, the calendar fallback and a calm
  “preparing” card appear, and the view polls quietly. Refresh calls
  `POST /api/today/refresh`. Action rows send their prompt in Chat; links open externally.
- **Chat** — the main `general` thread and named sub-threads, each with its own history,
  memory and context. Threads can be created, edited, archived and started fresh with
  `POST /api/thread/context`, which adds a visible topic divider. Replies stream live from
  `GET /api/chat/turn/{id}` as NDJSON and render text, adaptive `panel` cards, tool labels,
  sources, asks, errors and done events. If a stream drops, the app falls back to polling the
  thread and activity endpoints. A reply keeps running if the user switches threads or closes
  the window; the UI reloads history and activity when the thread returns.
- **Composer** — multiline text with Return to send, Shift-Return for a new line, stop button,
  and up to four JPEG/PNG attachments. Images are downscaled to a 1600 px edge and only the
  attach control appears when the selected model reports `vision: true`.
- **Feed** — `GET /api/feed`: current events picked for your interests, with topic chips, a hero
  story, thumbs up/down (`POST /api/feed/items/{id}/vote`, the feed learns from them) and an
  in-app reader. Opening a story calls `GET /api/feed/items/{id}/story`, which returns a
  Chalk-written rundown (TL;DR, sections, why it matters, sources) that the server generates
  once per story and caches; the original article is one small link at the bottom. Refresh uses
  `POST /api/feed/refresh` and polls while the server refreshes. There is deliberately no
  infinite scroll.
- **Bits** — the small tools Chalk builds for you (formerly Apps), with a chalk-piece icon.
- **Build** — Chalk Build Pro, for Chalk Pro accounts only. One page: the computer, what needs
  your OK, and your projects with their latest tasks. *Set up this Mac* installs and starts
  everything it needs from inside the app, and *Add folder…* picks a folder for Chalk to search.
  Messaging Build happens in the **Build** thread in Chat; see `docs/BUILD_PRO.md`.
- **Settings** — one native Settings screen with an inner section rail:
  - account/server and sign out (`POST /api/logout`, then the stored session is removed);
  - reply style and adaptive UI;
  - Today/feed toggles, notification toggle and an interests chip editor (up to 12);
  - proactive toggle and quiet-hour fields, with copy explaining they drive briefing
    generation;
  - calendar direct-write, private iCal URL save/sync (`POST /api/calendar/feed`) and an
    authenticated `.ics` export;
  - per-thread memory (`GET/POST /api/memory-file`), fact/character counts and a plain-text
    editor;
  - model engine/provider switcher, provider model list, install/select, current model,
    vision badge, download progress and errors (`GET /api/models`, `POST /api/models/*`);
  - push status and registered devices from `/api/push/status`, plus account information.
  - Settings save with `PATCH /api/settings` using only the supported fields, then reload
    bootstrap data.

## Sign-in and server

The server is always **https://chalk.vortice.app**; there is no server setting in the app.
Debug builds can be pointed at a local server with `CHALK_DEV_SERVER` (below).

Sign-in is native:

1. The app opens `<server>/auth/vortice?app=mac` in an `ASWebAuthenticationSession`.
2. After Vortice approves, the server returns a small page that opens the registered
   `chalkmac://auth?code=…` link. The sign-in sheet reports it, or, when the default browser
   isn't Safari and the sheet can't see the redirect, macOS opens the link in the app itself
   (`application(_:open:)`); both routes end in `AppStore.handleAuthCallback`.
3. The app sends `POST /api/auth/app/claim` with the code and this Mac's name.
4. The returned bearer session is stored in `~/Library/Application Support/Chalk/session`
   (mode 0600; a session left in the Keychain by an older build is moved over silently, without
   a prompt) and sent as
   `Authorization: Bearer <session>` on every API request.

There is no pairing-code UI and no browser cookie jar. `CFBundleURLTypes` registers
`chalkmac`, and ATS includes `NSAllowsLocalNetworking` plus a localhost exception so a local
development server can use plain HTTP.

## Window and design

The window opens at 1240 × 820, with a 980 × 680 minimum, a hidden transparent title bar,
dark appearance and `setFrameAutosaveName`. Closing the window leaves the app running; the
Dock reopens the same session.

The rail has Today, Chat, Feed and Settings exactly once; there are no separate Calendar or
Browser screens. The top bar carries the Chalk mark, name and a Ready / Thinking / Offline
status. The content uses the web palette (`#0b0c0d`, `#141517`, `#f2f1ed`, mint `#8fcbb4`,
coral `#e9a28b`, lilac `#b4a8e0`, sun `#e7c57e`) and the shipped `ChalkMark.png` from the
bundle.

The rail, top bar and composer use a reusable glass surface. On a Swift 6.2+ compiler with
macOS 26 SDK, the `#if compiler(>=6.2)` + `if #available(macOS 26.0, *)` path creates a real
`NSGlassEffectView`. On this macOS 15 / Swift 6.1 machine the same surface compiles to
`NSVisualEffectView` material with a restrained tint — never a flat solid fill.

## Build

```bash
./mac/build.sh              # universal x86_64 + arm64 release
./mac/build.sh --debug      # one-architecture -DDEBUG build
open mac/build/Chalk.app
```

The release build writes `mac/build/Chalk.app` and
`mac/build/Chalk-mac-universal.zip`, ad-hoc signs the bundle, copies `ChalkMark.png` and the
app icon into `Contents/Resources`, and serves as the archive behind
`/download/chalk-mac.zip`. Xcode 16.3+ command line tools are enough; there is no Xcode
project. The app icon is the shared Liquid Glass document `design/AppIcon.icon` (the original
c, a stick of mint chalk and its dust): `build.sh` compiles it with `actool` into
`Assets.car`, which macOS 26+ draws with live glass, and keeps a pre-rendered `AppIcon.icns`
for older macOS. To redraw that fallback after editing the icon (needs Xcode 26+ for
`ictool`, no Pillow):

```bash
python3 mac/make-icon.py
```

`python3 design/generate_glass_logo.py` regenerates the icon document and every other
Chalk icon and mark, this one included.

### Debug launch against a local server

The debug build accepts environment overrides without touching release auth:

```bash
CHALK_DEV_SERVER=http://127.0.0.1:8088 \
CHALK_DEV_SESSION=<session-token> \
mac/build/ChalkDebug.app/Contents/MacOS/Chalk
```

`CHALK_DEV_SESSION` is used in memory only and is never written to disk. The override
is compiled out entirely in release builds.

## Files

| File | Purpose |
|---|---|
| `Chalk/ChalkApp.swift` | `@main` AppKit entry point, window controller, native menus, debug snapshot helpers |
| `Chalk/RootView.swift` | Session routing, sign-in screen, rail, top bar, main shell |
| `Chalk/TodayView.swift` | Today briefing, widget grid, shared fallback and preparing states |
| `Chalk/ChatView.swift` | Thread bar, message timeline, streaming renderer, composer, thread editor |
| `Chalk/FeedView.swift` | Topic filters, story cards, thumbs, the in-app reader and empty states |
| `Chalk/SettingsView.swift` | Account, chat, Today/feed, proactive, calendar, memory, model and notifications settings |
| `Chalk/Components.swift` | Row DSL, adaptive panel cards, Markdown, image strips, asks and sources |
| `Chalk/AppStore.swift` | Bearer API client, streaming/polling, chat state, settings data, image preparation |
| `Chalk/Models.swift` | Codable API models and formatting helpers |
| `Chalk/Theme.swift` | Palette, type, glass surface, buttons, switches, layouts and the Chalk mark |
| `Chalk/SessionStore.swift` | Owner-only session file, plus the one-time silent Keychain migration |
| `Chalk/BitsGlyph.swift` | The Bits icon (a broken-off piece of chalk) and rail section icons |
| `Chalk/BuildProLocalAgent.swift` | One-click Build Pro setup: bundled helpers, pairing, folder, login service |
| `Chalk/ServerConfiguration.swift` | The fixed server address |
| `Chalk/Info.plist` | Bundle identity, `chalkmac` URL scheme, ATS local networking |
| `build.sh` | Universal release and debug builds; bundles the Build Pro helpers (`--with-helpers`, `CHALK_SKIP_HELPERS=1`) |
| `make-icon.py` | Pre-Liquid-Glass `AppIcon.icns` fallback, rendered from `design/AppIcon.icon` with `ictool` |

## Caveats

- The Mac app is an online client. It has no offline cache: if the server is unreachable it
  shows a native retry screen, and recovers when the server returns.
- Calendar data appears through Today, chat artifacts and Settings; there is no separate
  calendar view. Browser work stays a background server task whose result returns in chat.
- Mac push notifications are not registered by this client. The Notifications section shows
  the server's APNs status and the devices already registered by the iPhone app.
- The Liquid Glass branch requires an Xcode toolchain with Swift 6.2 and the macOS 26 SDK. It
  is compile-time gated; the NSVisualEffectView fallback is the path tested on this machine.
