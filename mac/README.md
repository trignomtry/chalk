# Chalk for Mac

The Mac app is the shared **Tauri 2** client in [`../app`](../app). It builds the same UI as the
web and iPhone apps into one universal `Chalk.app` (macOS 13+, Intel + Apple silicon):

```bash
./build-mac.sh          # or ../app/build-mac.sh
open build/Chalk.app
../app/install-mac.sh   # build and replace /Applications/Chalk.app (quits the old app first)
```

The release build also writes `build/Chalk-mac-universal.zip`, which the web app serves at
`/download/chalk-mac.zip`, and bundles the Chalk Desktop Agent (with the native Rust coding engine) for Build Pro's
*Set up this Mac*. See [`../app/README.md`](../app/README.md) for architecture, session storage,
debug environment variables and memory notes.
