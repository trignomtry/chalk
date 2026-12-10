import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct ChatView: View {
    @EnvironmentObject private var store: AppStore
    @State private var draft = ""
    @State private var attachments: [PendingImage] = []
    @State private var composerHeight: CGFloat = 34
    @State private var showingThreadEditor = false
    @State private var editingThread: ThreadMeta?
    @State private var archiveTarget: ThreadMeta?

    private var isBuild: Bool { store.selectedThread == AppStore.buildThreadID }
    private var state: ThreadState { store.selectedState }
    private var messages: [ChatMessage] { store.selectedState.messages }
    private var busy: Bool { store.selectedState.busy }
    private var canSend: Bool {
        !busy && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !attachments.isEmpty)
    }
    private var streamTail: Int {
        guard let last = messages.last else { return 0 }
        return last.content.count + (last.segments?.count ?? 0) * 1_000 + (last.actions?.count ?? 0) * 10_000
    }

    var body: some View {
        VStack(spacing: 0) {
            ThreadBarView(
                onEdit: { thread in
                    editingThread = thread
                    showingThreadEditor = true
                },
                onArchive: { thread in archiveTarget = thread },
                onNewThread: {
                    editingThread = nil
                    showingThreadEditor = true
                }
            )

            if isBuild {
                BPChatBar(
                    build: store.buildPro,
                    picked: store.buildProjectID,
                    onPick: { id in Task { await store.setBuildProject(id) } },
                    onTasks: { store.selectSection(.build) }
                )
                .frame(maxWidth: 900)
                .padding(.horizontal, 8)
                .frame(maxWidth: .infinity)
            }

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        if messages.isEmpty && !state.loading {
                            EmptyChatView(thread: store.currentThread)
                                .padding(.top, 40)
                                .padding(.bottom, 20)
                        }

                        ForEach(messages) { message in
                            ChatMessageRow(
                                message: message,
                                isLast: message.id == messages.last?.id,
                                canAnswer: !busy,
                                onAction: { prompt in
                                    if busy {
                                        store.showToast("Chalk is still working on the last message.", tone: .info)
                                    } else {
                                        store.send(text: prompt, images: [])
                                    }
                                },
                                onAsk: { answer in
                                    if !busy {
                                        store.send(text: answer, images: [])
                                    }
                                }
                            )
                        }

                        if state.loading {
                            HStack(spacing: 8) {
                                ChalkSpinner(size: 13)
                                Text("Opening the conversation…")
                                    .font(.chalkSans(12.5))
                                    .foregroundStyle(ChalkTheme.muted)
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 36)
                        }

                        Color.clear
                            .frame(height: 1)
                            .id("chat-bottom")
                    }
                    .frame(maxWidth: 840, alignment: .leading)
                    .padding(.horizontal, 28)
                    .padding(.top, 28)
                    .padding(.bottom, 14)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: messages.count) { _ in scroll(proxy, animated: true) }
                .onChange(of: streamTail) { _ in scroll(proxy, animated: false) }
                .onChange(of: store.selectedThread) { _ in scroll(proxy, animated: false) }
                .onAppear { scroll(proxy, animated: false) }
            }

            if busy {
                HStack(spacing: 8) {
                    PulseDot()
                    Text(state.activity?.nilIfEmpty ?? "Thinking")
                        .font(.chalkSans(11.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineLimit(1)
                    TypingDots()
                    Spacer()
                }
                .frame(maxWidth: 840)
                .padding(.horizontal, 28)
                .padding(.vertical, 3)
                .frame(maxWidth: .infinity)
            }

            composer
        }
        .background(ChatBackground())
        .task(id: store.selectedThread) {
            await store.ensureThreadLoaded(store.selectedThread)
            await store.refreshActivity(thread: store.selectedThread)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 6_000_000_000)
                if Task.isCancelled { return }
                await store.refreshActivity(thread: store.selectedThread)
            }
        }
        .onChange(of: store.canAttachImages) { allowed in
            if !allowed { attachments = [] }
        }
        .onChange(of: store.composerPrefill) { value in
            guard let value else { return }
            draft = value
            store.composerPrefill = nil
        }
        .onAppear {
            if let value = store.composerPrefill {
                draft = value
                store.composerPrefill = nil
            }
        }
        .sheet(isPresented: $showingThreadEditor) {
            ThreadEditorSheet(thread: editingThread)
                .environmentObject(store)
        }
        .confirmationDialog(
            "Archive “\(archiveTarget?.displayTitle ?? "this thread")”?",
            isPresented: Binding(
                get: { archiveTarget != nil },
                set: { if !$0 { archiveTarget = nil } }
            ),
            presenting: archiveTarget
        ) { thread in
            Button("Archive", role: .destructive) {
                Task { await store.archiveThread(thread.id) }
                archiveTarget = nil
            }
            Button("Cancel", role: .cancel) { archiveTarget = nil }
        }
    }

    private func scroll(_ proxy: ScrollViewProxy, animated: Bool) {
        let action = { proxy.scrollTo("chat-bottom", anchor: .bottom) }
        if animated {
            withAnimation(.easeOut(duration: 0.18)) { action() }
        } else {
            action()
        }
    }

    // MARK: - Composer

    private var composer: some View {
        VStack(spacing: 8) {
            if messages.isEmpty && !busy && !isBuild {
                SuggestionsRow { suggestion in
                    draft = suggestion
                }
                .frame(maxWidth: 840)
                .padding(.horizontal, 28)
            }

            if let error = store.chatError?.nilIfEmpty {
                HStack(spacing: 7) {
                    Image(systemName: "exclamationmark.circle")
                    Text(error)
                        .lineLimit(2)
                }
                .font(.chalkSans(11.5))
                .foregroundStyle(ChalkTheme.coral)
                .frame(maxWidth: 840)
                .padding(.horizontal, 28)
            }

            if !attachments.isEmpty {
                HStack(spacing: 8) {
                    ForEach(attachments) { attachment in
                        ZStack(alignment: .topTrailing) {
                            Image(nsImage: attachment.image)
                                .resizable()
                                .aspectRatio(contentMode: .fill)
                                .frame(width: 58, height: 58)
                                .clipped()
                                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                                        .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
                                )
                            Button {
                                attachments.removeAll { $0.id == attachment.id }
                            } label: {
                                Image(systemName: "xmark")
                                    .font(.system(size: 8, weight: .bold))
                                    .foregroundStyle(.white)
                                    .frame(width: 18, height: 18)
                                    .background(Color.black.opacity(0.68))
                                    .clipShape(Circle())
                            }
                            .buttonStyle(.plain)
                            .offset(x: 4, y: -4)
                        }
                    }
                    Spacer()
                }
                .frame(maxWidth: 840)
                .padding(.horizontal, 28)
            }

            HStack(alignment: .bottom, spacing: 5) {
                if store.canAttachImages {
                    Button(action: chooseImages) {
                        Image(systemName: "photo")
                            .font(.system(size: 15, weight: .medium))
                            .foregroundStyle(ChalkTheme.muted)
                            .frame(width: 34, height: 34)
                            .contentShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .help("Attach up to 4 images")
                    .disabled(busy)
                }

                ZStack(alignment: .topLeading) {
                    ComposerTextView(text: $draft, height: $composerHeight) {
                        send()
                    }
                    if draft.isEmpty {
                        Text(isBuild ? "Message Build…" : "Message Chalk…")
                            .font(.chalkSans(14.5))
                            .foregroundStyle(ChalkTheme.faint)
                            .padding(.leading, 3)
                            .padding(.top, 10)
                            .allowsHitTesting(false)
                    }
                }
                .frame(height: composerHeight)

                if busy {
                    Button {
                        store.stopReply()
                    } label: {
                        ZStack {
                            Circle()
                                .fill(ChalkTheme.panel3)
                                .overlay(Circle().strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
                            RoundedRectangle(cornerRadius: 2)
                                .fill(ChalkTheme.coral)
                                .frame(width: 9, height: 9)
                        }
                        .frame(width: 34, height: 34)
                    }
                    .buttonStyle(.plain)
                    .help("Stop this reply")
                } else {
                    Button(action: send) {
                        Image(systemName: "arrow.up")
                            .font(.system(size: 14, weight: .bold))
                            .foregroundStyle(ChalkTheme.bg)
                            .frame(width: 34, height: 34)
                            .background(canSend ? ChalkTheme.ink : ChalkTheme.ink.opacity(0.20))
                            .clipShape(Circle())
                    }
                    .buttonStyle(.plain)
                    .disabled(!canSend)
                    .help("Send")
                }
            }
            .padding(.leading, 6)
            .padding(.trailing, 6)
            .padding(.vertical, 5)
            .background(
                ZStack {
                    GlassBackground(material: .popover, cornerRadius: 23, tint: ChalkTheme.panel2.opacity(0.72))
                    RoundedRectangle(cornerRadius: 23, style: .continuous)
                        .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
                }
            )
            .shadow(color: .black.opacity(0.28), radius: 22, y: 10)
            .frame(maxWidth: 840)
            .padding(.horizontal, 28)
            .padding(.top, 4)
            .padding(.bottom, 20)
            .frame(maxWidth: .infinity)
        }
        .background(
            LinearGradient(
                colors: [ChalkTheme.bg.opacity(0), ChalkTheme.bg, ChalkTheme.bg],
                startPoint: .top,
                endPoint: .bottom
            )
        )
    }

    private func send() {
        guard canSend else { return }
        let text = draft
        let images = attachments
        draft = ""
        attachments = []
        composerHeight = 34
        store.chatError = nil
        store.send(text: text, images: images)
    }

    private func chooseImages() {
        let remaining = 4 - attachments.count
        guard remaining > 0 else {
            store.showToast("You can attach up to 4 images to one message.", tone: .info)
            return
        }
        let panel = NSOpenPanel()
        panel.title = "Attach images"
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.allowedContentTypes = [.jpeg, .png]
        guard panel.runModal() == .OK else { return }
        for url in panel.urls.prefix(remaining) {
            do {
                attachments.append(try store.prepareImage(from: url))
            } catch {
                store.showToast(error.localizedDescription, tone: .error)
            }
        }
    }
}

