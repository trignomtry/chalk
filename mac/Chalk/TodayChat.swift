import SwiftUI

// MARK: - Popup

/// The day Chalk made for you, as a popup over chat. It is the same custom view the Today page
/// used to be; chat is where people start now, and the card Chalk posts there opens this.
struct TodayPopup: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        ZStack(alignment: .topTrailing) {
            TodayView()
            Button {
                store.showToday = false
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 11, weight: .bold))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .frame(width: 30, height: 30)
                    .background(ChalkTheme.panel2, in: Circle())
                    .overlay(Circle().strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.cancelAction)
            .help("Close (Esc)")
            .padding(.top, 16)
            .padding(.trailing, 18)
        }
        .frame(minWidth: 820, idealWidth: 960, minHeight: 620, idealHeight: 800)
        .background(ChalkTheme.bg)
    }
}

// MARK: - Chat card

/// The card Chalk posts in chat when it has made your day. It is the most prominent thing in
/// the timeline on purpose: click it and the custom Today view opens as a popup.
struct TodayChatCard: View {
    @EnvironmentObject private var store: AppStore
    let segment: ChatSegment
    @State private var hovering = false

    var body: some View {
        Button {
            store.selectSection(.today)
        } label: {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 12) {
                    Image(systemName: "sun.max.fill")
                        .font(.system(size: 18, weight: .semibold))
                        .foregroundStyle(ChalkTheme.sun)
                        .frame(width: 42, height: 42)
                        .background(ChalkTheme.sunSoft, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(segment.title ?? "Your day")
                            .font(.chalkSerif(24, weight: .semibold))
                            .foregroundStyle(ChalkTheme.ink)
                        if let cards = segment.cards, cards > 0 {
                            Text("\(cards) things, made for you")
                                .font(.chalkSans(11.5, weight: .medium))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    Spacer(minLength: 0)
                }
                if let text = segment.text, !text.isEmpty {
                    Text(text)
                        .font(.chalkSans(15))
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .multilineTextAlignment(.leading)
                        .lineLimit(5)
                        .fixedSize(horizontal: false, vertical: true)
                }
                HStack(spacing: 7) {
                    Text("Open today")
                        .font(.chalkSans(13.5, weight: .semibold))
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 11, weight: .bold))
                }
                .foregroundStyle(ChalkTheme.bg)
                .padding(.horizontal, 16)
                .padding(.vertical, 9)
                .background(ChalkTheme.mintDeep, in: Capsule())
            }
            .padding(20)
            .frame(maxWidth: 560, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [ChalkTheme.mint.opacity(hovering ? 0.2 : 0.15), ChalkTheme.sun.opacity(0.07), ChalkTheme.panel],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
            )
            .overlay(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .strokeBorder(ChalkTheme.mint.opacity(hovering ? 0.5 : 0.32), lineWidth: 1)
            )
            .shadow(color: ChalkTheme.mint.opacity(0.14), radius: 22, y: 8)
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .accessibilityLabel("Your day. Open today.")
    }
}
