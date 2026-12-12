import AppKit
import SwiftUI

/// The chat input surface. It owns editing and presentation, not message or model state.
public struct ChatComposer: View {
  public enum State: Equatable {
    case ready, sending, streaming, disabled
  }

  @Binding private var text: String
  @Environment(\.isEnabled) private var isEnabled
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceMotion) private var reduceMotion
  @State private var editorFocused = false
  private let placeholder: LocalizedStringKey
  private let state: State
  private let modelName: String?
  private let modelMenu: AnyView?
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
  private let onSend: () -> Void
  private let onStop: () -> Void
  private let onDropFile: ((URL) -> Bool)?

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
    onSend: @escaping () -> Void,
    onStop: @escaping () -> Void = {},
    onDropFile: ((URL) -> Bool)? = nil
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
    self.onSend = onSend
    self.onStop = onStop
    self.onDropFile = onDropFile
  }

  private var hasInput: Bool {
    hasAttachment || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }
  private var editable: Bool { isEnabled && allowsEditing && (state == .ready || state == .streaming) }
  private var canSend: Bool { editable && state == .ready && allowsSend && hasInput }
  private var showsQueueAction: Bool { state == .streaming && queuesWhileStreaming && hasInput }
  private var queueAction: (() -> Void)? { editable && showsQueueAction ? onQueue : nil }

  public var body: some View {
    let shape = RoundedRectangle(
      cornerRadius: usesGlass ? 22 : ChatMetrics.composerRadius, style: .continuous
    )
    VStack(spacing: 5) {
      ZStack(alignment: .topLeading) {
        ComposerEditor(
          text: $text, focused: $editorFocused, editable: editable,
          focusOnAppear: focusOnAppear, returnSends: returnSends,
          send: editable && onAcceptSuggestion != nil ? onAcceptSuggestion
            : (showsQueueAction ? queueAction : (canSend ? onSend : nil)),
          queue: queueAction,
          stop: isEnabled && state == .streaming ? onStop : nil,
          dropFile: editable && allowsAttachment ? onDropFile : nil
        )
        if text.isEmpty {
          Text(placeholder)
            .font(.system(size: 14))
            .foregroundStyle(ChatPalette.secondaryText)
            .allowsHitTesting(false)
            .accessibilityHidden(true)
        }
      }
      .frame(height: 46)
      .padding(.horizontal, 14)
      .padding(.top, 11)

      if let attachmentShelf { attachmentShelf.padding(.horizontal, 14) }

      HStack(spacing: 5) {
        if let onAttach {
          Button(action: onAttach) {
            Image(systemName: "plus")
              .font(.system(size: 14, weight: .medium))
              .frame(width: 28, height: 28)
          }
          .buttonStyle(ComposerToolStyle())
          .help("Add attachment")
          .accessibilityLabel("Add attachment")
          .disabled(!editable || !allowsAttachment)
        }
        if let workspaceName {
          context(workspaceName, icon: "folder", help: "Workspace", action: onChooseWorkspace)
        }
        if let modelMenu {
          modelMenu
        } else if let modelName {
          context(modelName, icon: "cpu", help: "Model", action: onChooseModel)
        }
        Spacer(minLength: 4)
        if showsQueueAction { stopButton }
        ZStack { primaryAction }
        .frame(width: 30, height: 30)
        .animation(usesGlass && !reduceMotion ? ChatMotion.transition : nil, value: state)
      }
      .padding(.horizontal, usesGlass ? 10 : 8)
      .padding(.bottom, usesGlass ? 10 : 8)
    }
    .background {
      if !usesGlass { shape.fill(ChatPalette.surface) }
    }
    .chatGlass(in: shape)
    .overlay {
      if editorFocused && editable {
        shape.strokeBorder(ChatPalette.focus).allowsHitTesting(false)
      } else if !usesGlass {
        shape.strokeBorder(ChatPalette.separator).allowsHitTesting(false)
      }
    }
  }

  @ViewBuilder private func context(
    _ value: String, icon: String, help: LocalizedStringKey, action: (() -> Void)?
  ) -> some View {
    let content = HStack(spacing: 5) {
      Image(systemName: icon)
        .accessibilityHidden(true)
      Text(verbatim: value).lineLimit(1)
      if action != nil {
        Image(systemName: "chevron.down")
          .font(.system(size: 8, weight: .semibold))
          .accessibilityHidden(true)
      }
    }
    .font(.system(size: 11, weight: .medium))
    .padding(.horizontal, 7)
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
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(help)
        .accessibilityValue(Text(verbatim: value))
        .help(help)
    }
  }

  private var actionTransition: AnyTransition {
    usesGlass && !reduceMotion ? .scale(scale: 0.92).combined(with: .opacity) : .identity
  }

  @ViewBuilder private var primaryAction: some View {
    switch state {
    case .sending:
      ProgressView()
        .controlSize(.small)
        .frame(width: 30, height: 30)
        .background(ChatPalette.mutedSurface, in: primaryShape)
        .accessibilityLabel("Sending message")
        .transition(actionTransition)
    case .streaming:
      if showsQueueAction {
        Button { queueAction?() } label: {
          symbol("text.badge.plus", tint: queueAction != nil ? ChatPalette.onAction : ChatPalette.secondaryText,
            fill: queueAction != nil ? ChatPalette.action : ChatPalette.mutedSurface)
        }
        .buttonStyle(ComposerPrimaryStyle())
        .help("Queue message (Return or Tab in editor)")
        .accessibilityLabel("Queue message")
        .disabled(queueAction == nil)
        .transition(actionTransition)
      } else {
        stopButton.transition(actionTransition)
      }
    case .ready, .disabled:
      Button(action: onSend) {
        symbol(
          "arrow.up", tint: canSend ? ChatPalette.onAction : ChatPalette.secondaryText,
          fill: canSend ? ChatPalette.action : ChatPalette.mutedSurface
        )
      }
      .buttonStyle(ComposerPrimaryStyle())
      .help(returnSends ? Text("Send message (Return in editor)") : Text("Send message (⌘↩ in editor)"))
      .accessibilityLabel("Send message")
      .disabled(!canSend)
      .transition(actionTransition)
    }
  }

  private var stopButton: some View {
    Button(action: onStop) {
      symbol("stop.fill", tint: ChatPalette.text, fill: ChatPalette.mutedSurface)
        .overlay(primaryShape.strokeBorder(ChatPalette.separator).allowsHitTesting(false))
    }
    .buttonStyle(ComposerPrimaryStyle())
    .help("Stop generation (Esc in editor)")
    .accessibilityLabel("Stop generation")
  }

  private var primaryShape: RoundedRectangle {
    RoundedRectangle(cornerRadius: usesGlass ? 15 : 7, style: .continuous)
  }

  private func symbol(_ name: String, tint: Color, fill: Color) -> some View {
    Image(systemName: name)
      .font(.system(size: 13, weight: .semibold))
      .foregroundStyle(tint)
      .frame(width: 30, height: 30)
      .background(fill, in: primaryShape)
  }
}

