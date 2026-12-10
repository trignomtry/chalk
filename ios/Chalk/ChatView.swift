import PhotosUI
import SwiftUI
import UIKit

struct ChatView: View {
    @EnvironmentObject private var store: AppStore
    @State private var draft = ""
    @State private var attachments: [StoredImage] = []
    @State private var pickerItems: [PhotosPickerItem] = []
    @State private var editorMode: ThreadEditorMode?
    @State private var archiveCandidate: ChalkThread?
    @State private var showArchive = false
    @FocusState private var composerFocused: Bool

    private var threadID: String { store.activeThreadID }
    private var isBuild: Bool { store.activeThreadID == AppStore.buildThreadID }
    private var state: ThreadChatState { store.chat(threadID) }
    private var live: LiveReply? { store.liveReplies[threadID] }

    var body: some View {
        VStack(spacing: 0) {
            header
            threadBar

            if isBuild {
                BPChatBar(
                    build: store.buildPro,
                    picked: store.buildProjectID,
                    onPick: { id in Task { await store.setBuildProject(id) } },
                    onTasks: { store.selectedTab = .build }
                )
            }

            messageScroll

            if let error = state.error {
                errorBanner(error)
            }

            if state.busy {
                activityLine
            }

            composer
        }
        .background(ChalkTheme.bg.ignoresSafeArea())
        .task(id: threadID) {
            await store.ensureThreadLoaded(threadID)
        }
        .onChange(of: store.composerPrefill) { _, value in
            guard let value else { return }
            draft = value
            store.composerPrefill = nil
            composerFocused = true
        }
        .onAppear {
            if let value = store.composerPrefill {
                draft = value
                store.composerPrefill = nil
            }
        }
        .sheet(item: $editorMode) { mode in
            ThreadEditorSheet(mode: mode)
                .environmentObject(store)
                .presentationDetents([.medium, .large])
                .presentationDragIndicator(.visible)
                .presentationBackground(ChalkTheme.bg2)
        }
        .confirmationDialog(
            "Archive “\(archiveCandidate?.displayTitle ?? "this thread")”?",
            isPresented: $showArchive,
            titleVisibility: .visible,
            presenting: archiveCandidate
        ) { thread in
            Button("Archive", role: .destructive) {
                Task { await store.archiveThread(thread.id) }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    // MARK: - Header

    private var header: some View {
        HStack(spacing: 10) {
            ChalkLogo(size: 34)
            VStack(alignment: .leading, spacing: 1) {
                Text(isBuild ? "Build" : "Chalk")
                    .font(.chalkSerif(21, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                HStack(spacing: 5) {
                    if state.busy {
                        ActivityPulse()
                    }
                    Text(state.busy ? (state.activity ?? "Thinking") : "Ready")
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(state.busy ? ChalkTheme.mintDeep : ChalkTheme.muted)
                        .lineLimit(1)
                        .animation(.easeOut(duration: 0.16), value: state.activity)
                }
            }
            Spacer(minLength: 6)

            if state.busy {
                Button {
                    Task { await store.stop(thread: threadID) }
                } label: {
                    Image(systemName: "stop.fill")
                        .font(.system(size: 10.5, weight: .bold))
                        .foregroundStyle(ChalkTheme.coral)
                        .frame(width: 31, height: 31)
                        .background(ChalkTheme.coralSoft, in: Circle())
                        .overlay(Circle().stroke(ChalkTheme.coral.opacity(0.22), lineWidth: 1))
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .accessibilityLabel("Stop this reply")
            }

            Button {
                Haptics.tap()
                store.showToday = true
            } label: {
                Image(systemName: "sun.max")
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(ChalkTheme.sun)
                    .frame(width: 34, height: 34)
                    .background(ChalkTheme.sunSoft, in: Circle())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("Open today")

            Button {
                Haptics.tap()
                store.callActive = true
            } label: {
                Image(systemName: "phone.fill")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mintDeep)
                    .frame(width: 34, height: 34)
                    .background(ChalkTheme.mint.opacity(0.14), in: Circle())
                    .overlay(Circle().stroke(ChalkTheme.mint.opacity(0.28), lineWidth: 1))
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("Call Chalk")

            Menu {
                if store.activeThread?.isMain != false || isBuild {
                    Button {
                        Task { await store.startNewTopic() }
                    } label: {
                        Label("New topic", systemImage: "sparkles")
                    }
                    .disabled(state.busy)
                }

                Button {
                    editorMode = .create
                } label: {
                    Label("New thread", systemImage: "plus.bubble")
                }

                if let thread = store.activeThread, !thread.isMain, !thread.isBuild {
                    Divider()
                    Button {
                        editorMode = .edit(thread)
                    } label: {
                        Label("Edit thread", systemImage: "pencil")
                    }
                    Button(role: .destructive) {
                        archiveCandidate = thread
                        showArchive = true
                    } label: {
                        Label("Archive thread", systemImage: "archivebox")
                    }
                }

                Divider()
                Button {
                    Task { await store.loadThread(threadID) }
                } label: {
                    Label("Reload conversation", systemImage: "arrow.clockwise")
                }
            } label: {
                Image(systemName: "ellipsis.circle")
                    .font(.system(size: 20, weight: .regular))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .frame(width: 34, height: 34)
                    .contentShape(Rectangle())
            }
            .accessibilityLabel("Conversation options")
        }
        .padding(.horizontal, 18)
        .padding(.top, 8)
        .padding(.bottom, 9)
    }

    private var threadBar: some View {
        VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 5) {
                        ForEach(store.threads.isEmpty ? [fallbackThread] : store.threads) { thread in
                            threadChip(thread)
                                .id(thread.id)
                        }
                        Button {
                            Haptics.tap()
                            editorMode = .create
                        } label: {
                            Image(systemName: "plus")
                                .font(.system(size: 11, weight: .semibold))
                                .foregroundStyle(ChalkTheme.muted)
                                .frame(width: 29, height: 29)
                                .overlay(
                                    Circle()
                                        .stroke(style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                                        .foregroundStyle(ChalkTheme.lineStrong)
                                )
                        }
                        .buttonStyle(ChalkPlainButtonStyle())
                        .accessibilityLabel("New thread")
                    }
                    .padding(.horizontal, 18)
                    .padding(.vertical, 3)
                }
                .onAppear { proxy.scrollTo(store.activeThreadID, anchor: .center) }
                .onChange(of: store.activeThreadID) { _, id in
                    withAnimation(.easeOut(duration: 0.2)) {
                        proxy.scrollTo(id, anchor: .center)
                    }
                }
            }
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
                .padding(.top, 8)
        }
        .padding(.bottom, 2)
    }

    private var fallbackThread: ChalkThread {
        ChalkThread(
            id: "general", title: "Chalk", purpose: "Your main conversation",
            emoji: "", color: "mint", main: true, archived: false,
            createdAt: nil, updatedAt: nil, messageCount: nil, preview: nil
        )
    }

    private func threadChip(_ thread: ChalkThread) -> some View {
        let active = thread.id == store.activeThreadID
        let accent = AccentName.clean(thread.color)
        let busy = store.chat(thread.id).busy
        return Button {
            guard !active else { return }
            Task { await store.selectThread(thread.id) }
        } label: {
            HStack(spacing: 6) {
                if busy && !active {
                    ActivityPulse()
                } else if thread.isBuild {
                    Image(systemName: "hammer")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.accent(accent))
                } else {
                    Circle()
                        .fill(ChalkTheme.accent(accent))
                        .frame(width: 5.5, height: 5.5)
                }
                Text(thread.displayTitle)
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(active ? ChalkTheme.ink : ChalkTheme.muted)
                    .lineLimit(1)
            }
            .padding(.leading, 10)
            .padding(.trailing, 11)
            .padding(.vertical, 7)
            .background(active ? ChalkTheme.panel2 : Color.clear, in: Capsule())
            .overlay(
                Capsule()
                    .stroke(active ? ChalkTheme.line : Color.clear, lineWidth: 1)
            )
            .contentShape(Capsule())
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .contextMenu {
            if !thread.isMain && !thread.isBuild {
                Button {
                    editorMode = .edit(thread)
                } label: {
                    Label("Edit thread", systemImage: "pencil")
                }
            }
            if thread.isMain || thread.isBuild {
                Button {
                    Task { await store.startNewTopic(thread: thread.id) }
                } label: {
                    Label("New topic", systemImage: "sparkles")
                }
            }
            if !thread.isMain && !thread.isBuild {
                Button(role: .destructive) {
                    archiveCandidate = thread
                    showArchive = true
                } label: {
                    Label("Archive thread", systemImage: "archivebox")
                }
            }
        }
        .accessibilityLabel("\(thread.isMain ? "Main conversation" : "Thread"): \(thread.displayTitle)\(busy ? ", replying" : "")")
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    // MARK: - Messages

    private var messageScroll: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if !hasConversation && !state.busy && live == nil {
                        welcome
                            .padding(.top, 18)
                    }

                    ForEach(state.messages) { message in
                        MessageRow(message: message) { prompt in
                            store.askInChat(prompt)
                        }
                        .id(message.id)
                    }

                    if let pending = state.pendingUser {
                        MessageRow(message: pending) { prompt in
                            store.askInChat(prompt)
                        }
                    }

                    if let live {
                        LiveReplyRow(reply: live)
                            .id("live-reply")
                    }

                    Color.clear
                        .frame(height: 1)
                        .id("bottom")
                }
                .padding(.horizontal, 18)
                .padding(.top, 18)
                .padding(.bottom, 10)
                .frame(maxWidth: 760)
                .frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
            .onAppear {
                DispatchQueue.main.async {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onChange(of: state.messages.count) { _, _ in
                withAnimation(.easeOut(duration: 0.18)) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onChange(of: state.pendingUser?.id) { _, _ in
                withAnimation(.easeOut(duration: 0.16)) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onChange(of: store.liveRevision) { _, _ in
                proxy.scrollTo("bottom", anchor: .bottom)
            }
            .onChange(of: state.busy) { _, _ in
                withAnimation(.easeOut(duration: 0.18)) {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
            .onChange(of: store.activeThreadID) { _, _ in
                DispatchQueue.main.async {
                    proxy.scrollTo("bottom", anchor: .bottom)
                }
            }
        }
    }

    private var hasConversation: Bool {
        state.messages.contains { !$0.isDivider }
    }

    private var welcome: some View {
        let thread = store.activeThread
        let main = thread?.isMain ?? true
        let title = main ? "What's on your mind?" : (thread?.displayTitle ?? "Thread")
        let purpose = (thread?.purpose ?? "").trimmingCharacters(in: .whitespacesAndNewlines)

        return VStack(alignment: .leading, spacing: 0) {
            ChalkLogo(size: 56)
                .padding(.bottom, 18)
            Text(title)
                .font(.chalkSerif(33, weight: .medium))
                .tracking(-0.9)
                .foregroundStyle(ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 10)
            if !main && !isBuild && !purpose.isEmpty {
                Text(purpose)
                    .font(.system(size: 14))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(3.4)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: 520, alignment: .leading)
                    .padding(.bottom, 14)
            }

            if !isBuild {
                FlowLayout(spacing: 7, lineSpacing: 7) {
                    ForEach(Array(Self.suggestions.enumerated()), id: \.offset) { pair in
                        SuggestionChip(title: pair.element.0) {
                            draft = pair.element.1
                            composerFocused = true
                        }
                    }
                }
            }
        }
        .padding(.top, 20)
        .padding(.bottom, 16)
    }

    private static let suggestions: [(String, String)] = [
        ("Plan my day", "Plan my day"),
        ("What's on this week?", "What's on this week?"),
        ("Remind me to…", "Remind me to "),
        ("Remember that…", "Remember that "),
        ("Look something up", "Search the web for "),
    ]

    private func errorBanner(_ error: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "exclamationmark.circle")
                .font(.system(size: 11.5, weight: .medium))
                .padding(.top, 1)
            Text(error)
                .font(.system(size: 12))
                .lineSpacing(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 6)
            Button {
                store.clearChatError(threadID)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 9, weight: .bold))
                    .frame(width: 20, height: 20)
                    .background(Color.white.opacity(0.06), in: Circle())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("Dismiss error")
        }
        .foregroundStyle(ChalkTheme.coral)
        .padding(.horizontal, 20)
        .padding(.vertical, 9)
        .frame(maxWidth: 760, alignment: .leading)
        .frame(maxWidth: .infinity)
    }

    private var activityLine: some View {
        HStack(spacing: 7) {
            ActivityPulse()
            Text(state.activity ?? "Thinking")
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(ChalkTheme.inkSoft)
                .lineLimit(1)
            TypingDots()
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 6)
        .frame(maxWidth: 760, alignment: .leading)
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(state.activity ?? "Chalk is thinking")
    }

    // MARK: - Composer

    private var composer: some View {
        VStack(spacing: 7) {
            if !attachments.isEmpty {
                attachmentStrip
            }
            composerShell
        }
        .padding(.horizontal, 14)
        .padding(.top, 5)
        .padding(.bottom, 8)
        .onChange(of: pickerItems) { _, items in
            Task { await loadPicked(items) }
        }
    }

    private var attachmentStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 9) {
                ForEach(attachments) { image in
                    ZStack(alignment: .topTrailing) {
                        DecodedImage(image: image, contentMode: .fill)
                            .frame(width: 56, height: 56)
                            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 12, style: .continuous)
                                    .stroke(ChalkTheme.lineStrong, lineWidth: 1)
                            )
                        Button {
                            attachments.removeAll { $0.id == image.id }
                            Haptics.tap()
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 8, weight: .bold))
                                .foregroundStyle(.white)
                                .frame(width: 17, height: 17)
                                .background(.black.opacity(0.7), in: Circle())
                        }
                        .offset(x: 5, y: -5)
                        .accessibilityLabel("Remove attached photo")
                    }
                }
            }
            .padding(.horizontal, 3)
            .padding(.top, 4)
        }
    }

    @ViewBuilder
    private var composerShell: some View {
        #if compiler(>=6.2)
        if #available(iOS 26.0, *) {
            GlassEffectContainer(spacing: 8) {
                composerRow
                    .chalkGlass(
                        in: RoundedRectangle(cornerRadius: 26, style: .continuous),
                        tint: ChalkTheme.mint.opacity(0.04)
                    )
            }
        } else {
            composerRow
                .chalkMaterial(in: RoundedRectangle(cornerRadius: 26, style: .continuous))
        }
        #else
        composerRow
            .chalkMaterial(in: RoundedRectangle(cornerRadius: 26, style: .continuous))
        #endif
    }

    private var composerRow: some View {
        HStack(alignment: .bottom, spacing: 5) {
            if store.vision {
                PhotosPicker(selection: $pickerItems, maxSelectionCount: 4, matching: .images) {
                    Image(systemName: "photo")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(width: 37, height: 37)
                        .contentShape(Rectangle())
                }
                .accessibilityLabel("Attach a photo")
            }

            TextField(isBuild ? "Message Build" : "Message", text: $draft, axis: .vertical)
                .lineLimit(1...5)
                .font(.system(size: 15.5))
                .foregroundStyle(ChalkTheme.ink)
                .focused($composerFocused)
                .padding(.vertical, 8)
                .padding(.leading, store.vision ? 0 : 8)
                .tint(ChalkTheme.mint)

            Button {
                if state.busy {
                    Task { await store.stop(thread: threadID) }
                } else {
                    send()
                }
            } label: {
                Image(systemName: state.busy ? "stop.fill" : "arrow.up")
                    .font(.system(size: state.busy ? 10.5 : 14.5, weight: .bold))
                    .foregroundStyle(state.busy ? ChalkTheme.coral : ChalkTheme.bg)
                    .frame(width: 35, height: 35)
                    .background(
                        state.busy
                            ? ChalkTheme.coralSoft
                            : (canSend ? ChalkTheme.ink : ChalkTheme.ink.opacity(0.22)),
                        in: Circle()
                    )
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .disabled(!state.busy && !canSend)
            .accessibilityLabel(state.busy ? "Stop" : "Send")
        }
        .padding(.leading, 7)
        .padding(.trailing, 7)
        .padding(.vertical, 4)
    }

    private var canSend: Bool {
        !state.busy
            && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }

    private func send() {
        guard canSend else { return }
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
        composerFocused = false
        Task { await store.send(text: text, images: images, thread: threadID) }
    }

    private func loadPicked(_ items: [PhotosPickerItem]) async {
        guard !items.isEmpty else { return }
        var prepared = attachments
        for item in items {
            if prepared.count >= 4 { break }
            guard let data = try? await item.loadTransferable(type: Data.self),
                  let image = downscale(data) else { continue }
            prepared.append(image)
        }
        attachments = prepared
        pickerItems = []
    }

    private func downscale(_ data: Data) -> StoredImage? {
        guard let source = UIImage(data: data) else { return nil }
        let maxEdge: CGFloat = 1600
        let longest = max(source.size.width, source.size.height)
        let scale = longest > maxEdge ? maxEdge / longest : 1
        let size = CGSize(width: source.size.width * scale, height: source.size.height * scale)
        let renderer = UIGraphicsImageRenderer(size: size)
        let image = renderer.image { context in
            UIColor.white.setFill()
            context.fill(CGRect(origin: .zero, size: size))
            source.draw(in: CGRect(origin: .zero, size: size))
        }
        guard let jpeg = image.jpegData(compressionQuality: 0.86) else { return nil }
        return StoredImage(mime: "image/jpeg", data: jpeg.base64EncodedString(), name: "Photo")
    }
}