// MARK: - Thread bar

private struct ThreadBarView: View {
    @EnvironmentObject private var store: AppStore
    let onEdit: (ThreadMeta) -> Void
    let onArchive: (ThreadMeta) -> Void
    let onNewThread: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(store.threads) { thread in
                        ThreadChipView(
                            thread: thread,
                            active: store.selectedThread == thread.id,
                            onSelect: { store.selectThread(thread.id) },
                            onEdit: { onEdit(thread) },
                            onArchive: { onArchive(thread) }
                        )
                    }
                }
                .padding(.vertical, 8)
            }

            Spacer(minLength: 6)

            if store.selectedThread == "general" || store.selectedThread == AppStore.buildThreadID {
                Button {
                    Task { await store.newTopic() }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "arrow.triangle.branch")
                            .font(.system(size: 10.5, weight: .semibold))
                        Text("New topic")
                    }
                }
                .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
            }

            Button(action: onNewThread) {
                Image(systemName: "plus")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(width: 28, height: 28)
                    .background(Color.clear)
                    .clipShape(Circle())
                    .overlay(
                        Circle().strokeBorder(ChalkTheme.lineStrong, style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                    )
            }
            .buttonStyle(.plain)
            .help("New thread")
        }
        .frame(maxWidth: 900)
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity)
        .frame(height: 54)
        .background(
            ZStack {
                GlassBackground(material: .headerView, cornerRadius: 0, tint: ChalkTheme.bg.opacity(0.80))
            }
        )
        .overlay(alignment: .bottom) {
            Rectangle().fill(ChalkTheme.line).frame(height: 1)
        }
    }
}

