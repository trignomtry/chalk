import SwiftUI

// MARK: - Popup

/// The day Chalk made for you, as a popup over chat. It is the same custom view the Today tab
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
                    .font(.system(size: 12, weight: .bold))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .frame(width: 32, height: 32)
                    .background(ChalkTheme.panel2, in: Circle())
                    .overlay(Circle().stroke(ChalkTheme.line, lineWidth: 1))
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .padding(.top, 14)
            .padding(.trailing, 18)
            .accessibilityLabel("Close today")
        }
    }
}

// MARK: - Chat card

/// The card Chalk posts in chat when it has made your day. It is the most prominent thing in
/// the timeline on purpose: tap it and the custom Today view opens as a popup.
struct TodayChatCard: View {
    @EnvironmentObject private var store: AppStore
    let segment: ChatSegment

    var body: some View {
        Button {
            Haptics.tap()
            store.showToday = true
        } label: {
            VStack(alignment: .leading, spacing: 13) {
                HStack(spacing: 10) {
                    Image(systemName: "sun.max.fill")
                        .font(.system(size: 17, weight: .semibold))
                        .foregroundStyle(ChalkTheme.sun)
                        .frame(width: 38, height: 38)
                        .background(ChalkTheme.sunSoft, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(segment.title ?? "Your day")
                            .font(.chalkSerif(22, weight: .semibold))
                            .foregroundStyle(ChalkTheme.ink)
                        if let cards = segment.cards, cards > 0 {
                            Text("\(cards) things, made for you")
                                .font(.system(size: 11, weight: .medium))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    Spacer(minLength: 0)
                }
                if let text = segment.text, !text.isEmpty {
                    Text(text)
                        .font(.system(size: 15))
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .multilineTextAlignment(.leading)
                        .lineLimit(5)
                }
                HStack(spacing: 7) {
                    Text("Open today")
                        .font(.system(size: 13.5, weight: .semibold))
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 11, weight: .bold))
                }
                .foregroundStyle(ChalkTheme.bg)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
                .background(ChalkTheme.mintDeep, in: Capsule())
            }
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [ChalkTheme.mint.opacity(0.16), ChalkTheme.sun.opacity(0.07), ChalkTheme.panel],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
            )
            .overlay(
                RoundedRectangle(cornerRadius: 24, style: .continuous)
                    .stroke(ChalkTheme.mint.opacity(0.32), lineWidth: 1)
            )
            .shadow(color: ChalkTheme.mint.opacity(0.14), radius: 22, y: 8)
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityLabel("Your day. Open today.")
    }
}
