# Chalk for iPhone

The iPhone app is the shared **Tauri 2** client in [`../app`](../app), with the same UI as the
web and Mac apps. It talks to `https://chalk.vortice.app`, signs in with Vortice through the
`chalk://` callback, and registers for APNs notifications.

```bash
./install.sh            # or ../app/build-ios.sh
./install.sh --debug
./install.sh --build-only
```

See [`../app/README.md`](../app/README.md) for build prerequisites (`xcodegen`, Xcode, Rust
iOS targets), signing (`TEAM_ID=…`), local debug servers and architecture.