private struct ThreadChipView: View {
    let thread: ThreadMeta
    let active: Bool
    let onSelect: () -> Void
    let onEdit: () -> Void
    let onArchive: () -> Void
    @State private var hovering = false

    private var accent: ChalkAccent { thread.accent }

    var body: some View {
        HStack(spacing: 1) {
            Button(action: onSelect) {
                HStack(spacing: 7) {
                    if thread.kind == "build" {
                        Image(systemName: "hammer")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(accent.color)
                    } else {
                        Circle()
                            .fill(accent.color)
                            .frame(width: 6, height: 6)
                    }
                    Text(thread.displayTitle)
                        .font(.chalkSans(12, weight: .semibold))
                        .foregroundStyle(active ? ChalkTheme.ink : ChalkTheme.muted)
                        .lineLimit(1)
                }
                .padding(.leading, 11)
                .padding(.trailing, active ? 4 : 11)
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if active && thread.main != true && thread.kind != "build" {
                Menu {
                    Button("Edit thread…", action: onEdit)
                    Button("Archive thread", role: .destructive, action: onArchive)
                } label: {
                    Image(systemName: "ellipsis")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(width: 22, height: 24)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .frame(width: 22)
                .padding(.trailing, 3)
            }
        }
        .background(
            Capsule()
                .fill(active ? ChalkTheme.panel2 : (hovering ? ChalkTheme.panel : Color.clear))
        )
        .overlay(
            Capsule()
                .strokeBorder(active ? ChalkTheme.line : Color.clear, lineWidth: 1)
        )
        .onHover { hovering = $0 }
        .contextMenu {
            if thread.main != true && thread.kind != "build" {
                Button("Edit thread…", action: onEdit)
                Divider()
                Button("Archive thread", role: .destructive, action: onArchive)
            }
        }
    }
}

// MARK: - Empty state

private struct EmptyChatView: View {
    let thread: ThreadMeta

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ChalkMarkView(size: 54)
                .padding(.bottom, 22)
            Text(thread.main == true ? "What’s on your mind?" : thread.displayTitle)
                .font(.chalkSerif(40, weight: .semibold))
                .tracking(-1.3)
                .foregroundStyle(ChalkTheme.ink)
            if thread.main != true, thread.kind != "build", let purpose = thread.purpose?.nilIfEmpty {
                Text(purpose)
                    .font(.chalkSans(14))
                    .lineSpacing(4)
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: 560, alignment: .leading)
                    .padding(.top, 12)
            }
        }
        .frame(maxWidth: 700, alignment: .leading)
        .padding(.leading, 4)
    }
}