private struct ComposerPrimaryStyle: ButtonStyle {
  @ChatUsesGlass private var usesGlass
  @Environment(\.accessibilityReduceMotion) private var reduceMotion

  func makeBody(configuration: Configuration) -> some View {
    let animated = usesGlass && !reduceMotion
    return configuration.label
      .opacity(configuration.isPressed ? 0.82 : 1)
      .scaleEffect(animated && configuration.isPressed ? 0.92 : 1)
      .animation(animated ? ChatMotion.control : nil, value: configuration.isPressed)
  }
}

private struct ComposerToolStyle: ButtonStyle {
  func makeBody(configuration: Configuration) -> some View {
    ToolLabel(configuration: configuration)
  }

  private struct ToolLabel: View {
    let configuration: Configuration
    @Environment(\.isEnabled) private var isEnabled
    @ChatUsesGlass private var usesGlass
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    var body: some View {
      let animated = usesGlass && !reduceMotion
      return configuration.label
        .foregroundStyle(isEnabled && hovering ? ChatPalette.text : ChatPalette.secondaryText)
        .background(
          isEnabled && (configuration.isPressed || hovering) ? ChatPalette.mutedSurface : .clear,
          in: RoundedRectangle(cornerRadius: 6)
        )
        .contentShape(Rectangle())
        .scaleEffect(animated && configuration.isPressed ? 0.95 : 1)
        .animation(animated ? ChatMotion.control : nil, value: configuration.isPressed)
        .onHover { hovering = $0 }
    }
  }
}

