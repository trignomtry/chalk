# Computer control (Mac, AppleScript)

While talking to Chalk (in chat or on a Call Chalk call) the model can use the
`use_computer` tool to do something on the person's Mac: open or switch apps, open a web
address, play or pause media, type or click in the front app, change a setting, or create a
note or reminder.

```
chat model ──use_computer {script, reason}──▶ Chalk server
                                                │ static guard (no shell, size limits)
                                                │ safety reviewer (separate small model call)
                                                ▼
                                     queue for this person only
                                                │  GET /api/computer/poll   (Chalk for Mac, session)
                                                ▼
                                   Chalk for Mac: /usr/bin/osascript -   (no shell, 15 s timeout)
                                                │  POST /api/computer/result
                                                ▼
                                   tool result back to the model
```

## Safety reviewer

Every script is reviewed before it is queued. The reviewer is a separate non-streaming model
call on the `safety` route in `data/routing.json` (`chalk-safety` alias), using the server model
(or the route's model, not the person's local chat model), run with thinking off and a 512-token
budget so it answers in a moment. The operator can point that route at a smaller, faster model
per tier without changing the chat model.

The reviewer receives the person's request and the script, and must answer exactly one JSON
object: `{"allow": true|false, "reason": "…"}`. It is told to allow ordinary reversible actions
that clearly match the request and to refuse destructive or irreversible actions, shell or
Terminal commands, software installs, account/password/Keychain/security/network changes,
secrets or private data, sending messages/posts/payments unless plainly requested, unrelated
or obfuscated scripts, and anything it is unsure about.

The review **fails closed**: a model error, timeout (15 s), usage limit, or reply that is not
clear JSON refuses the script. A deterministic guard also rejects empty or overlong scripts
and `do shell script`, `run script` and `load script` before the reviewer is even called.
Only live chats can use it; background heartbeat/follow-up runs never get the tool.

## Bridge endpoints

Both need the signed-in person's session (the same session the Mac app already has). Each
person has their own queue; another account can never see or answer it.

- `GET /api/computer/poll` → `{ commands: [{ id, script }], serverNow }`. The Mac app polls
  about every 600 ms; polling is also its presence heartbeat. Commands are delivered at most
  once (a script may type or open something, so replaying it is worse than timing out).
- `POST /api/computer/result` `{ id, ok, stdout, stderr }` → `{ ok: true, delivered: bool }`.
  Results for a timed-out command are ignored.

The `use_computer` tool waits up to 22 seconds for the result. If Chalk for Mac has not polled
in the last 8 seconds, the tool says the Mac isn't reachable instead of queuing work.

## Chalk for Mac side

`app/src-tauri/src/computer.rs` runs a Rust background poller (so it keeps working when the
web view is in the background behind another app). It executes the exact reviewed script with
`/usr/bin/osascript -` over stdin — never through a shell — with `kill_on_drop` and a 15-second
timeout, caps output at 4000 characters, and posts the result. macOS asks the person to allow
Automation for each app the script controls the first time.

The Mac executes AppleScript through the signed-in Chalk for Mac app, so the tool only succeeds
while that app is open and polling (for example during a Call Chalk call on the Mac). iPhone and
web clients can ask Chalk to use a connected Mac, but they never execute scripts themselves.
