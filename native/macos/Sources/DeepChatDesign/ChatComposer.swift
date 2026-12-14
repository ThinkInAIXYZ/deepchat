import AppKit
import SwiftUI

public enum ComposerNavigationKey: Equatable, Sendable {
  case up, down, accept, dismiss
}

/// Auto-growing tactile macOS composer with crisp contrast, clipboard image paste, and drag-over feedback.
public struct ChatComposer: View {
  public enum State: Equatable {
    case ready, sending, streaming, disabled
  }

  @Binding private var text: String
  @Environment(\.isEnabled) private var isEnabled
  @Environment(\.chatFontScale) private var fontScale
  @Environment(\.chatIsChinese) private var isChinese
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var editorFocused = false
  @State private var editorHeight: CGFloat = 44
  @State private var isDragTargeted = false

  private let placeholder: LocalizedStringKey
  private let state: State
  private let modelName: String?
  private let modelMenu: AnyView?
  private let trailingAccessory: AnyView?
  private let focusOnAppear: Bool
  private let returnSends: Bool
  private let workspaceName: String?
  private let allowsEditing: Bool
  private let hasAttachment: Bool
  private let allowsSend: Bool
  private let attachmentShelf: AnyView?
  private let allowsAttachment: Bool
  private let onAttach: (() -> Void)?
  private let queuesWhileStreaming: Bool
  private let onQueue: (() -> Void)?
  private let onChooseModel: (() -> Void)?
  private let onChooseWorkspace: (() -> Void)?
  private let onAcceptSuggestion: (() -> Void)?
  private let onSuggestionKey: ((ComposerNavigationKey) -> Bool)?
  private let onSend: () -> Void
  private let onStop: () -> Void
  private let onDropFile: ((URL) -> Bool)?
  private let onPasteImage: ((NSImage) -> Bool)?

  public init(
    text: Binding<String>,
    placeholder: LocalizedStringKey = "Message DeepChat",
    state: State = .ready,
    modelName: String? = nil,
    modelMenu: AnyView? = nil,
    focusOnAppear: Bool = false,
    returnSends: Bool = false,
    workspaceName: String? = nil,
    allowsEditing: Bool = true,
    hasAttachment: Bool = false,
    allowsSend: Bool = true,
    attachmentShelf: AnyView? = nil,
    allowsAttachment: Bool = true,
    onAttach: (() -> Void)? = nil,
    queuesWhileStreaming: Bool = false,
    onQueue: (() -> Void)? = nil,
    onChooseModel: (() -> Void)? = nil,
    onChooseWorkspace: (() -> Void)? = nil,
    onAcceptSuggestion: (() -> Void)? = nil,
    onSuggestionKey: ((ComposerNavigationKey) -> Bool)? = nil,
    onSend: @escaping () -> Void,
    onStop: @escaping () -> Void = {},
    onDropFile: ((URL) -> Bool)? = nil,
    onPasteImage: ((NSImage) -> Bool)? = nil,
    trailingAccessory: AnyView? = nil
  ) {
    _text = text
    self.placeholder = placeholder
    self.state = state
    self.modelName = modelName
    self.modelMenu = modelMenu
    self.focusOnAppear = focusOnAppear
    self.returnSends = returnSends
    self.workspaceName = workspaceName
    self.allowsEditing = allowsEditing
    self.hasAttachment = hasAttachment
    self.allowsSend = allowsSend
    self.attachmentShelf = attachmentShelf
    self.allowsAttachment = allowsAttachment
    self.onAttach = onAttach
    self.queuesWhileStreaming = queuesWhileStreaming
    self.onQueue = onQueue
    self.onChooseModel = onChooseModel
    self.onChooseWorkspace = onChooseWorkspace
    self.onAcceptSuggestion = onAcceptSuggestion
    self.onSuggestionKey = onSuggestionKey
    self.onSend = onSend
    self.onStop = onStop
    self.onDropFile = onDropFile
    self.onPasteImage = onPasteImage
    self.trailingAccessory = trailingAccessory
  }