// MARK: - Message rows

private struct MessageRow: View {
    let message: ChatMessage
    let onAction: (String) -> Void

    var body: some View {
        if message.isDivider {
            TopicDivider(title: message.content)
        } else if message.isUser {
            userRow
        } else {
            assistantRow
        }
    }

    private var userRow: some View {
        HStack {
            Spacer(minLength: 42)
            VStack(alignment: .trailing, spacing: 7) {
                if let images = message.images, !images.isEmpty {
                    imageGrid(images)
                }
                if !message.content.isEmpty {
                    MarkdownText(raw: message.content, size: 14.5, color: ChalkTheme.ink)
                        .multilineTextAlignment(.leading)
                }
            }
            .padding(.horizontal, 13)
            .padding(.vertical, 10)
            .background(ChalkTheme.panel3, in: RoundedRectangle(cornerRadius: 19, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 19, style: .continuous)
                    .stroke(ChalkTheme.line, lineWidth: 1)
            )
        }
        .padding(.leading, 24)
        .accessibilityElement(children: .combine)
        .accessibilityLabel("You said: \(message.content)")
    }

    private var assistantRow: some View {
        HStack(alignment: .top, spacing: 9) {
            ChalkLogo(size: 24)
                .padding(.top, 3)
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 7) {
                    Text("Chalk")
                        .font(.system(size: 9, weight: .bold))
                        .textCase(.uppercase)
                        .tracking(1.2)
                        .foregroundStyle(ChalkTheme.muted)
                    if let at = message.at {
                        Text(chalkClock(at))
                            .font(.system(size: 9))
                            .foregroundStyle(ChalkTheme.faint)
                    }
                }

                content
                proposalCards
                buildTaskCards
            }
            Spacer(minLength: 18)
        }
        .padding(.trailing, 6)
        .accessibilityElement(children: .contain)
    }

    @ViewBuilder
    private var buildTaskCards: some View {
        let tasks = (message.actions ?? []).filter { $0.type == "artifact" && $0.kind == "buildpro_task" && ($0.id?.isEmpty == false) }
        ForEach(Array(tasks.enumerated()), id: \.offset) { _, task in
            BuildTaskCard(action: task)
        }
    }

    @ViewBuilder
    private var proposalCards: some View {
        let proposals = (message.actions ?? []).compactMap { $0.kind == "app_proposal" ? $0.proposal : nil }
        ForEach(Array(proposals.enumerated()), id: \.offset) { _, proposal in
            ProposalCardView(proposal: proposal, compact: true)
        }
    }

    @ViewBuilder
    private var content: some View {
        if let segments = message.segments, !segments.isEmpty {
            VStack(alignment: .leading, spacing: 14) {
                ForEach(Array(segments.enumerated()), id: \.offset) { pair in
                    segmentView(pair.element)
                }
            }
            .modifier(ProactiveBackdrop(active: message.proactive == true && !segments.contains { $0.type == "today" }))
        } else if !message.content.isEmpty {
            VStack(alignment: .leading, spacing: 9) {
                MarkdownText(raw: message.content)
                if message.stopped == true { stoppedChip }
            }
            .modifier(ProactiveBackdrop(active: message.proactive == true))
        }
    }

    @ViewBuilder
    private func segmentView(_ segment: ChatSegment) -> some View {
        if segment.type == "today" {
            TodayChatCard(segment: segment)
        } else if segment.type == "panel", let panel = segment.panel {
            PanelCardView(panel: panel, compact: true) { prompt in
                onAction(prompt)
            }
        } else if let text = segment.text, !text.isEmpty {
            MarkdownText(raw: text)
        }
    }

    private var stoppedChip: some View {
        Text("Stopped")
            .font(.system(size: 9, weight: .semibold))
            .textCase(.uppercase)
            .tracking(0.8)
            .foregroundStyle(ChalkTheme.muted)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(ChalkTheme.panel2, in: Capsule())
            .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
    }

    private func imageGrid(_ images: [StoredImage]) -> some View {
        Group {
            if images.count == 1, let image = images.first {
                DecodedImage(image: image, contentMode: .fill)
                    .frame(maxWidth: 230)
                    .frame(height: 210)
                    .clipShape(RoundedRectangle(cornerRadius: 13, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 13).stroke(ChalkTheme.lineStrong))
                    .accessibilityLabel(image.name ?? "Attached photo")
                    .accessibilityAddTraits(.isImage)
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 100), spacing: 6)], spacing: 6) {
                    ForEach(images) { image in
                        DecodedImage(image: image, contentMode: .fill)
                            .frame(height: 124)
                            .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
                            .overlay(RoundedRectangle(cornerRadius: 11).stroke(ChalkTheme.line))
                            .accessibilityLabel(image.name ?? "Attached photo")
                            .accessibilityAddTraits(.isImage)
                    }
                }
                .frame(maxWidth: 280)
            }
        }
    }
}

