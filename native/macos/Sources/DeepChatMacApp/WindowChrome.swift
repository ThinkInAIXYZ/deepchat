import AppKit
import DeepChatDesign
import SwiftUI
import UserNotifications

/// Refines the hosting NSWindow for unified macOS full-height chrome and live Light/Dark/System appearance sync.
struct MacWindowConfigurator: NSViewRepresentable {
  let autosaveName: String?
  var appearance: AppAppearanceMode = .system
  var hiddenTitleBar: Bool = true

  init(
    autosaveName: String? = "DeepChatMainWindow",
    appearance: AppAppearanceMode = .system,
    hiddenTitleBar: Bool = true
  ) {
    self.autosaveName = autosaveName
    self.appearance = appearance
    self.hiddenTitleBar = hiddenTitleBar
  }

  func makeNSView(context: Context) -> WindowProbeView {
    let view = WindowProbeView()
    view.autosaveName = autosaveName
    view.appearanceMode = appearance
    view.hiddenTitleBar = hiddenTitleBar
    return view
  }

  func updateNSView(_ view: WindowProbeView, context: Context) {
    view.autosaveName = autosaveName
    view.appearanceMode = appearance
    view.hiddenTitleBar = hiddenTitleBar
    view.configureIfNeeded()
    view.syncAppearance()
  }

  final class WindowProbeView: NSView {
    var autosaveName: String?
    var appearanceMode: AppAppearanceMode = .system
    var hiddenTitleBar: Bool = true
    private weak var configuredWindow: NSWindow?

    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      configureIfNeeded()
      syncAppearance()
    }

    func configureIfNeeded() {
      guard let window, configuredWindow !== window else { return }
      configuredWindow = window
      if hiddenTitleBar {
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.styleMask.insert(.fullSizeContentView)
        window.isMovableByWindowBackground = false
        window.backgroundColor = ChatPalette.sidebarNSColor
        if #available(macOS 11.0, *) {
          window.toolbarStyle = .unified
        }
      } else {
        window.titlebarAppearsTransparent = false
        window.backgroundColor = ChatPalette.canvasNSColor
      }
      if let autosaveName, !autosaveName.isEmpty {
        window.setFrameAutosaveName(autosaveName)
      }
    }

    func syncAppearance() {
      guard let window else { return }
      switch appearanceMode {
      case .system:
        window.appearance = nil
      case .light:
        window.appearance = NSAppearance(named: .aqua)
      case .dark:
        window.appearance = NSAppearance(named: .darkAqua)
      }
      window.backgroundColor = hiddenTitleBar ? ChatPalette.sidebarNSColor : ChatPalette.canvasNSColor
    }
  }
}

/// Native window drag surface for the unified header bar; supports dragging and double-click zoom.
struct WindowDragArea: NSViewRepresentable {
  func makeNSView(context: Context) -> DragView { DragView() }
  func updateNSView(_ nsView: DragView, context: Context) {}

  final class DragView: NSView {
    override var mouseDownCanMoveWindow: Bool { true }

    override func mouseDown(with event: NSEvent) {
      if event.clickCount == 2 {
        window?.performZoom(nil)
      } else {
        window?.performDrag(with: event)
      }
    }
  }
}

/// Smooth vertical resize splitter for the right workspace inspector panel (`260pt...520pt`).
struct InspectorResizeHandle: View {
  @Binding var width: CGFloat
  let minWidth: CGFloat
  let maxWidth: CGFloat
  @State private var hovering = false
  @State private var dragging = false
  @State private var dragStartWidth: CGFloat?

  var body: some View {
    Rectangle()
      .fill(dragging ? Color.accentColor.opacity(0.65) : (hovering ? ChatPalette.separator : .clear))
      .frame(width: dragging || hovering ? 3 : 1)
      .frame(width: 6)
      .contentShape(Rectangle())
      .onHover { isHovering in
        hovering = isHovering
        if isHovering {
          NSCursor.resizeLeftRight.push()
        } else {
          NSCursor.pop()
        }
      }
      .gesture(
        DragGesture(minimumDistance: 1, coordinateSpace: .global)
          .onChanged { value in
            if dragStartWidth == nil {
              dragStartWidth = width
              dragging = true
            }
            let base = dragStartWidth ?? width
            let proposed = base - value.translation.width
            width = min(max(proposed, minWidth), maxWidth)
          }
          .onEnded { _ in
            dragStartWidth = nil
            dragging = false
          }
      )
      .accessibilityHidden(true)
  }
}

/// Bridges SwiftUI to macOS native NSSharingServicePicker (AirDrop, Mail, Notes, Messages, etc.).
struct NativeShareButton: NSViewRepresentable {
  let items: [Any]
  let disabled: Bool
  let help: String

  func makeCoordinator() -> Coordinator { Coordinator(items: items) }

  func makeNSView(context: Context) -> NSButton {
    let button = NSButton(
      image: NSImage(systemSymbolName: "square.and.arrow.up", accessibilityDescription: help) ?? NSImage(),
      target: context.coordinator,
      action: #selector(Coordinator.presentPicker(_:))
    )
    button.bezelStyle = .regularSquare
    button.isBordered = false
    button.imagePosition = .imageOnly
    button.imageScaling = .scaleProportionallyDown
    button.contentTintColor = .secondaryLabelColor
    button.toolTip = help
    button.isEnabled = !disabled
    return button
  }

  func updateNSView(_ button: NSButton, context: Context) {
    context.coordinator.items = items
    button.toolTip = help
    button.isEnabled = !disabled
  }

  final class Coordinator: NSObject {
    var items: [Any]

    init(items: [Any]) { self.items = items }

    @objc func presentPicker(_ sender: NSButton) {
      guard !items.isEmpty else { return }
      let picker = NSSharingServicePicker(items: items)
      picker.show(relativeTo: sender.bounds, of: sender, preferredEdge: .minY)
    }
  }
}

/// Safe wrapper around UNUserNotificationCenter that only activates inside a real macOS .app bundle.
@MainActor
final class DesktopNotificationCenter: NSObject, UNUserNotificationCenterDelegate {
  static let shared = DesktopNotificationCenter()

  var onSelectSession: ((String) -> Void)?
  private var configured = false

  private var isBundledApp: Bool {
    Bundle.main.bundleURL.pathExtension == "app" && Bundle.main.bundleIdentifier != nil
  }

  func activateIfPossible() {
    guard isBundledApp, !configured else { return }
    configured = true
    let center = UNUserNotificationCenter.current()
    center.delegate = self
    center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
  }

  func notifyIfInactive(title: String, body: String, sessionID: String) {
    guard AppPreferences.shared.enableNotifications, isBundledApp, !NSApp.isActive else { return }
    activateIfPossible()
    let content = UNMutableNotificationContent()
    content.title = title
    content.body = body
    content.sound = .default
    content.userInfo = ["sessionID": sessionID]
    let request = UNNotificationRequest(
      identifier: "deepchat.\(sessionID).\(UUID().uuidString)",
      content: content,
      trigger: nil
    )
    UNUserNotificationCenter.current().add(request)
  }

  nonisolated func userNotificationCenter(
    _ center: UNUserNotificationCenter,
    didReceive response: UNNotificationResponse,
    withCompletionHandler completionHandler: @escaping () -> Void
  ) {
    let sessionID = response.notification.request.content.userInfo["sessionID"] as? String
    Task { @MainActor in
      NSApp.activate(ignoringOtherApps: true)
      if let sessionID {
        self.onSelectSession?(sessionID)
      }
      completionHandler()
    }
  }
}