// MARK: - Suggestions

private struct SuggestionsRow: View {
    let onPick: (String) -> Void

    private let suggestions: [(String, String)] = [
        ("Plan my day", "Plan my day"),
        ("What’s on this week?", "What’s on this week?"),
        ("Remind me to…", "Remind me to "),
        ("Remember that…", "Remember that "),
        ("Look something up", "Search the web for "),
    ]

    var body: some View {
        FlowLayout(spacing: 6, lineSpacing: 6) {
            ForEach(Array(suggestions.enumerated()), id: \.offset) { _, suggestion in
                Button {
                    onPick(suggestion.1)
                } label: {
                    Text(suggestion.0)
                        .font(.chalkSans(11, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                        .padding(.horizontal, 11)
                        .padding(.vertical, 6)
                        .background(Color.clear)
                        .clipShape(Capsule())
                        .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }
        }
    }
}

// MARK: - Message row

private struct ChatMessageRow: View {
    let message: ChatMessage
    let isLast: Bool
    let canAnswer: Bool
    let onAction: (String) -> Void
    let onAsk: (String) -> Void

    var body: some View {
        if message.role == "divider" {
            HStack(spacing: 13) {
                Rectangle().fill(ChalkTheme.line).frame(height: 1)
                Text((message.content.nilIfEmpty ?? "New topic").uppercased())
                    .font(.chalkSans(8.5, weight: .bold))
                    .tracking(1.25)
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(1)
                Rectangle().fill(ChalkTheme.line).frame(height: 1)
            }
            .padding(.vertical, 22)
        } else if message.role == "user" {
            userRow
        } else {
            assistantRow
        }
    }

    private var userRow: some View {
        HStack(alignment: .top, spacing: 0) {
            Spacer(minLength: 90)
            VStack(alignment: .trailing, spacing: 8) {
                if let images = message.images, !images.isEmpty {
                    MessageImageStrip(images: images)
                }
                if let text = message.content.nilIfEmpty {
                    MarkdownView(raw: text, size: 14.5, color: Color(hex: 0xeeece6))
                        .padding(.horizontal, 15)
                        .padding(.vertical, 11)
                        .background(ChalkTheme.panel3)
                        .clipShape(RoundedRectangle(cornerRadius: 19, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 19, style: .continuous)
                                .strokeBorder(Color.white.opacity(0.06), lineWidth: 1)
                        )
                }
                Text(ChalkFormat.messageTime(epoch: message.at))
                    .font(.chalkSans(9.5, weight: .medium))
                    .foregroundStyle(ChalkTheme.faint)
            }
            .frame(maxWidth: 620, alignment: .trailing)
        }
        .padding(.bottom, 24)
    }

    private var assistantRow: some View {
        HStack(alignment: .top, spacing: 10) {
            ChalkMarkView(size: 26)
                .padding(.top, 21)
                .opacity(0.92)

            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 7) {
                    Text(message.proactive == true ? "A note from Chalk" : "Chalk")
                        .font(.chalkSans(9, weight: .bold))
                        .tracking(1.1)
                        .textCase(.uppercase)
                        .foregroundStyle(message.proactive == true ? ChalkTheme.mint : ChalkTheme.muted)
                    Text(ChalkFormat.messageTime(epoch: message.at))
                        .font(.chalkSans(9.5, weight: .medium))
                        .foregroundStyle(ChalkTheme.faint)
                }

                VStack(alignment: .leading, spacing: 14) {
                    content
                    if let actions = message.actions, !actions.isEmpty {
                        MessageActionsView(actions: actions, canAnswer: canAnswer && isLast, onAnswer: onAsk)
                    }
                    ForEach(Array((message.actions ?? []).compactMap { $0.kind == "app_proposal" ? $0.proposal : nil }.enumerated()), id: \.offset) { _, proposal in
                        ProposalCardView(proposal: proposal, compact: true)
                    }
                    if message.stopped == true {
                        Text("Stopped")
                            .font(.chalkSans(8.5, weight: .bold))
                            .tracking(0.9)
                            .textCase(.uppercase)
                            .foregroundStyle(ChalkTheme.muted)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3)
                            .background(ChalkTheme.panel2)
                            .clipShape(Capsule())
                            .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
                    }
                }
                .padding(message.proactive == true ? 17 : 0)
                .background {
                    if message.proactive == true {
                        RoundedRectangle(cornerRadius: 20, style: .continuous)
                            .fill(
                                LinearGradient(
                                    colors: [ChalkTheme.mint.opacity(0.045), ChalkTheme.panel],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 20, style: .continuous)
                                    .strokeBorder(ChalkTheme.mint.opacity(0.16), lineWidth: 1)
                            )
                    }
                }

                if message.proactive == true {
                    EmptyView()
                }
            }
            .frame(maxWidth: 760, alignment: .leading)
            Spacer(minLength: 24)
        }
        .padding(.bottom, 26)
    }

