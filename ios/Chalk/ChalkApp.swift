import SwiftUI

@main
struct ChalkApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var store = AppStore()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(store)
                .tint(ChalkTheme.mint)
                .chalkScreen()
        }
    }
}