  private var hasInput: Bool {
    hasAttachment || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }
  private var editable: Bool { isEnabled && allowsEditing && (state == .ready || state == .streaming) }
  private var canSend: Bool { editable && state == .ready && allowsSend && hasInput }
  private var showsQueueAction: Bool { state == .streaming && queuesWhileStreaming && hasInput }
  private var queueAction: (() -> Void)? { editable && showsQueueAction ? onQueue : nil }

  public var body: some View {
    let shape = RoundedRectangle(cornerRadius: ChatMetrics.composerRadius, style: .continuous)
    VStack(spacing: 6) {
      if let attachmentShelf {
        attachmentShelf
          .padding(.horizontal, 14)
          .padding(.top, 10)
      }

      ZStack(alignment: .topLeading) {
        ComposerEditor(
          text: $text,
          focused: $editorFocused,
          measuredHeight: $editorHeight,
          isDragTargeted: $isDragTargeted,
          fontSize: 14 * fontScale,
          editable: editable,
          focusOnAppear: focusOnAppear,
          returnSends: returnSends,
          send: editable && onAcceptSuggestion != nil ? onAcceptSuggestion
            : (showsQueueAction ? queueAction : (canSend ? onSend : nil)),
          queue: queueAction,
          stop: isEnabled && state == .streaming ? onStop : nil,
          suggestionKey: editable ? onSuggestionKey : nil,
          dropFile: editable && allowsAttachment ? onDropFile : nil,
          pasteImage: editable && allowsAttachment ? onPasteImage : nil
        )
        if text.isEmpty {
          Text(placeholder)
            .font(.system(size: 14 * fontScale))
            .foregroundStyle(ChatPalette.tertiaryText)
            .padding(.top, 3)
            .padding(.leading, 1)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
      }
      .frame(height: min(max(editorHeight, 52), 200))
      .padding(.horizontal, 15)
      .padding(.top, attachmentShelf == nil ? 12 : 4)
      .animation(reduceMotion ? nil : .easeOut(duration: 0.12), value: editorHeight)

      HStack(spacing: 6) {
        if let onAttach {
          Button(action: onAttach) {
            Image(systemName: "plus")
              .font(.system(size: 13.5, weight: .medium))
              .frame(width: 28, height: 28)
          }
          .buttonStyle(ComposerToolStyle(circular: true))
          .help(isChinese ? "添加附件（支持粘贴或拖拽文件）" : "Add attachment (or paste/drop a file)")
          .accessibilityLabel(isChinese ? "添加附件" : "Add attachment")
          .disabled(!editable || !allowsAttachment)
        }
        if let modelMenu {
          modelMenu
        } else if let modelName {
          context(modelName, icon: "cpu", help: "Model", action: onChooseModel)
        }
        if let workspaceName {
          context(workspaceName, icon: "folder", help: "Workspace", action: onChooseWorkspace)
        }
        Spacer(minLength: 6)
        if let trailingAccessory {
          trailingAccessory
        }
        if showsQueueAction { stopButton }
        ZStack { primaryAction }
          .frame(width: 30, height: 30)
          .animation(!reduceMotion ? ChatMotion.transition : nil, value: state)
      }
      .padding(.horizontal, 10)
      .padding(.bottom, 9)
    }
    .background(ChatPalette.surface, in: shape)
    .overlay {
      shape
        .strokeBorder(
          editorFocused && editable ? ChatPalette.secondaryText.opacity(0.65) : ChatPalette.subtleBorder,
          lineWidth: editorFocused && editable ? 1.25 : 1
        )
        .allowsHitTesting(false)
    }
    .shadow(color: ChatPalette.subtleShadow, radius: 6, y: 2)
    .overlay {
      if isDragTargeted {
        ZStack {
          shape.fill(Color.accentColor.opacity(0.08))
          shape.strokeBorder(Color.accentColor, style: StrokeStyle(lineWidth: 2, dash: [6, 4]))
          Label(isChinese ? "松开以附加文件" : "Drop file to attach", systemImage: "paperclip.badge.ellipsis")
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(Color.accentColor)
            .padding(.horizontal, 14)
            .padding(.vertical, 7)
            .background(ChatPalette.elevatedSurface, in: Capsule())
            .overlay { Capsule().strokeBorder(Color.accentColor.opacity(0.35), lineWidth: 1) }
        }
        .allowsHitTesting(false)
        .transition(.opacity)
      }
    }
    .animation(reduceMotion ? nil : ChatMotion.hover, value: editorFocused)
    .animation(reduceMotion ? nil : ChatMotion.hover, value: isDragTargeted)
  }

  @ViewBuilder private func context(
    _ value: String, icon: String, help: LocalizedStringKey, action: (() -> Void)?
  ) -> some View {
    let content = HStack(spacing: 5) {
      Image(systemName: icon)
        .font(.system(size: 11, weight: .medium))
        .accessibilityHidden(true)
      Text(verbatim: value).lineLimit(1)
      if action != nil {
        Image(systemName: "chevron.down")
          .font(.system(size: 8, weight: .bold))
          .opacity(0.75)
          .accessibilityHidden(true)
      }
    }
    .font(.system(size: 11.5, weight: .medium))
    .padding(.horizontal, 9)
    .frame(height: 28)
    if let action {
      Button(action: action) { content }
        .buttonStyle(ComposerToolStyle())
        .accessibilityLabel(help)
        .accessibilityValue(Text(verbatim: value))
        .help(help)
        .disabled(!editable)
    } else {
      content
        .foregroundStyle(ChatPalette.secondaryText)
        .background(ChatPalette.mutedSurface, in: Capsule())
        .overlay { Capsule().strokeBorder(ChatPalette.subtleBorder, lineWidth: 0.75) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(help)
        .accessibilityValue(Text(verbatim: value))
        .help(help)
    }
  }

  private var actionTransition: AnyTransition {
    !reduceMotion ? .scale(scale: 0.88).combined(with: .opacity) : .identity
  }

  @ViewBuilder private var primaryAction: some View {
    switch state {
    case .sending:
      ProgressView()
        .controlSize(.small)
        .frame(width: 30, height: 30)
        .background(ChatPalette.mutedSurface, in: Circle())
        .accessibilityLabel(isChinese ? "正在发送" : "Sending message")
        .transition(actionTransition)
    case .streaming:
      if showsQueueAction {
        Button { queueAction?() } label: {
          symbol(
            "text.badge.plus",
            tint: queueAction != nil ? ChatPalette.onAction : ChatPalette.secondaryText,
            fill: queueAction != nil ? ChatPalette.action : ChatPalette.mutedSurface
          )
        }
        .buttonStyle(ComposerPrimaryStyle())
        .help(isChinese ? "加入发送队列（回车或 Tab）" : "Queue message (Return or Tab in editor)")
        .accessibilityLabel(isChinese ? "加入发送队列" : "Queue message")
        .disabled(queueAction == nil)
        .transition(actionTransition)
      } else {
        stopButton.transition(actionTransition)
      }
    case .ready, .disabled:
      Button(action: onSend) {
        symbol(
          "arrow.up",
          tint: canSend ? ChatPalette.onAction : ChatPalette.tertiaryText,
          fill: canSend ? ChatPalette.action : ChatPalette.mutedSurface
        )
      }
      .buttonStyle(ComposerPrimaryStyle())
      .help(returnSends
        ? (isChinese ? "发送消息（Enter）" : "Send message (Return in editor)")
        : (isChinese ? "发送消息（⌘↩）" : "Send message (⌘↩ in editor)"))
      .accessibilityLabel(isChinese ? "发送消息" : "Send message")
      .disabled(!canSend)
      .transition(actionTransition)
    }
  }

  private var stopButton: some View {
    Button(action: onStop) {
      symbol("stop.fill", tint: ChatPalette.text, fill: ChatPalette.mutedSurface)
        .overlay(Circle().strokeBorder(ChatPalette.separator, lineWidth: 1).allowsHitTesting(false))
    }
    .buttonStyle(ComposerPrimaryStyle())
    .help(isChinese ? "停止生成（Esc）" : "Stop generation (Esc in editor)")
    .accessibilityLabel(isChinese ? "停止生成" : "Stop generation")
  }

  private func symbol(_ name: String, tint: Color, fill: Color) -> some View {
    Image(systemName: name)
      .font(.system(size: 12.5, weight: .bold))
      .foregroundStyle(tint)
      .frame(width: 30, height: 30)
      .background(fill, in: Circle())
  }
}

private struct ComposerPrimaryStyle: ButtonStyle {
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .opacity(configuration.isPressed ? 0.85 : 1)
      .scaleEffect(!reduceMotion && configuration.isPressed ? 0.91 : 1)
      .animation(!reduceMotion ? ChatMotion.control : nil, value: configuration.isPressed)
  }
}

private struct ComposerToolStyle: ButtonStyle {
  var circular = false