    @ViewBuilder
    private var content: some View {
        if let segments = message.segments, !segments.isEmpty {
            VStack(alignment: .leading, spacing: 14) {
                ForEach(Array(segments.enumerated()), id: \.offset) { _, segment in
                    if segment.type == "today" {
                        TodayChatCard(segment: segment)
                    } else if segment.type == "panel", let panel = segment.panel {
                        PanelCardView(panel: panel, onAction: onAction)
                    } else if let text = segment.text?.nilIfEmpty {
                        MarkdownView(raw: text)
                    }
                }
            }
        } else if let text = message.content.nilIfEmpty {
            MarkdownView(raw: text)
        }
    }
}

// MARK: - Typing dots

private struct TypingDots: View {
    @State private var active = false

    var body: some View {
        HStack(spacing: 3) {
            ForEach(0..<3, id: \.self) { index in
                Circle()
                    .fill(ChalkTheme.muted)
                    .frame(width: 3.5, height: 3.5)
                    .opacity(active ? 0.9 : 0.35)
                    .offset(y: active ? -2 : 0)
                    .animation(
                        .easeInOut(duration: 0.9)
                            .repeatForever(autoreverses: true)
                            .delay(Double(index) * 0.14),
                        value: active
                    )
            }
        }
        .onAppear { active = true }
        .accessibilityHidden(true)
    }
}