/// A per-instance AppKit editor keeps native multiline behavior without changing the
/// system scroll-view appearance (SwiftUI's scroll-content background API needs macOS 13).
struct ComposerEditor: NSViewRepresentable {
  @Binding var text: String
  @Binding var focused: Bool
  var editable: Bool
  var focusOnAppear: Bool
  var returnSends: Bool
  var send: (() -> Void)?
  var queue: (() -> Void)?
  var stop: (() -> Void)?
  var dropFile: ((URL) -> Bool)?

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
    editor.textContainerInset = .zero
    editor.textContainer?.lineFragmentPadding = 0
    editor.font = .systemFont(ofSize: 14)
    editor.textColor = .labelColor
    editor.setAccessibilityLabel(NSLocalizedString("Message", comment: "Chat text editor"))
    editor.delegate = context.coordinator
    editor.focusChanged = { [weak coordinator = context.coordinator] value in
      DispatchQueue.main.async { [weak coordinator] in coordinator?.parent.focused = value }
    }
    return scroll
  }

  func updateNSView(_ scroll: NSScrollView, context: Context) {
    context.coordinator.parent = self
    guard let editor = scroll.documentView as? EditorView else { return }
    editor.isEditable = editable
    if editor.string != text, !editor.hasMarkedText() { editor.string = text }
    editor.send = send
    editor.queue = queue
    editor.stop = stop
    editor.dropFile = dropFile
    editor.returnSends = returnSends
  }

  static func dismantleNSView(_ scroll: NSScrollView, coordinator: Coordinator) {
    guard let editor = scroll.documentView as? EditorView else { return }
    editor.stop = nil
    editor.dropFile = nil
  }

  final class Coordinator: NSObject, NSTextViewDelegate {
    var parent: ComposerEditor

    init(parent: ComposerEditor) { self.parent = parent }

    func textDidChange(_ notification: Notification) {
      guard let editor = notification.object as? EditorView else { return }
      parent.text = editor.string
    }
  }

  final class EditorView: NSTextView {
    var send: (() -> Void)?
    var queue: (() -> Void)?
    var stop: (() -> Void)? {
      didSet { updateStopMonitor() }
    }
    var dropFile: ((URL) -> Bool)?
    var focusChanged: ((Bool) -> Void)?
    var focusOnMoveToWindow = false
    var returnSends = false
    private var stopMonitor: Any?

    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      updateStopMonitor()
      if focusOnMoveToWindow, window != nil {
        focusOnMoveToWindow = false
        DispatchQueue.main.async { [weak self] in
          guard let self, self.isEditable else { return }
          self.window?.makeFirstResponder(self)
        }
      }
    }

    private func updateStopMonitor() {
      if stop == nil || window == nil {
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

    private static let fileDragTypes: [NSPasteboard.PasteboardType] =
      [.fileURL, .init("NSFilenamesPboardType")]
        + NSFilePromiseReceiver.readableDraggedTypes.map { .init($0) }

    override var acceptableDragTypes: [NSPasteboard.PasteboardType] {
      let standard = super.acceptableDragTypes
      return standard + Self.fileDragTypes.filter { !standard.contains($0) }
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
