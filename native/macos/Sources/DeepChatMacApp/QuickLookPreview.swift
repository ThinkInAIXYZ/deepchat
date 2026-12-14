import AppKit
import Foundation
import Quartz

/// Presents macOS native Quick Look for an in-memory attachment/file snapshot without reopening untrusted paths.
@MainActor
final class QuickLookPreviewController: NSObject, @preconcurrency QLPreviewPanelDataSource, QLPreviewPanelDelegate {
  static let shared = QuickLookPreviewController()

  private var currentFileURL: URL?

  func preview(attachment: ChatAttachmentDraft) {
    cleanupTempFile()
    let tempDir = FileManager.default.temporaryDirectory
      .appendingPathComponent("deepchat-quicklook-\(ProcessInfo.processInfo.processIdentifier)", isDirectory: true)
    do {
      try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
      let rawName = attachment.name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "Preview"
      let sanitized = rawName
        .replacingOccurrences(of: "/", with: "-")
        .replacingOccurrences(of: ":", with: "-")
      let fileURL: URL
      let data: Data
      if let image = attachment.image {
        let ext = image.format == .png ? "png" : "jpg"
        let base = sanitized.hasSuffix(".\(ext)") ? sanitized : "\(sanitized).\(ext)"
        fileURL = tempDir.appendingPathComponent(base)
        data = image.data
      } else if let text = attachment.textSnapshot {
        let base = sanitized.contains(".") ? sanitized : "\(sanitized).txt"
        fileURL = tempDir.appendingPathComponent(base)
        data = Data(text.utf8)
      } else {
        return
      }
      try data.write(to: fileURL, options: [.atomic])
      currentFileURL = fileURL
      presentPanel()
    } catch {
      cleanupTempFile()
    }
  }

  private func presentPanel() {
    guard let panel = QLPreviewPanel.shared() else { return }
    panel.dataSource = self
    panel.delegate = self
    if panel.isVisible {
      panel.reloadData()
    } else {
      panel.makeKeyAndOrderFront(nil)
    }
  }

  private func cleanupTempFile() {
    if let url = currentFileURL {
      try? FileManager.default.removeItem(at: url)
      currentFileURL = nil
    }
  }

  func numberOfPreviewItems(in panel: QLPreviewPanel!) -> Int {
    currentFileURL == nil ? 0 : 1
  }

  func previewPanel(_ panel: QLPreviewPanel!, previewItemAt index: Int) -> (any QLPreviewItem)! {
    currentFileURL as NSURL?
  }

  func previewPanelWillClose(_ panel: QLPreviewPanel!) {
    cleanupTempFile()
  }
}