private struct ProactiveBackdrop: ViewModifier {
    let active: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        if active {
            content
                .padding(15)
                .background(
                    RoundedRectangle(cornerRadius: 19, style: .continuous)
                        .fill(
                            LinearGradient(
                                colors: [ChalkTheme.mint.opacity(0.055), ChalkTheme.panel],
                                startPoint: .topLeading,
                                endPoint: .bottomTrailing
                            )
                        )
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 19, style: .continuous)
                        .stroke(ChalkTheme.mint.opacity(0.16), lineWidth: 1)
                )
        } else {
            content
        }
    }
}

// MARK: - Live reply

private struct LiveReplyRow: View {
    @EnvironmentObject private var store: AppStore
    let reply: LiveReply

    var body: some View {
        HStack(alignment: .top, spacing: 9) {
            ZStack {
                ChalkLogo(size: 24)
                if !reply.hasContent {
                    Circle()
                        .fill(ChalkTheme.mint.opacity(0.18))
                        .frame(width: 32, height: 32)
                        .blur(radius: 7)
                }
            }
            .padding(.top, 3)

            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 7) {
                    Text("Chalk")
                        .font(.system(size: 9, weight: .bold))
                        .textCase(.uppercase)
                        .tracking(1.2)
                        .foregroundStyle(ChalkTheme.muted)
                    Text(reply.finished ? "saved" : "writing")
                        .font(.system(size: 9))
                        .foregroundStyle(ChalkTheme.faint)
                }

                ForEach(Array(reply.segments.enumerated()), id: \.offset) { pair in
                    switch pair.element {
                    case .text(_, let text):
                        MarkdownText(raw: text)
                    case .panel(_, let panel):
                        PanelCardView(panel: panel, compact: true) { prompt in
                            store.askInChat(prompt)
                        }
                    }
                }

                if let error = reply.error, !error.isEmpty {
                    HStack(alignment: .top, spacing: 7) {
                        Image(systemName: "exclamationmark.circle")
                            .font(.system(size: 11))
                            .padding(.top, 1)
                        Text(error)
                            .font(.system(size: 12.5))
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(10)
                    .background(ChalkTheme.coralSoft, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(ChalkTheme.coral.opacity(0.2)))
                }

                if reply.hasContent && reply.error == nil && !reply.finished {
                    TypingDots()
                        .padding(.top, 1)
                }
            }
            Spacer(minLength: 18)
        }
        .padding(.trailing, 6)
    }
}

