import Foundation

/// Chalk for Mac always talks to the permanent server. There is no setting for it: the
/// address is not editable anywhere in the app. (Debug builds can still be pointed at a local
/// server with the `CHALK_DEV_SERVER` environment variable; that is compiled out of release.)
enum ServerConfiguration {
    static let defaultURL = URL(string: "https://chalk.vortice.app")!

    static func displayString(for url: URL) -> String {
        var value = url.absoluteString
        if value.hasSuffix("/") {
            value.removeLast()
        }
        return value
    }

    /// Earlier builds let you save a custom server in UserDefaults. Drop it so a stale value
    /// can never be picked up again.
    static func purgeLegacyOverride() {
        UserDefaults.standard.removeObject(forKey: "ChalkServerURL")
    }
}