  func makeBody(configuration: Configuration) -> some View {
    ToolLabel(configuration: configuration, circular: circular)
  }

  private struct ToolLabel: View {
    let configuration: Configuration
    let circular: Bool
    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    var body: some View {
      configuration.label
        .foregroundStyle(isEnabled && hovering ? ChatPalette.text : ChatPalette.secondaryText)
        .background {
          if circular {
            Circle().fill(isEnabled && (configuration.isPressed || hovering) ? ChatPalette.hoverFill : ChatPalette.mutedSurface.opacity(0.75))
          } else {
            Capsule().fill(isEnabled && (configuration.isPressed || hovering) ? ChatPalette.hoverFill : ChatPalette.mutedSurface.opacity(0.75))
          }
        }
        .overlay {
          if circular {
            Circle().strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
          } else {
            Capsule().strokeBorder(ChatPalette.subtleBorder.opacity(0.8), lineWidth: 0.75)
          }
        }
        .contentShape(Capsule())
        .scaleEffect(!reduceMotion && configuration.isPressed ? 0.94 : 1)
        .animation(!reduceMotion ? ChatMotion.control : nil, value: configuration.isPressed)
        .opacity(isEnabled ? 1 : 0.45)
        .onHover { hovering = $0 }
    }
  }
}

/// A per-instance AppKit editor keeps native multiline & IME behavior while auto-measuring content height.
struct ComposerEditor: NSViewRepresentable {
  @Binding var text: String
  @Binding var focused: Bool
  @Binding var measuredHeight: CGFloat
  @Binding var isDragTargeted: Bool
  var fontSize: CGFloat = 14
  var editable: Bool
  var focusOnAppear: Bool
  var returnSends: Bool
  var send: (() -> Void)?
  var queue: (() -> Void)?
  var stop: (() -> Void)?
  var suggestionKey: ((ComposerNavigationKey) -> Bool)?
  var dropFile: ((URL) -> Bool)?
  var pasteImage: ((NSImage) -> Bool)?

