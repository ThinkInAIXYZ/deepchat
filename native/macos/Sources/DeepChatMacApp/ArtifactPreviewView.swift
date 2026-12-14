import AppKit
import DeepChatDesign
import SwiftUI
import UniformTypeIdentifiers
import WebKit

/// Isolated, separate-origin artifact preview panel (HTML / SVG / Mermaid) using a hardened WKWebView:
/// - Non-persistent WKWebsiteDataStore (zero cookies/localStorage persistence)
/// - Zero WKScriptMessageHandler native bridges
/// - No file URL access; synthetic non-app origin (`https://preview.deepchat.invalid/`)
/// - Blocks arbitrary top-level navigations away from the preview document
struct ArtifactPreviewView: View {
  let artifact: ChatArtifactPreview?
  let onClear: () -> Void

  @ObservedObject private var prefs = AppPreferences.shared
  @Environment(\.colorScheme) private var colorScheme
  @State private var showSource = false
  @State private var reloadToken = 0
  @State private var copied = false

  var body: some View {
    if let artifact {
      VStack(alignment: .leading, spacing: 0) {
        toolbar(artifact)
        Divider().opacity(0.6)

        if showSource {
          ScrollView([.vertical, .horizontal]) {
            Text(CodeSyntaxHighlighter.highlight(artifact.source, language: artifact.kind.rawValue))
              .font(.system(size: 11.5, design: .monospaced))
              .lineSpacing(3)
              .textSelection(.enabled)
              .frame(maxWidth: .infinity, alignment: .leading)
              .padding(12)
          }
          .background(ChatPalette.codeBackground)
        } else {
          IsolatedArtifactWebView(
            html: Self.wrappedHTML(for: artifact, dark: colorScheme == .dark),
            reloadToken: reloadToken
          )
          .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
      }
    } else {
      VStack(spacing: 12) {
        ZStack {
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(ChatPalette.mutedSurface)
          Image(systemName: "play.rectangle.on.rectangle")
            .font(.system(size: 20, weight: .medium))
            .foregroundStyle(ChatPalette.secondaryText)
        }
        .frame(width: 44, height: 44)

        Text(verbatim: prefs.text("Interactive Artifact Preview", zh: "交互式预览面板"))
          .font(.system(size: 13.5, weight: .semibold))
          .foregroundStyle(ChatPalette.text)

        Text(verbatim: prefs.text(
          "Click “Preview” on any HTML, SVG, or Mermaid code block in the conversation to render it safely inside an isolated sandbox.",
          zh: "点击对话中任意 HTML、SVG 或 Mermaid 代码块右上角的「Preview」按钮，即可在独立隔离沙箱中安全预览。"
        ))
        .font(.caption)
        .foregroundStyle(ChatPalette.secondaryText)
        .multilineTextAlignment(.center)
        .padding(.horizontal, 20)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
  }

  private func toolbar(_ artifact: ChatArtifactPreview) -> some View {
    HStack(spacing: 6) {
      Picker("", selection: $showSource) {
        Text(verbatim: prefs.text("Preview", zh: "预览")).tag(false)
        Text(verbatim: prefs.text("Source", zh: "源码")).tag(true)
      }
      .pickerStyle(.segmented)
      .labelsHidden()
      .frame(width: 128)

      Spacer(minLength: 4)

      HeaderIconButton(
        systemImage: "arrow.clockwise",
        help: prefs.text("Reload preview", zh: "重新加载预览")
      ) {
        reloadToken &+= 1
      }

      HeaderIconButton(
        systemImage: copied ? "checkmark" : "doc.on.doc",
        isActive: copied,
        help: prefs.text("Copy source", zh: "复制源码")
      ) {
        NSPasteboard.general.clearContents()
        if NSPasteboard.general.setString(artifact.source, forType: .string) {
          copied = true
          DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) { copied = false }
        }
      }

      HeaderIconButton(
        systemImage: "square.and.arrow.down",
        help: prefs.text("Export file…", zh: "导出文件…")
      ) {
        exportArtifact(artifact)
      }

      HeaderIconButton(
        systemImage: "trash",
        help: prefs.text("Clear preview", zh: "清空预览"),
        action: onClear
      )
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 6)
  }

  private func exportArtifact(_ artifact: ChatArtifactPreview) {
    let panel = NSSavePanel()
    let ext: String
    switch artifact.kind {
    case .html: ext = "html"
    case .svg: ext = "svg"
    case .mermaid: ext = "mmd"
    }
    panel.nameFieldStringValue = "deepchat-artifact.\(ext)"
    if let type = UTType(filenameExtension: ext) {
      panel.allowedContentTypes = [type]
    }
    guard panel.runModal() == .OK, let url = panel.url else { return }
    try? artifact.source.write(to: url, atomically: true, encoding: .utf8)
  }

  static func wrappedHTML(for artifact: ChatArtifactPreview, dark: Bool) -> String {
    let bg = dark ? "#18181b" : "#ffffff"
    let fg = dark ? "#f4f4f5" : "#18181b"
    let muted = dark ? "#27272a" : "#f4f4f5"
    let border = dark ? "#3f3f46" : "#d4d4d8"
    let accent = dark ? "#60a5fa" : "#2563eb"

    switch artifact.kind {
    case .html:
      let lower = artifact.source.lowercased()
      if lower.contains("<html") || lower.contains("<!doctype") {
        return artifact.source
      }
      return """
      <!doctype html>
      <html>
      <head>
        <meta charset="utf-8" />
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <style>
          :root { color-scheme: \(dark ? "dark" : "light"); }
          body { margin: 16px; background: \(bg); color: \(fg); font-family: -apple-system, BlinkMacSystemFont, sans-serif; line-height: 1.5; }
        </style>
      </head>
      <body>
      \(artifact.source)
      </body>
      </html>
      """
    case .svg:
      return """
      <!doctype html>
      <html>
      <head>
        <meta charset="utf-8" />
        <style>
          html, body { margin: 0; padding: 16px; min-height: 100vh; box-sizing: border-box; background: \(bg); color: \(fg); display: flex; align-items: center; justify-content: center; }
          svg { max-width: 100%; height: auto; }
        </style>
      </head>
      <body>
      \(artifact.source)
      </body>
      </html>
      """
    case .mermaid:
      // Offline zero-CDN SVG diagram renderer for flowchart/graph/sequence diagrams,
      // with clean fallback source card when diagram syntax uses advanced directives.
      let escapedJSON = (try? String(data: JSONEncoder().encode(artifact.source), encoding: .utf8)) ?? "\"\""
      return """
      <!doctype html>
      <html>
      <head>
        <meta charset="utf-8" />
        <style>
          :root { color-scheme: \(dark ? "dark" : "light"); }
          body { margin: 0; padding: 18px; background: \(bg); color: \(fg); font-family: -apple-system, BlinkMacSystemFont, sans-serif; }
          .wrap { display: flex; flex-direction: column; align-items: center; gap: 14px; }
          svg { max-width: 100%; height: auto; overflow: visible; }
          .node rect { fill: \(muted); stroke: \(border); stroke-width: 1.4; rx: 10; ry: 10; }
          .node text { fill: \(fg); font-size: 13px; font-weight: 500; dominant-baseline: middle; text-anchor: middle; }
          .edge path { fill: none; stroke: \(accent); stroke-width: 1.6; }
          .edge text { fill: \(fg); font-size: 11px; opacity: 0.78; text-anchor: middle; }
          .badge { font-size: 11px; opacity: 0.65; }
          pre { width: 100%; box-sizing: border-box; padding: 12px; border-radius: 10px; background: \(muted); border: 1px solid \(border); overflow: auto; font-size: 12px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
        </style>
      </head>
      <body>
        <div class="wrap" id="root"></div>
        <script>
        (function() {
          const src = \(escapedJSON);
          const root = document.getElementById('root');
          const lines = src.split(/\\r?\\n/).map(l => l.trim()).filter(l => l && !l.startsWith('%%'));
          const header = (lines[0] || '').toLowerCase();
          const isFlow = header.startsWith('flowchart') || header.startsWith('graph');
          if (!isFlow) {
            const note = document.createElement('div');
            note.className = 'badge';
            note.textContent = 'Mermaid Diagram Source';
            const pre = document.createElement('pre');
            pre.textContent = src;
            root.append(note, pre);
            return;
          }
          const horizontal = /\\b(lr|rl)\\b/i.test(header);
          const nodes = new Map();
          const edges = [];
          const parseNode = (token) => {
            const m = token.trim().match(/^([A-Za-z0-9_.-]+)(?:\\["?([^"\\]]+)"?\\]|\\("?([^"\\)]+)"?\\)|\\{"?([^"\\}]+)"?\\})?/);
            if (!m) return null;
            const id = m[1];
            const label = (m[2] || m[3] || m[4] || id).trim();
            if (!nodes.has(id) || (m[2] || m[3] || m[4])) nodes.set(id, { id, label });
            return id;
          };
          for (const line of lines.slice(1)) {
            const edgeMatch = line.match(/^(.+?)\\s*(?:--?>|==>|-.->|--\\s*([^->]+?)\\s*-->)\\s*(?:\\|([^|]+)\\|\\s*)?(.+)$/);
            if (edgeMatch) {
              const from = parseNode(edgeMatch[1]);
              const to = parseNode(edgeMatch[4]);
              const label = (edgeMatch[2] || edgeMatch[3] || '').trim();
              if (from && to) edges.push({ from, to, label });
            } else {
              parseNode(line);
            }
          }
          const list = Array.from(nodes.values());
          if (!list.length) {
            const pre = document.createElement('pre');
            pre.textContent = src;
            root.append(pre);
            return;
          }
          // Assign simple topological layers
          const indeg = new Map(list.map(n => [n.id, 0]));
          const adj = new Map(list.map(n => [n.id, []]));
          for (const e of edges) {
            adj.get(e.from)?.push(e.to);
            indeg.set(e.to, (indeg.get(e.to) || 0) + 1);
          }
          const depth = new Map();
          const queue = list.filter(n => (indeg.get(n.id) || 0) === 0).map(n => n.id);
          if (!queue.length) queue.push(list[0].id);
          for (const id of queue) depth.set(id, 0);
          while (queue.length) {
            const cur = queue.shift();
            const d = depth.get(cur) || 0;
            for (const nxt of (adj.get(cur) || [])) {
              if (!depth.has(nxt)) {
                depth.set(nxt, d + 1);
                queue.push(nxt);
              }
            }
          }
          for (const n of list) if (!depth.has(n.id)) depth.set(n.id, 0);
          const layers = new Map();
          for (const n of list) {
            const d = depth.get(n.id) || 0;
            if (!layers.has(d)) layers.set(d, []);
            layers.get(d).push(n);
          }
          const boxW = 152, boxH = 44, gapX = 56, gapY = 58, pad = 24;
          const pos = new Map();
          let maxX = 0, maxY = 0;
          const sortedLayers = Array.from(layers.keys()).sort((a,b) => a - b);
          for (const d of sortedLayers) {
            const group = layers.get(d);
            group.forEach((n, idx) => {
              const x = pad + (horizontal ? d * (boxW + gapX) : idx * (boxW + gapX));
              const y = pad + (horizontal ? idx * (boxH + gapY) : d * (boxH + gapY));
              pos.set(n.id, { x, y, w: boxW, h: boxH });
              maxX = Math.max(maxX, x + boxW + pad);
              maxY = Math.max(maxY, y + boxH + pad);
            });
          }
          const ns = 'http://www.w3.org/2000/svg';
          const svg = document.createElementNS(ns, 'svg');
          svg.setAttribute('viewBox', `0 0 ${maxX} ${maxY}`);
          svg.setAttribute('width', maxX);
          svg.setAttribute('height', maxY);
          const defs = document.createElementNS(ns, 'defs');
          defs.innerHTML = `<marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="\(accent)"/></marker>`;
          svg.appendChild(defs);
          for (const e of edges) {
            const a = pos.get(e.from), b = pos.get(e.to);
            if (!a || !b) continue;
            const g = document.createElementNS(ns, 'g');
            g.setAttribute('class', 'edge');
            const x1 = horizontal ? a.x + a.w : a.x + a.w / 2;
            const y1 = horizontal ? a.y + a.h / 2 : a.y + a.h;
            const x2 = horizontal ? b.x : b.x + b.w / 2;
            const y2 = horizontal ? b.y + b.h / 2 : b.y;
            const mx = (x1 + x2) / 2, my = (y1 + y2) / 2;
            const path = document.createElementNS(ns, 'path');
            path.setAttribute('d', horizontal ? `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}` : `M ${x1} ${y1} C ${x1} ${my}, ${x2} ${my}, ${x2} ${y2}`);
            path.setAttribute('marker-end', 'url(#arr)');
            g.appendChild(path);
            if (e.label) {
              const t = document.createElementNS(ns, 'text');
              t.setAttribute('x', mx); t.setAttribute('y', my - 6);
              t.textContent = e.label;
              g.appendChild(t);
            }
            svg.appendChild(g);
          }
          for (const n of list) {
            const p = pos.get(n.id);
            const g = document.createElementNS(ns, 'g');
            g.setAttribute('class', 'node');
            const rect = document.createElementNS(ns, 'rect');
            rect.setAttribute('x', p.x); rect.setAttribute('y', p.y);
            rect.setAttribute('width', p.w); rect.setAttribute('height', p.h);
            const text = document.createElementNS(ns, 'text');
            text.setAttribute('x', p.x + p.w / 2); text.setAttribute('y', p.y + p.h / 2);
            text.textContent = n.label.length > 20 ? n.label.slice(0, 19) + '…' : n.label;
            g.append(rect, text);
            svg.appendChild(g);
          }
          root.appendChild(svg);
        })();
        </script>
      </body>
      </html>
      """
    }
  }
}

private struct IsolatedArtifactWebView: NSViewRepresentable {
  let html: String
  let reloadToken: Int

  func makeCoordinator() -> Coordinator { Coordinator() }

  func makeNSView(context: Context) -> WKWebView {
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.preferences.javaScriptCanOpenWindowsAutomatically = false
    config.preferences.setValue(false, forKey: "allowFileAccessFromFileURLs")
    let webView = WKWebView(frame: .zero, configuration: config)
    webView.navigationDelegate = context.coordinator
    webView.setValue(false, forKey: "drawsBackground")
    context.coordinator.lastHTML = html
    context.coordinator.lastToken = reloadToken
    webView.loadHTMLString(html, baseURL: Coordinator.previewOrigin)
    return webView
  }

  func updateNSView(_ webView: WKWebView, context: Context) {
    if context.coordinator.lastHTML != html || context.coordinator.lastToken != reloadToken {
      context.coordinator.lastHTML = html
      context.coordinator.lastToken = reloadToken
      webView.loadHTMLString(html, baseURL: Coordinator.previewOrigin)
    }
  }

  final class Coordinator: NSObject, WKNavigationDelegate {
    static let previewOrigin = URL(string: "https://preview.deepchat.invalid/")!
    var lastHTML = ""
    var lastToken = 0

    func webView(
      _ webView: WKWebView,
      decidePolicyFor navigationAction: WKNavigationAction,
      decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
      // Allow only initial synthetic-origin preview loads; never navigate out or open file:// URLs.
      if navigationAction.navigationType == .other,
        navigationAction.request.url?.host == Self.previewOrigin.host || navigationAction.request.url?.absoluteString == "about:blank" {
        decisionHandler(.allow)
        return
      }
      decisionHandler(.cancel)
    }
  }
}