// MARK: - Composer text view

private struct ComposerTextView: NSViewRepresentable {
    @Binding var text: String
    @Binding var height: CGFloat
    let onSend: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(self)
    }

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = false
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        scroll.documentView = context.coordinator.textView
        context.coordinator.textView.onSend = onSend
        return scroll
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.parent = self
        context.coordinator.textView.onSend = onSend
        if context.coordinator.textView.string != text {
            context.coordinator.textView.string = text
            context.coordinator.resize()
        }
        if !context.coordinator.didFocus, scrollView.window != nil {
            context.coordinator.didFocus = true
            DispatchQueue.main.async {
                scrollView.window?.makeFirstResponder(context.coordinator.textView)
            }
        }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var parent: ComposerTextView
        var didFocus = false
        let textView = SendTextView()

        init(_ parent: ComposerTextView) {
            self.parent = parent
            super.init()
            textView.delegate = self
            textView.frame = NSRect(x: 0, y: 0, width: 100, height: 34)
            textView.drawsBackground = false
            textView.isRichText = false
            textView.font = NSFont.systemFont(ofSize: 14.5)
            textView.textColor = NSColor(ChalkTheme.ink)
            textView.insertionPointColor = NSColor(ChalkTheme.mint)
            textView.textContainerInset = NSSize(width: 0, height: 5)
            textView.isVerticallyResizable = true
            textView.isHorizontallyResizable = false
            textView.autoresizingMask = [.width]
            textView.textContainer?.widthTracksTextView = true
            textView.textContainer?.lineFragmentPadding = 0
            textView.allowsUndo = true
            textView.isAutomaticQuoteSubstitutionEnabled = false
            textView.isAutomaticDashSubstitutionEnabled = false
            textView.isAutomaticTextReplacementEnabled = false
            textView.minSize = NSSize(width: 0, height: 30)
            textView.maxSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        }

        func textDidChange(_ notification: Notification) {
            parent.text = textView.string
            resize()
        }

        func resize() {
            guard let layoutManager = textView.layoutManager,
                  let container = textView.textContainer else { return }
            layoutManager.ensureLayout(for: container)
            let used = layoutManager.usedRect(for: container).height + textView.textContainerInset.height * 2
            let next = min(148, max(34, ceil(used)))
            if abs(parent.height - next) > 0.5 {
                let value = next
                DispatchQueue.main.async { [weak self] in
                    self?.parent.height = value
                }
            }
        }
    }

    final class SendTextView: NSTextView {
        var onSend: (() -> Void)?

        override func doCommand(by selector: Selector) {
            if selector == #selector(NSResponder.insertNewline(_:)) {
                let flags = NSApp.currentEvent?.modifierFlags ?? []
                if flags.contains(.shift) || flags.contains(.option) {
                    super.doCommand(by: selector)
                } else {
                    onSend?()
                }
                return
            }
            super.doCommand(by: selector)
        }
    }
}

// MARK: - Thread editor

private struct ThreadEditorSheet: View {
    @EnvironmentObject private var store: AppStore
    @Environment(\.dismiss) private var dismiss
    let thread: ThreadMeta?

