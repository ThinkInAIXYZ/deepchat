import AppKit
import SwiftUI

/// Scopes Find's keyboard commands to its AppKit field editor on macOS 12.
struct ChatFindField: NSViewRepresentable {
  @Binding var text: String
  let focusRequest: UInt64
  let focus: Focus
  let move: (Int) -> Void
  let close: () -> Void

  final class Focus {
    private weak var window: NSWindow?
    private weak var previousView: NSView?

    func capture(in window: NSWindow) {
      self.window = window
      if let editor = window.firstResponder as? NSTextView, editor.isFieldEditor {
        // The shared field editor will be reused by Find; remember its owning control instead.
        previousView = editor.delegate as? NSView
      } else {
        previousView = window.firstResponder as? NSView
      }
    }

    func restore() {
      defer {
        window = nil
        previousView = nil
      }
      guard let window, window.isKeyWindow, let previousView,
        previousView.window === window, !previousView.isHiddenOrHasHiddenAncestor,
        previousView.acceptsFirstResponder, (previousView as? NSControl)?.isEnabled != false
      else { return }
      window.makeFirstResponder(previousView)
    }
  }

  func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

  func makeNSView(context: Context) -> Field {
    let field = Field()
    field.isBezeled = true
    field.bezelStyle = .roundedBezel
    field.usesSingleLineMode = true
    field.font = .systemFont(ofSize: NSFont.systemFontSize)
    let title = AppPreferences.localized("Find in conversation", zh: "在当前对话中查找")
    field.placeholderString = title
    field.setAccessibilityLabel(title)
    field.delegate = context.coordinator
    field.windowChanged = { [weak coordinator = context.coordinator, weak field] in
      guard let field else { return }
      coordinator?.scheduleFocus(field)
    }
    context.coordinator.observeKeys(field)
    return field
  }

  func updateNSView(_ field: Field, context: Context) {
    context.coordinator.parent = self
    let title = AppPreferences.localized("Find in conversation", zh: "在当前对话中查找")
    if field.placeholderString != title {
      field.placeholderString = title
      field.setAccessibilityLabel(title)
    }
    // Never replace the in-progress composition or field-editor selection.
    if field.currentEditor() == nil, field.stringValue != text { field.stringValue = text }
    context.coordinator.scheduleFocus(field)
  }

  static func dismantleNSView(_ field: Field, coordinator: Coordinator) {
    field.windowChanged = nil
    coordinator.stopObservingKeys()
  }

  final class Coordinator: NSObject, NSTextFieldDelegate {
    var parent: ChatFindField
    private var lastFocusRequest: UInt64?
    private var keyMonitor: Any?
    private var detached = false

    init(parent: ChatFindField) { self.parent = parent }

    func scheduleFocus(_ field: Field) {
      guard lastFocusRequest != parent.focusRequest, let window = field.window else { return }
      DispatchQueue.main.async { [weak self, weak field, weak window] in
        guard let self, !detached, let field, let window, field.window === window,
          window.isKeyWindow, lastFocusRequest != parent.focusRequest
        else { return }
        if lastFocusRequest == nil { parent.focus.capture(in: window) }
        lastFocusRequest = parent.focusRequest
        // A repeated Find command should not select inside an active IME composition.
        guard (field.currentEditor() as? NSTextView)?.hasMarkedText() != true else { return }
        field.selectText(nil)
      }
    }

    func controlTextDidChange(_ notification: Notification) {
      guard let field = notification.object as? Field, let editor = field.currentEditor() as? NSTextView else { return }
      parent.text = editor.string
    }

    func observeKeys(_ field: Field) {
      // A SwiftUI cancel shortcut can consume Escape before AppKit's editor sees it.
      // Observe only unmodified/Shift keys for the active search editor, never the composer.
      keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self, weak field] event in
        guard let self, let field, let window = field.window, event.window === window,
          window.isKeyWindow, let editor = field.currentEditor() as? NSTextView,
          window.firstResponder === editor, !editor.hasMarkedText()
        else { return event }
        let flags = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if (event.keyCode == 36 || event.keyCode == 76), flags.isEmpty || flags == .shift {
          parent.move(flags == .shift ? -1 : 1)
          return nil
        }
        if event.keyCode == 53, flags.isEmpty {
          parent.close()
          return nil
        }
        return event
      }
    }

    func stopObservingKeys() {
      detached = true
      if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
      keyMonitor = nil
    }
  }

  final class Field: NSTextField {
    var windowChanged: (() -> Void)?

    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      windowChanged?()
    }
  }
}