  func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

  func makeNSView(context: Context) -> NSScrollView {
    let scroll = EditorView.scrollableTextView()
    guard let editor = scroll.documentView as? EditorView else { return scroll }
    editor.focusOnMoveToWindow = focusOnAppear
    editor.isRichText = false
    editor.importsGraphics = false
    editor.allowsUndo = true
    editor.isAutomaticQuoteSubstitutionEnabled = false
    editor.isAutomaticDashSubstitutionEnabled = false
    editor.drawsBackground = false
    scroll.drawsBackground = false
    scroll.autohidesScrollers = true
    scroll.hasVerticalScroller = true
    editor.textContainerInset = NSSize(width: 0, height: 3)
    editor.textContainer?.lineFragmentPadding = 0
    editor.font = .systemFont(ofSize: fontSize)
    editor.textColor = .labelColor
    editor.setAccessibilityLabel(NSLocalizedString("Message", comment: "Chat text editor"))
    editor.delegate = context.coordinator
    editor.focusChanged = { [weak coordinator = context.coordinator] value in
      DispatchQueue.main.async { [weak coordinator] in coordinator?.parent.focused = value }
    }
    editor.dragHighlightChanged = { [weak coordinator = context.coordinator] value in
      DispatchQueue.main.async { [weak coordinator] in coordinator?.parent.isDragTargeted = value }
    }
    editor.heightChanged = { [weak coordinator = context.coordinator] value in
      DispatchQueue.main.async { [weak coordinator] in
        guard let coordinator else { return }
        if abs(coordinator.parent.measuredHeight - value) > 0.5 {
          coordinator.parent.measuredHeight = value
        }
      }
    }
    return scroll
  }