    @State private var title = ""
    @State private var purpose = ""
    @State private var color: ChalkAccent = .mint
    @State private var saving = false
    @State private var confirmArchive = false

    private var editing: Bool { thread != nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top) {
                Text(editing ? "Edit thread" : "New thread")
                    .font(.chalkSerif(30, weight: .semibold))
                    .tracking(-0.9)
                    .foregroundStyle(ChalkTheme.ink)
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(width: 30, height: 30)
                        .background(ChalkTheme.panel2)
                        .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .strokeBorder(ChalkTheme.line, lineWidth: 1)
                        )
                }
                .buttonStyle(.plain)
            }
            .padding(.bottom, 24)

            VStack(alignment: .leading, spacing: 6) {
                EyebrowText(text: "Name")
                TextField("Name", text: $title)
                    .textFieldStyle(.plain)
                    .chalkField()
            }
            .padding(.bottom, 16)

            VStack(alignment: .leading, spacing: 6) {
                EyebrowText(text: "Purpose")
                TextEditor(text: $purpose)
                    .font(.chalkSans(13))
                    .foregroundStyle(ChalkTheme.ink)
                    .scrollContentBackground(.hidden)
                    .padding(8)
                    .frame(height: 86)
                    .background(ChalkTheme.panel2)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
                    )
            }
            .padding(.bottom, 16)

            VStack(alignment: .leading, spacing: 8) {
                EyebrowText(text: "Accent")
                HStack(spacing: 9) {
                    ForEach(ChalkAccent.allCases, id: \.self) { value in
                        Button {
                            color = value
                        } label: {
                            HStack(spacing: 6) {
                                Circle()
                                    .fill(value.color)
                                    .frame(width: 9, height: 9)
                                Text(value.title)
                                    .font(.chalkSans(11, weight: .semibold))
                                    .foregroundStyle(color == value ? ChalkTheme.ink : ChalkTheme.muted)
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                            .background(color == value ? value.soft : Color.clear)
                            .clipShape(Capsule())
                            .overlay(
                                Capsule()
                                    .strokeBorder(color == value ? value.color.opacity(0.45) : ChalkTheme.line, lineWidth: 1)
                            )
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            .padding(.bottom, 26)

            HStack(spacing: 8) {
                if editing, thread?.main != true {
                    Button("Archive") {
                        confirmArchive = true
                    }
                    .buttonStyle(ChalkButtonStyle(.danger, compact: true))
                }
                Spacer()
                Button("Cancel") { dismiss() }
                    .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                Button(editing ? "Save thread" : "Create thread") {
                    save()
                }
                .buttonStyle(ChalkButtonStyle(.primary, compact: true))
                .disabled(saving || title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(26)
        .frame(width: 540)
        .background(ChalkTheme.panel)
        .onAppear {
            if let thread {
                title = thread.title ?? ""
                purpose = thread.purpose ?? ""
                color = thread.accent
            }
        }
        .confirmationDialog(
            "Archive “\(thread?.displayTitle ?? "this thread")”?",
            isPresented: $confirmArchive
        ) {
            Button("Archive", role: .destructive) {
                if let thread {
                    Task {
                        await store.archiveThread(thread.id)
                        dismiss()
                    }
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func save() {
        let clean = title.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        saving = true
        Task { @MainActor in
            defer { saving = false }
            if let thread {
                let ok = await store.updateThread(thread.id, title: clean, purpose: purpose, color: color)
                if ok { dismiss() }
            } else {
                let created = await store.createThread(title: clean, purpose: purpose, color: color)
                if created != nil { dismiss() }
            }
        }
    }
}

// MARK: - Background

private struct ChatBackground: View {
    var body: some View {
        ZStack {
            ChalkTheme.bg
            RadialGradient(
                colors: [Color.white.opacity(0.022), .clear],
                center: UnitPoint(x: 0.5, y: -0.16),
                startRadius: 10,
                endRadius: 620
            )
        }
        .ignoresSafeArea()
    }
}
