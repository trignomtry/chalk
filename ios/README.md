# Chalk for iPhone

A native SwiftUI client for the Chalk server in this repository. It follows the web app's
dark palette, type scale and card rhythm, with a quiet briefing for the day, one long
conversation plus side threads, and a small considered feed.

The phone talks to Chalk only while it is on screen. APNs delivers a single alert when
there is something worth saying; there is no background timer or periodic fetch.

## Build

```bash
open ios/Chalk.xcodeproj
```

Choose the **Chalk** scheme, pick your team under **Signing & Capabilities**, and run on an
iPhone (iOS 17+). The bundle id is `app.chalk.ios`; change it in the target settings if you
prefer your own prefix, and use the same value for `APNS_TOPIC` on the server.

To build and put the app on your iPhone in one step (plugged in or paired over Wi-Fi, unlocked,
with Developer Mode on):

```bash
./ios/install.sh                  # Release build, install, launch
./ios/install.sh --debug          # Debug build
./ios/install.sh --device "Trig"  # pick a phone by name, UDID or CoreDevice id
./ios/install.sh --build-only     # build for the device without touching it
```

Signing is automatic with the team in the project; `TEAM_ID=XXXXXXXXXX ./ios/install.sh`
overrides it.

Command-line simulator build:

```bash
xcodebuild -project ios/Chalk.xcodeproj -scheme Chalk \
  -sdk iphonesimulator -configuration Debug build CODE_SIGNING_ALLOWED=NO
```

The app is built with Xcode 16.3. On iOS 26 and newer it uses Liquid Glass where the system
offers it (`glassEffect` / `GlassEffectContainer`); on iOS 17 and 18 the same surfaces fall
back to a dark translucent material.

## Sign in with Vortice

Chalk has no password of its own and the iPhone client asks for no code. Sign in with
your Vortice account:

1. **Sign in with Vortice** opens `<server>/auth/vortice?app=ios` in a secure
   `ASWebAuthenticationSession` sheet.
2. After Vortice approves the sign-in, the server returns a small page that opens the app
   through `chalk://auth?code=…` (a page rather than a bare redirect, because a redirect
   that follows Vortice's consent form is dropped by Chromium-based browsers).
3. The app posts that one-time code to `/api/auth/app/claim` with the device name, stores
   the returned session in the iOS Keychain, and sends `Authorization: Bearer <session>`
   on every request.

The server is always `https://chalk.vortice.app`; the app has no server setting. Debug
builds can be pointed at a local server with `CHALK_DEV_SERVER` (below).

The web app can revoke the session like any other browser session. Signing out in Settings
ends it on the phone.

## Today, Chat and Feed

- **Today** is the home tab. `GET /api/today` provides the greeting, date, summary, status,
  agenda fallback, memory facts and `view.widgets`. Widgets are rendered from the shared row
  DSL (`check`, `bullet`, `agenda`, `stat`, `progress`, `link`, `note`, `heading`, `action`,
  `divider`) as native cards. While Chalk is generating, the agenda stays visible and the
  view polls until the briefing is ready. Pull to refresh, or use Refresh to ask for a fresh
  briefing.
- **Chat** keeps one main conversation and any number of sub-threads. Each thread has its
  own history and its own memory file. Use **New topic** (`POST /api/thread/context`) to
  start a fresh model context without losing the visible story. Replies render Markdown
  plus ordered text/panel segments from `/api/chat`; live replies stream from
  `/api/chat/turn/{id}` and keep running when you switch tabs or threads. Photo attachments
  appear when the selected model can see images.
- **Feed** is a small, considered set of cards from `GET /api/feed`. Topic chips filter the
  cards, external links open in Safari, and cards with an `action` send that prompt in chat.
  There is no infinite scroll. Refresh starts a new feed and polls until it is ready.
- No individual calendar view exists. Calendar events appear in Today and as artifacts in
  the conversation.

## Settings

Settings covers the account and server, reply style, adaptive reply cards, Today and Feed
toggles, up to 12 interests, proactive messages and quiet hours, the private iCal feed,
per-thread memory (`GET`/`POST /api/memory-file`), the model selector
(`GET /api/models`, `POST /api/models/provider`, `POST /api/models/select`), notification
status and push registration. Changes are saved with `PATCH /api/settings`.

The model panel shows the current model, provider, reachability, images support, install
and download progress, and any provider error. Memory and the model selector live inside
Settings, not in separate tabs.

## Push

Add a token-based APNs `.p8` key on the server:

```bash
APNS_KEY_PATH=/absolute/path/AuthKey_ABC123.p8
APNS_KEY_ID=ABC123
APNS_TEAM_ID=YOURTEAMID
APNS_TOPIC=app.chalk.ios
APNS_ENV=sandbox
```

Restart Chalk, then allow notifications when the app asks (or from Settings). The phone
registers through `POST /api/push/register`. Today-ready and proactive notes arrive through
`api.push.apple.com`; nothing else runs in the background.

## Local development

The app accepts two debug-only environment variables when launched from `simctl`:

```bash
SIMCTL_CHILD_CHALK_DEV_SERVER=http://127.0.0.1:8088 \
SIMCTL_CHILD_CHALK_DEV_SESSION=<session> \
xcrun simctl launch booted app.chalk.ios
```

`CHALK_DEV_SESSION` is any valid server session token. Debug builds also accept
`CHALK_START_TAB`, `CHALK_START_THREAD`, `CHALK_SETTINGS_SECTION`, `CHALK_SKIP_NOTIFICATIONS`
and `CHALK_DEV_SEND` for UI testing. These do not exist in release builds.

## Layout

- `Theme.swift` — palette, logo, cards, Liquid Glass/material helpers, button styles.
- `Models.swift` — API models, including the shared row DSL and Today/Feed/thread shapes.
- `APIClient.swift` — session, bearer requests, threads, streaming/polling, Today, Feed,
  Settings, memory, models and push.
- `SignInView.swift` — Vortice sign-in.
- `RootView.swift` — Today/Chat/Feed/Settings tabs, launch and toast state.
- `TodayView.swift` — greeting, status, native widget cards, fallback agenda and skeleton.
- `ChatView.swift` — thread chips, editor sheet, messages, live replies, composer.
- `FeedView.swift` — hero card, topic chips, disabled/empty states.
- `SettingsView.swift` — account, appearance, daily toggles, memory, model and push.
- `Components.swift` — Markdown blocks, row/panel rendering, flow layout, shared states.
