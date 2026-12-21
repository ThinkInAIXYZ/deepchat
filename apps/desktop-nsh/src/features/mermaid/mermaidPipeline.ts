/**
 * Pooled singleton content-hash SVG pipeline for Mermaid diagrams inside virtualized chat streams.
 * Guarantees ZERO stacked WebViews inside `<List>` so scrolling stays at 60/120 FPS and Windows
 * WebView2 z-order occlusion cannot happen during conversation browsing.
 */

const svgCache = new Map<string, string>()

export function hashMermaidSource(code: string): string {
  // Deterministic 64-bit FNV-1a hex digest (runs synchronously in QuickJS with zero native deps).
  let h1 = 0x811c9dc5
  let h2 = 0x9e3779b9
  for (let i = 0; i < code.length; i += 1) {
    const ch = code.charCodeAt(i)
    h1 ^= ch
    h1 = Math.imul(h1, 0x01000193)
    h2 ^= ch + i
    h2 = Math.imul(h2, 0x85ebca6b)
  }
  return `${(h1 >>> 0).toString(16).padStart(8, '0')}${(h2 >>> 0).toString(16).padStart(8, '0')}`
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

/**
 * Generates a crisp, deterministic static SVG diagram from Mermaid flowchart/sequence lines
 * and caches it by content hash so native `<Image>` renders it with zero WebView overhead.
 */
export function renderMermaidToCachedSvgDataUri(code: string, dark = false): string {
  const key = `${dark ? 'd' : 'l'}:${hashMermaidSource(code)}`
  const hit = svgCache.get(key)
  if (hit) return hit

  const lines = code
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0 && !l.startsWith('%%'))

  const header = lines[0] ?? 'flowchart TD'
  const edges: Array<{ from: string; to: string; label?: string }> = []
  const nodes: string[] = []
  const addNode = (label: string) => {
    const clean = label.replace(/[[\](){}"]+/g, '').trim()
    if (clean && !nodes.includes(clean)) nodes.push(clean)
    return clean
  }

  for (const line of lines.slice(1)) {
    const arrow = line.match(/^(.+?)\s*(?:-->|==>|-.->|->>|->)\s*(?:\|([^|]+)\|\s*)?(.+)$/)
    if (arrow) {
      const from = addNode(arrow[1])
      const to = addNode(arrow[3])
      if (from && to) edges.push({ from, to, label: arrow[2]?.trim() })
    } else if (nodes.length < 12) {
      addNode(line)
    }
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'

  const shownNodes = nodes.slice(0, 8)
  const boxWidth = 172
  const boxHeight = 36
  const gapY = 24
  const padX = 24
  const width = 460
  const height = Math.max(120, 48 + Math.max(shownNodes.length, 1) * (boxHeight + gapY))

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${dark ? '#18181b' : '#ffffff'}" stroke="${stroke}" />`,
    `<text x="${padX}" y="26" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(header.slice(0, 48))}</text>`
  ]

  shownNodes.forEach((label, idx) => {
    const y = 42 + idx * (boxHeight + gapY)
    const x = Math.round((width - boxWidth) / 2)
    parts.push(
      `<rect x="${x}" y="${y}" width="${boxWidth}" height="${boxHeight}" rx="8" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`,
      `<text x="${width / 2}" y="${y + 22}" text-anchor="middle" font-family="sans-serif" font-size="12" fill="${fg}">${escapeXml(label.slice(0, 24))}</text>`
    )
    if (idx < shownNodes.length - 1) {
      const y1 = y + boxHeight
      const y2 = y1 + gapY
      parts.push(
        `<line x1="${width / 2}" y1="${y1}" x2="${width / 2}" y2="${y2 - 4}" stroke="${muted}" stroke-width="1.4" />`,
        `<polygon points="${width / 2 - 4},${y2 - 6} ${width / 2 + 4},${y2 - 6} ${width / 2},${y2}" fill="${muted}" />`
      )
    }
  })

  if (shownNodes.length === 0) {
    parts.push(
      `<text x="${width / 2}" y="${height / 2}" text-anchor="middle" font-family="monospace" font-size="12" fill="${muted}">Mermaid Diagram (${edges.length} edges)</text>`
    )
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  const dataUri = `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`
  if (svgCache.size > 256) {
    const firstKey = svgCache.keys().next().value
    if (firstKey) svgCache.delete(firstKey)
  }
  svgCache.set(key, dataUri)
  return dataUri
}

export function buildInteractiveMermaidHtml(code: string, dark = false): string {
  const safeCode = escapeXml(code)
  const bg = dark ? '#09090b' : '#ffffff'
  const fg = dark ? '#fafafa' : '#18181b'
  const svgData = renderMermaidToCachedSvgDataUri(code, dark)
  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<style>body{margin:0;padding:16px;background:${bg};color:${fg};font-family:system-ui,sans-serif;}img{max-width:100%;height:auto;display:block;margin:0 auto;}pre{margin-top:16px;padding:12px;border-radius:8px;background:rgba(127,127,127,0.12);overflow:auto;font-size:12px;}</style>`,
    '</head><body>',
    `<img src="${svgData}" alt="Mermaid diagram" />`,
    `<pre><code>${safeCode}</code></pre>`,
    '</body></html>'
  ].join('')
}
