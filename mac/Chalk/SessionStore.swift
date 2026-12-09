import Foundation
import LocalAuthentication
import Security

/// The bearer session is the only credential the Mac app keeps.
///
/// It lives in a private file in Application Support (`~/Library/Application Support/Chalk/session`,
/// owner-only, excluded from backups) rather than the login Keychain. A Keychain item is bound to the
/// code signature of the app that wrote it, and this app is ad-hoc signed, so every rebuild looks like
/// a different app and macOS asks for the login password before it will hand the item over. A file the
/// user owns has no such prompt, survives rebuilds, and is still revocable from Chalk like any other
/// signed-in device (Settings → Account, or signing out here deletes it).
enum ChalkSessionStore {
    private static let legacyService = "app.chalk.mac"
    private static let legacyAccount = "session"
    private static let legacyHandledKey = "ChalkLegacyKeychainHandled"

    private static var directory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support")
        return base.appendingPathComponent("Chalk", isDirectory: true)
    }

    private static var fileURL: URL { directory.appendingPathComponent("session", isDirectory: false) }

    // MARK: - Public

    static func readSession() -> String? {
        if let value = readFile() { return value }
        return migrateLegacyKeychainOnce()
    }

    static func saveSession(_ value: String) {
        let clean = value.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        do {
            try FileManager.default.createDirectory(
                at: directory,
                withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700]
            )
            let temp = directory.appendingPathComponent("session.\(UUID().uuidString).tmp")
            // Created owner-only from the first byte, so the secret is never readable by others.
            guard FileManager.default.createFile(
                atPath: temp.path,
                contents: Data(clean.utf8),
                attributes: [.posixPermissions: 0o600]
            ) else { return }
            if FileManager.default.fileExists(atPath: fileURL.path) {
                _ = try FileManager.default.replaceItemAt(fileURL, withItemAt: temp)
            } else {
                try FileManager.default.moveItem(at: temp, to: fileURL)
            }
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            var target = fileURL
            try? target.setResourceValues(values)
        } catch {
            // The session simply won't persist; the person signs in again next launch.
        }
    }

    static func deleteSession() {
        try? FileManager.default.removeItem(at: fileURL)
    }

    // MARK: - File

    private static func readFile() -> String? {
        guard let data = try? Data(contentsOf: fileURL),
              let value = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !value.isEmpty else { return nil }
        return value
    }

    // MARK: - Earlier builds stored the session in the Keychain

    /// Looks once for a session saved by an earlier build and moves it to the file. The lookup is told
    /// never to show UI, so if macOS would have asked for a password (a rebuilt app) it just fails and
    /// the person signs in again. After this runs once the Keychain is never touched again.
    /// An authentication context that is never allowed to put up UI, so Keychain calls fail quietly
    /// instead of asking for the login password.
    private static func quietContext() -> LAContext {
        let context = LAContext()
        context.interactionNotAllowed = true
        return context
    }

    private static func migrateLegacyKeychainOnce() -> String? {
        let defaults = UserDefaults.standard
        guard !defaults.bool(forKey: legacyHandledKey) else { return nil }
        defaults.set(true, forKey: legacyHandledKey)

        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: legacyService,
            kSecAttrAccount as String: legacyAccount,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne,
        ]
        query[kSecUseAuthenticationContext as String] = quietContext()

        var item: CFTypeRef?
        var migrated: String?
        if SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess,
           let data = item as? Data,
           let value = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !value.isEmpty {
            saveSession(value)
            migrated = value
        }

        var remove: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: legacyService,
            kSecAttrAccount as String: legacyAccount,
        ]
        remove[kSecUseAuthenticationContext as String] = quietContext()
        SecItemDelete(remove as CFDictionary)
        return migrated
    }
}