  func updateNSView(_ scroll: NSScrollView, context: Context) {
    context.coordinator.parent = self
    guard let editor = scroll.documentView as? EditorView else { return }
    editor.isEditable = editable
    if abs((editor.font?.pointSize ?? 14) - fontSize) > 0.25 {
      editor.font = .systemFont(ofSize: fontSize)
      editor.recomputeContentHeight()
    }
    if editor.string != text, !editor.hasMarkedText() {
      editor.string = text
      editor.recomputeContentHeight()
    }
    editor.send = send
    editor.queue = queue
    editor.stop = stop
    editor.suggestionKey = suggestionKey
    editor.dropFile = dropFile
    editor.pasteImage = pasteImage
    editor.returnSends = returnSends
  }

  static func dismantleNSView(_ scroll: NSScrollView, coordinator: Coordinator) {
    guard let editor = scroll.documentView as? EditorView else { return }
    editor.stop = nil
    editor.suggestionKey = nil
    editor.dropFile = nil
    editor.pasteImage = nil
  }

  final class Coordinator: NSObject, NSTextViewDelegate {
    var parent: ComposerEditor

    init(parent: ComposerEditor) { self.parent = parent }

    func textDidChange(_ notification: Notification) {
      guard let editor = notification.object as? EditorView else { return }
      parent.text = editor.string
      editor.recomputeContentHeight()
    }
  }

  final class EditorView: NSTextView {
    var send: (() -> Void)?
    var queue: (() -> Void)?
    var stop: (() -> Void)? {
      didSet { updateStopMonitor() }
    }
    var suggestionKey: ((ComposerNavigationKey) -> Bool)? {
      didSet { updateStopMonitor() }
    }
    var dropFile: ((URL) -> Bool)?
    var pasteImage: ((NSImage) -> Bool)?
    var focusChanged: ((Bool) -> Void)?
    var dragHighlightChanged: ((Bool) -> Void)?
    var heightChanged: ((CGFloat) -> Void)?
    var focusOnMoveToWindow = false
    var returnSends = false
    private var stopMonitor: Any?

    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      updateStopMonitor()
      recomputeContentHeight()
      if focusOnMoveToWindow, window != nil {
        focusOnMoveToWindow = false
        DispatchQueue.main.async { [weak self] in
          guard let self, self.isEditable else { return }
          self.window?.makeFirstResponder(self)
        }
      }
    }

    override func setFrameSize(_ newSize: NSSize) {
      super.setFrameSize(newSize)
      recomputeContentHeight()
    }

    func recomputeContentHeight() {
      guard let layoutManager, let textContainer else { return }
      layoutManager.ensureLayout(for: textContainer)
      let used = layoutManager.usedRect(for: textContainer).height + textContainerInset.height * 2 + 10
      let clamped = min(max(ceil(used), 44), 200)
      heightChanged?(clamped)
    }

    private func updateStopMonitor() {
      let needsEscapeMonitor = (stop != nil || suggestionKey != nil) && window != nil
      if !needsEscapeMonitor {
        if let stopMonitor { NSEvent.removeMonitor(stopMonitor) }
        stopMonitor = nil
      } else if stopMonitor == nil {
        // SwiftUI can consume Escape before it reaches NSTextView.keyDown.
        // Observe only this app's events, and only handle Escape for this focused editor.
        stopMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
          guard let self, let window = self.window, NSApp.keyWindow === window,
            window.firstResponder === self, event.keyCode == 53,
            self.handleChatShortcut(event) else { return event }
          return nil
        }
      }
    }

    override func becomeFirstResponder() -> Bool {
      let accepted = super.becomeFirstResponder()
      if accepted { focusChanged?(true) }
      return accepted
    }

    override func resignFirstResponder() -> Bool {
      let accepted = super.resignFirstResponder()
      if accepted { focusChanged?(false) }
      return accepted
    }

    override func paste(_ sender: Any?) {
      let pasteboard = NSPasteboard.general
      let hasPlainText = (pasteboard.string(forType: .string)?.isEmpty == false)
      if isEditable, !hasPlainText, let pasteImage,
        let image = NSImage(pasteboard: pasteboard),
        image.isValid, image.size.width > 0, image.size.height > 0,
        pasteImage(image) {
        return
      }
      super.paste(sender)
    }

