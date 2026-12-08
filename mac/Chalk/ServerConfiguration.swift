import Foundation

/// Where the Mac client finds Chalk. The permanent server is the default; a custom
/// http(s) URL can be saved for local development or a self-hosted deployment.
enum ServerConfiguration {
    static let defaultURL = URL(string: "https://chalk.vortice.app")!

    private static let defaultsKey = "ChalkServerURL"

    static var current: URL {
        guard let raw = UserDefaults.standard.string(forKey: defaultsKey),
              let url = normalize(raw) else {
            return defaultURL
        }
        return url
    }

    /// Normalizes user input, stores it, and returns the URL that should be loaded.
    @discardableResult
    static func save(_ raw: String) throws -> URL {
        guard let url = normalize(raw) else {
            throw ServerConfigurationError.invalidURL
        }
        UserDefaults.standard.set(url.absoluteString, forKey: defaultsKey)
        return url
    }

    static func reset() {
        UserDefaults.standard.removeObject(forKey: defaultsKey)
    }

    /// Accepts `chalk.example.com`, `http://127.0.0.1:32786`, or a server under a
    /// subpath. Bare local hosts default to http; everything else defaults to https.
    static func normalize(_ raw: String) -> URL? {
        var value = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else { return nil }

        if !value.contains("://") {
            let hostPart = value.split(separator: "/", maxSplits: 1).first.map(String.init) ?? value
            let host = hostPortHost(hostPart)
            value = (isLocalHost(host) ? "http://" : "https://") + value
        }

        guard var components = URLComponents(string: value),
              let scheme = components.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              let host = components.host,
              !host.isEmpty,
              components.user == nil,
              components.password == nil else {
            return nil
        }

        components.scheme = scheme
        components.fragment = nil
        components.query = nil
        if components.path == "/" {
            components.path = ""
        }
        while components.path.count > 1 && components.path.hasSuffix("/") {
            components.path.removeLast()
        }
        return components.url
    }

    /// True for the configured Chalk origin, including a custom port.
    static func isChalkURL(_ url: URL) -> Bool {
        guard let urlOrigin = origin(of: url), let serverOrigin = origin(of: current) else {
            return false
        }
        return urlOrigin == serverOrigin
    }

    static func isVorticeURL(_ url: URL) -> Bool {
        guard let host = url.host?.lowercased() else { return false }
        return host == "vortice.app" || host.hasSuffix(".vortice.app")
    }

    static func isHTTP(_ url: URL) -> Bool {
        guard let scheme = url.scheme?.lowercased() else { return false }
        return scheme == "http" || scheme == "https"
    }

    static func origin(of url: URL) -> String? {
        guard let scheme = url.scheme?.lowercased(),
              let host = url.host?.lowercased() else {
            return nil
        }
        var value = "\(scheme)://\(host)"
        if let port = url.port,
           !((scheme == "http" && port == 80) || (scheme == "https" && port == 443)) {
            value += ":\(port)"
        }
        return value
    }

    static func displayString(for url: URL) -> String {
        var value = url.absoluteString
        if value.hasSuffix("/") {
            value.removeLast()
        }
        return value
    }

    private static func hostPortHost(_ value: String) -> String {
        if value.hasPrefix("[") {
            return value
        }
        return value.split(separator: ":", maxSplits: 1).first.map(String.init) ?? value
    }

    private static func isLocalHost(_ host: String) -> Bool {
        let name = host.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]"))
        if name == "localhost" || name == "127.0.0.1" || name == "::1" || name.hasSuffix(".local") {
            return true
        }
        if name.hasPrefix("10.") || name.hasPrefix("192.168.") {
            return true
        }
        if name.hasPrefix("172.") {
            let parts = name.split(separator: ".")
            if parts.count > 1, let second = Int(parts[1]), (16...31).contains(second) {
                return true
            }
        }
        return false
    }
}

enum ServerConfigurationError: LocalizedError {
    case invalidURL

    var errorDescription: String? {
        switch self {
        case .invalidURL:
            return "Enter a valid http(s) server URL, such as https://chalk.vortice.app or http://127.0.0.1:32786."
        }
    }
}