// MARK: - Thread editor

enum ThreadEditorMode: Identifiable {
    case create
    case edit(ChalkThread)

    var id: String {
        switch self {
        case .create: return "create"
        case .edit(let thread): return "edit-" + thread.id
        }
    }

    var thread: ChalkThread? {
        if case .edit(let thread) = self { return thread }
        return nil
    }
}

private struct ThreadEditorSheet: View {
    @EnvironmentObject private var store: AppStore
    @Environment(\.dismiss) private var dismiss
    let mode: ThreadEditorMode

    @State private var title = ""
    @State private var purpose = ""
    @State private var color = "mint"
    @State private var saving = false
    @State private var error: String?
    @State private var showArchive = false

    private let colors = ["mint", "coral", "lilac", "sun"]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top) {
                Text(mode.thread == nil ? "New thread" : "Edit thread")
                    .font(.chalkSerif(28, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .bold))
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(width: 30, height: 30)
                        .background(ChalkTheme.panel2, in: Circle())
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .accessibilityLabel("Close")
            }
            .padding(.bottom, 5)

            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    field("Name") {
                        TextField("Name", text: $title)
                            .font(.system(size: 15))
                            .textInputAutocapitalization(.sentences)
                            .padding(12)
                            .background(ChalkTheme.panel2, in: RoundedRectangle(cornerRadius: 12))
                            .overlay(RoundedRectangle(cornerRadius: 12).stroke(ChalkTheme.lineStrong))
                    }

                    field("Purpose") {
                        TextEditor(text: $purpose)
                            .font(.system(size: 14))
                            .foregroundStyle(ChalkTheme.ink)
                            .scrollContentBackground(.hidden)
                            .frame(minHeight: 86)
                            .padding(8)
                            .background(ChalkTheme.panel2, in: RoundedRectangle(cornerRadius: 12))
                            .overlay(RoundedRectangle(cornerRadius: 12).stroke(ChalkTheme.lineStrong))
                    }

                    VStack(alignment: .leading, spacing: 8) {
                        ChalkEyebrow(text: "Accent")
                        HStack(spacing: 12) {
                            ForEach(colors, id: \.self) { name in
                                Button {
                                    color = name
                                    Haptics.tap()
                                } label: {
                                    Circle()
                                        .fill(ChalkTheme.accent(AccentName.clean(name)))
                                        .frame(width: 25, height: 25)
                                        .overlay(
                                            Circle()
                                                .stroke(ChalkTheme.ink.opacity(color == name ? 0.85 : 0), lineWidth: 1.5)
                                                .padding(-4)
                                        )
                                }
                                .buttonStyle(ChalkPlainButtonStyle())
                                .accessibilityLabel("\(name.capitalized) accent")
                                .accessibilityAddTraits(color == name ? .isSelected : [])
                            }
                        }
                    }

                    if let error {
                        Text(error)
                            .font(.system(size: 12))
                            .foregroundStyle(ChalkTheme.coral)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.top, 20)
                .padding(.bottom, 12)
            }

            HStack(spacing: 10) {
                if mode.thread != nil && mode.thread?.isMain == false {
                    Button(role: .destructive) {
                        showArchive = true
                    } label: {
                        Text("Archive")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(ChalkTheme.coral)
                            .padding(.horizontal, 14)
                            .padding(.vertical, 12)
                            .background(ChalkTheme.coralSoft, in: RoundedRectangle(cornerRadius: 13))
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                }
                Spacer()
                Button {
                    save()
                } label: {
                    HStack(spacing: 7) {
                        if saving { ProgressView().controlSize(.small).tint(ChalkTheme.bg) }
                        Text(saving ? "Saving…" : (mode.thread == nil ? "Create thread" : "Save thread"))
                    }
                }
                .buttonStyle(ChalkPrimaryButtonStyle(enabled: !saving))
                .frame(width: 175)
                .disabled(saving)
            }
            .padding(.top, 10)
        }
        .padding(.horizontal, 20)
        .padding(.top, 22)
        .padding(.bottom, 14)
        .background(ChalkTheme.bg2)
        .onAppear {
            if let thread = mode.thread {
                title = thread.displayTitle
                purpose = thread.purpose ?? ""
                color = thread.accentName
            }
        }
        .confirmationDialog("Archive this thread?", isPresented: $showArchive, titleVisibility: .visible) {
            Button("Archive", role: .destructive) {
                guard let thread = mode.thread else { return }
                Task {
                    await store.archiveThread(thread.id)
                    dismiss()
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    @ViewBuilder
    private func field<Content: View>(_ label: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            ChalkEyebrow(text: label)
            content()
        }
    }

    private func save() {
        let clean = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else {
            error = "Give the thread a name first."
            return
        }
        saving = true
        error = nil
        Task {
            do {
                if let thread = mode.thread {
                    try await store.updateThread(
                        id: thread.id,
                        title: clean,
                        purpose: purpose.trimmingCharacters(in: .whitespacesAndNewlines),
                        color: color
                    )
                } else {
                    try await store.createThread(
                        title: clean,
                        purpose: purpose.trimmingCharacters(in: .whitespacesAndNewlines),
                        color: color
                    )
                }
                saving = false
                dismiss()
            } catch {
                self.error = error.localizedDescription
                saving = false
            }
        }
    }
}