    private static let fileDragTypes: [NSPasteboard.PasteboardType] =
      [.fileURL, .init("NSFilenamesPboardType")]
        + NSFilePromiseReceiver.readableDraggedTypes.map { .init($0) }

    override var acceptableDragTypes: [NSPasteboard.PasteboardType] {
      let standard = super.acceptableDragTypes
      return standard + Self.fileDragTypes.filter { !standard.contains($0) }
    }

    override func draggingEntered(_ sender: any NSDraggingInfo) -> NSDragOperation {
      if Self.isFileDrag(sender.draggingPasteboard), canAcceptFileDrop(sender) {
        dragHighlightChanged?(true)
        return .copy
      }
      return super.draggingEntered(sender)
    }

    override func draggingExited(_ sender: (any NSDraggingInfo)?) {
      dragHighlightChanged?(false)
      super.draggingExited(sender)
    }

    override func draggingEnded(_ sender: any NSDraggingInfo) {
      dragHighlightChanged?(false)
      super.draggingEnded(sender)
    }

    override func dragOperation(for dragInfo: any NSDraggingInfo,
      type: NSPasteboard.PasteboardType
    ) -> NSDragOperation {
      guard Self.isFileDrag(dragInfo.draggingPasteboard) else {
        return super.dragOperation(for: dragInfo, type: type)
      }
      return canAcceptFileDrop(dragInfo) ? .copy : []
    }

    override func prepareForDragOperation(_ sender: any NSDraggingInfo) -> Bool {
      guard Self.isFileDrag(sender.draggingPasteboard) else {
        return super.prepareForDragOperation(sender)
      }
      return canAcceptFileDrop(sender)
    }

    override func performDragOperation(_ sender: any NSDraggingInfo) -> Bool {
      dragHighlightChanged?(false)
      let pasteboard = sender.draggingPasteboard
      guard Self.isFileDrag(pasteboard) else { return super.performDragOperation(sender) }
      // Only a concrete file URL, never a promise, text fallback or arbitrary URL.
      guard canAcceptFileDrop(sender), let raw = pasteboard.pasteboardItems?.first?.string(forType: .fileURL),
        let url = URL(string: raw), url.isFileURL, url.path.hasPrefix("/"), !url.path.utf8.contains(0),
        url.host == nil || url.host == "" || url.host == "localhost"
      else { return false }
      return dropFile?(url) == true
    }

    private static func isFileDrag(_ pasteboard: NSPasteboard) -> Bool {
      if pasteboard.availableType(from: fileDragTypes) != nil { return true }
      // Do not let AppKit insert an alternate path representation for a file URL.
      return pasteboard.string(forType: .URL)?.lowercased().hasPrefix("file:") == true
    }

    private func canAcceptFileDrop(_ sender: any NSDraggingInfo) -> Bool {
      guard isEditable, dropFile != nil, sender.draggingSourceOperationMask.contains(.copy),
        let items = sender.draggingPasteboard.pasteboardItems, items.count == 1 else { return false }
      return items[0].types.contains(.fileURL)
    }

    override func keyDown(with event: NSEvent) {
      // Escape is handled by the focused window's event monitor above.
      if event.keyCode != 53, handleChatShortcut(event) { return }
      super.keyDown(with: event)
    }

    func handleChatShortcut(_ event: NSEvent) -> Bool {
      // Let the input method select, commit or cancel its marked text first.
      guard !hasMarkedText() else { return false }
      let modifiers = event.modifierFlags.intersection([.command, .control, .option, .shift])
      if modifiers.isEmpty, let suggestionKey {
        switch event.keyCode {
        case 126: if suggestionKey(.up) { return true }
        case 125: if suggestionKey(.down) { return true }
        case 48, 36, 76: if suggestionKey(.accept) { return true }
        case 53: if suggestionKey(.dismiss) { return true }
        default: break
        }
      }
      switch event.keyCode {
      case 53 where modifiers.isEmpty && stop != nil: stop?()
      case 48 where modifiers.isEmpty && queue != nil: queue?()
      case 36, 76:
        if returnSends && modifiers.isEmpty { send?() }
        else if modifiers == .command, let send { send() }
        else { return false }
      default: return false
      }
      return true
    }
  }
}
