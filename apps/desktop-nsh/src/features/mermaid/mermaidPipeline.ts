/**
 * Pooled singleton content-hash SVG pipeline for Mermaid diagrams inside virtualized chat streams.
 * Uses a real topological DAG layout engine (supporting branching, edge labels, LR/TD directions,
 * sequence diagrams, and unbounded node counts with zero silent truncation) and caches by content hash.
 */

const svgCache = new Map<string, MermaidRenderResult>()

export interface MermaidRenderResult {
  dataUri: string
  width: number
  height: number
  nodeCount: number
  edgeCount: number
  supported: boolean
  notice?: string
}

interface ParsedNode {
  id: string
  label: string
  shape: 'rect' | 'round' | 'diamond' | 'circle'
}

interface ParsedEdge {
  from: string
  to: string
  label?: string
  dashed?: boolean
}

export function hashMermaidSource(code: string): string {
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

function parseNodeToken(raw: string): ParsedNode | null {
  const token = raw.trim().replace(/;$/, '').trim()
  if (!token) return null

  const patterns: Array<{ re: RegExp; shape: ParsedNode['shape'] }> = [
    { re: /^([A-Za-z0-9_.-]+)\s*\(\((.+)\)\)$/, shape: 'circle' },
    { re: /^([A-Za-z0-9_.-]+)\s*\(\[(.+)\]\)$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.-]+)\s*\[(.+)\]$/, shape: 'rect' },
    { re: /^([A-Za-z0-9_.-]+)\s*\((.+)\)$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.-]+)\s*\{(.+)\}$/, shape: 'diamond' },
    { re: /^([A-Za-z0-9_.-]+)$/, shape: 'rect' }
  ]

  for (const { re, shape } of patterns) {
    const match = token.match(re)
    if (match) {
      const id = match[1].trim()
      const label = (match[2] ?? id).replace(/^["']|["']$/g, '').trim() || id
      return { id, label, shape }
    }
  }

  const fallbackId = token.replace(/[^A-Za-z0-9_.-]+/g, '_').slice(0, 32)
  if (!fallbackId) return null
  return { id: fallbackId, label: token.replace(/^["']|["']$/g, '').trim(), shape: 'rect' }
}

const EDGE_OP_RE = /\s*(?:-->|==>|-.->|->>|-->>|->|---|--\s+[^-]+?\s+-->)\s*(?:\|([^|]+)\|\s*)?/

function splitChainedEdges(
  line: string
): Array<{ fromRaw: string; toRaw: string; label?: string; dashed?: boolean }> {
  // Split chained statements like `A --> B --> C` or `A -->|yes| B` or `A -- yes --> B`
  const results: Array<{ fromRaw: string; toRaw: string; label?: string; dashed?: boolean }> = []
  const opGlobal = /\s*(--\s+([^-]+?)\s+-->|-->|==>|-.->|->>|-->>|->|---)\s*(?:\|([^|]+)\|\s*)?/g

  const tokens: string[] = []
  const ops: Array<{ label?: string; dashed?: boolean }> = []
  let lastIndex = 0
  let match: RegExpExecArray | null
  while ((match = opGlobal.exec(line)) !== null) {
    tokens.push(line.slice(lastIndex, match.index).trim())
    const opStr = match[1]
    const inlineLabel = match[2]?.trim()
    const pipeLabel = match[3]?.trim()
    ops.push({
      label: pipeLabel || inlineLabel,
      dashed: opStr.includes('-.')
    })
    lastIndex = opGlobal.lastIndex
  }
  if (ops.length === 0) return results
  tokens.push(line.slice(lastIndex).trim())

  for (let i = 0; i < ops.length; i += 1) {
    const leftGroup = tokens[i]
      .split('&')
      .map((s) => s.trim())
      .filter(Boolean)
    const rightGroup = tokens[i + 1]
      .split('&')
      .map((s) => s.trim())
      .filter(Boolean)
    for (const l of leftGroup) {
      for (const r of rightGroup) {
        results.push({ fromRaw: l, toRaw: r, label: ops[i].label, dashed: ops[i].dashed })
      }
    }
  }
  return results
}

function charVisualWidth(ch: string): number {
  const cp = ch.codePointAt(0) ?? 0
  if (
    cp >= 0x1100 &&
    (cp <= 0x115f ||
      cp === 0x2329 ||
      cp === 0x232a ||
      (cp >= 0x2e80 && cp <= 0x3247 && cp !== 0x303f) ||
      (cp >= 0x3250 && cp <= 0x4dbf) ||
      (cp >= 0x4e00 && cp <= 0xa4c6) ||
      (cp >= 0xa960 && cp <= 0xa97c) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe19) ||
      (cp >= 0xfe30 && cp <= 0xfe6b) ||
      (cp >= 0xff01 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      cp >= 0x1f000)
  ) {
    return 2
  }
  return 1
}

function measureVisualUnits(text: string): number {
  let width = 0
  for (const ch of text) {
    width += charVisualWidth(ch)
  }
  return width
}

function truncateToVisualUnits(text: string, maxUnits: number): string {
  const budget = Math.max(1, maxUnits - 1)
  let used = 0
  let out = ''
  for (const ch of text) {
    const w = charVisualWidth(ch)
    if (used + w > budget) break
    out += ch
    used += w
  }
  return `${out.trimEnd()}…`
}

interface WrappedLabel {
  lines: string[]
  maxUnits: number
  truncated: boolean
}

function wrapLabelLines(raw: string, maxUnitsPerLine: number, maxLines: number): WrappedLabel {
  const normalized = raw.trim().replace(/\s+/g, ' ')
  if (!normalized) return { lines: [''], maxUnits: 0, truncated: false }

  const lines: string[] = []
  let current = ''
  let currentUnits = 0
  let truncated = false

  const pushCurrent = () => {
    lines.push(current.trimEnd())
    current = ''
    currentUnits = 0
  }

  const tokens = normalized.split(' ')
  for (let t = 0; t < tokens.length; t += 1) {
    const word = tokens[t]
    const wordUnits = measureVisualUnits(word)
    const sep = current.length > 0 ? ' ' : ''
    const sepUnits = sep.length

    if (currentUnits + sepUnits + wordUnits <= maxUnitsPerLine) {
      current += sep + word
      currentUnits += sepUnits + wordUnits
      continue
    }

    if (current.length > 0) {
      if (lines.length + 1 >= maxLines) {
        const remaining = [current, ...tokens.slice(t)].join(' ')
        current = truncateToVisualUnits(remaining, maxUnitsPerLine)
        currentUnits = measureVisualUnits(current)
        truncated = true
        break
      }
      pushCurrent()
    }

    if (wordUnits <= maxUnitsPerLine) {
      current = word
      currentUnits = wordUnits
      continue
    }

    // Long unspaced token (e.g. CJK phrase, URL, identifier): wrap by code point
    const chars = Array.from(word)
    let idx = 0
    while (idx < chars.length) {
      const ch = chars[idx]
      const w = charVisualWidth(ch)
      if (currentUnits + w <= maxUnitsPerLine) {
        current += ch
        currentUnits += w
        idx += 1
        continue
      }
      if (lines.length + 1 >= maxLines) {
        const tail = [current + chars.slice(idx).join(''), ...tokens.slice(t + 1)].join(' ')
        current = truncateToVisualUnits(tail, maxUnitsPerLine)
        currentUnits = measureVisualUnits(current)
        truncated = true
        idx = chars.length
        t = tokens.length
        break
      }
      if (current.length > 0) {
        pushCurrent()
      } else {
        current = ch
        currentUnits = w
        idx += 1
      }
    }
  }

  if (current.length > 0) {
    lines.push(current.trimEnd())
  }

  const maxUnits = lines.reduce((acc, line) => Math.max(acc, measureVisualUnits(line)), 0)
  return { lines, maxUnits, truncated }
}

function renderSvgTextElement(opts: {
  x: number
  cy: number
  lines: string[]
  fontSize: number
  fill: string
  anchor?: 'middle' | 'start'
}): string {
  const anchorAttr = opts.anchor === 'start' ? '' : ' text-anchor="middle"'
  if (opts.lines.length <= 1) {
    const baseline = Math.round((opts.cy + opts.fontSize * 0.34) * 10) / 10
    return `<text x="${opts.x}" y="${baseline}"${anchorAttr} font-family="sans-serif" font-size="${opts.fontSize}" fill="${opts.fill}">${escapeXml(opts.lines[0] ?? '')}</text>`
  }
  const lineHeight = opts.fontSize + 3
  const firstY =
    Math.round((opts.cy - ((opts.lines.length - 1) * lineHeight) / 2 + opts.fontSize * 0.34) * 10) /
    10
  const tspans = opts.lines
    .map(
      (line, idx) =>
        `<tspan x="${opts.x}" dy="${idx === 0 ? 0 : lineHeight}">${escapeXml(line)}</tspan>`
    )
    .join('')
  return `<text x="${opts.x}" y="${firstY}"${anchorAttr} font-family="sans-serif" font-size="${opts.fontSize}" fill="${opts.fill}">${tspans}</text>`
}

function splitMermaidStatements(code: string): string[] {
  const statements: string[] = []
  for (const rawLine of code.split(/\r?\n/)) {
    const trimmedLine = rawLine.trim()
    if (!trimmedLine || trimmedLine.startsWith('%%')) continue

    let buf = ''
    let quote: '"' | "'" | null = null
    let bracketDepth = 0
    let inPipe = false

    for (let i = 0; i < trimmedLine.length; i += 1) {
      const ch = trimmedLine[i]
      if (quote) {
        buf += ch
        if (ch === '\\' && i + 1 < trimmedLine.length) {
          buf += trimmedLine[i + 1]
          i += 1
          continue
        }
        if (ch === quote) quote = null
        continue
      }
      if (ch === '"' || ch === "'") {
        quote = ch
        buf += ch
        continue
      }
      if (ch === '[' || ch === '(' || ch === '{') {
        bracketDepth += 1
        buf += ch
        continue
      }
      if ((ch === ']' || ch === ')' || ch === '}') && bracketDepth > 0) {
        bracketDepth -= 1
        buf += ch
        continue
      }
      if (ch === '|' && bracketDepth === 0) {
        inPipe = !inPipe
        buf += ch
        continue
      }
      if (ch === ';' && bracketDepth === 0 && !inPipe) {
        const piece = buf.trim()
        if (piece && !piece.startsWith('%%')) statements.push(piece)
        buf = ''
        continue
      }
      buf += ch
    }
    const tail = buf.trim()
    if (tail && !tail.startsWith('%%')) statements.push(tail)
  }
  return statements
}

function renderSequenceSvg(lines: string[], dark: boolean): MermaidRenderResult {
  const participants: string[] = []
  const messages: Array<{ from: string; to: string; label: string; dashed: boolean }> = []
  const addParticipant = (name: string) => {
    const clean = name.trim()
    if (clean && !participants.includes(clean)) participants.push(clean)
  }

  for (const line of lines.slice(1)) {
    const partMatch = line.match(/^(?:participant|actor)\s+([^\s]+)(?:\s+as\s+(.+))?$/i)
    if (partMatch) {
      addParticipant(partMatch[1])
      continue
    }
    const msgMatch = line.match(/^([^:-]+?)\s*(-->>|->>|-->|->)\s*([^:]+?)\s*:\s*(.*)$/)
    if (msgMatch) {
      const from = msgMatch[1].trim()
      const op = msgMatch[2]
      const to = msgMatch[3].trim()
      const label = msgMatch[4].trim()
      addParticipant(from)
      addParticipant(to)
      messages.push({ from, to, label, dashed: op.startsWith('--') })
    }
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'

  if (participants.length === 0 && messages.length === 0) {
    const width = 460
    const height = 110
    const svgMarkup = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
      `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
      `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">sequenceDiagram</text>`,
      `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">No sequence participants or messages found — switch to Source to inspect.</text>`,
      '</svg>'
    ].join('')
    return {
      dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
      width,
      height,
      nodeCount: 0,
      edgeCount: 0,
      supported: false,
      notice: 'No sequence participants or messages could be parsed; view full syntax in Source.'
    }
  }

  let hasTruncatedLabel = false
  const wrappedParticipants = new Map<string, WrappedLabel>()
  let maxPartUnits = 12
  let maxPartLines = 1
  for (const p of participants) {
    const wrapped = wrapLabelLines(p, 20, 2)
    if (wrapped.truncated) hasTruncatedLabel = true
    wrappedParticipants.set(p, wrapped)
    maxPartUnits = Math.max(maxPartUnits, wrapped.maxUnits)
    maxPartLines = Math.max(maxPartLines, wrapped.lines.length)
  }

  const wrappedMessages = messages.map((m) => {
    const wrapped = wrapLabelLines(m.label, 34, 2)
    if (wrapped.truncated) hasTruncatedLabel = true
    return wrapped
  })
  const maxMsgLines = wrappedMessages.reduce((acc, w) => Math.max(acc, w.lines.length), 1)

  const partBoxW = Math.min(200, Math.max(116, Math.ceil(maxPartUnits * 7.2 + 24)))
  const partBoxH = Math.max(32, 18 + maxPartLines * 15)
  const colWidth = Math.max(156, partBoxW + 36)
  const padX = 28
  const topY = 44
  const rowGap = maxMsgLines > 1 ? 56 : 42
  const width = Math.max(380, padX * 2 + Math.max(participants.length, 2) * colWidth)
  const height = Math.max(180, topY + partBoxH + 24 + Math.max(messages.length, 1) * rowGap + 28)

  const colX = new Map<string, number>()
  participants.forEach((p, idx) => {
    colX.set(p, padX + idx * colWidth + colWidth / 2)
  })

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<defs><marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker></defs>`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="18" y="24" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">sequenceDiagram</text>`
  ]

  for (const p of participants) {
    const cx = colX.get(p) ?? padX
    const wrapped = wrappedParticipants.get(p) ?? {
      lines: [p],
      maxUnits: p.length,
      truncated: false
    }
    parts.push(
      `<line x1="${cx}" y1="${topY + partBoxH}" x2="${cx}" y2="${height - 18}" stroke="${stroke}" stroke-dasharray="4 4" />`,
      `<g><title>${escapeXml(p)}</title>`,
      `<rect x="${cx - partBoxW / 2}" y="${topY}" width="${partBoxW}" height="${partBoxH}" rx="7" fill="${cardBg}" stroke="${accent}" stroke-width="1.3" />`,
      renderSvgTextElement({
        x: cx,
        cy: topY + partBoxH / 2,
        lines: wrapped.lines,
        fontSize: 12,
        fill: fg
      }),
      '</g>'
    )
  }

  messages.forEach((m, idx) => {
    const x1 = colX.get(m.from) ?? padX
    const x2 = colX.get(m.to) ?? padX
    const y = topY + partBoxH + 28 + idx * rowGap
    const dashAttr = m.dashed ? ' stroke-dasharray="5 3"' : ''
    const wrapped = wrappedMessages[idx]
    if (x1 === x2) {
      parts.push(
        `<g><title>${escapeXml(m.label)}</title>`,
        `<path d="M ${x1} ${y} H ${x1 + 36} V ${y + 18} H ${x1 + 4}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr} marker-end="url(#arr)" />`,
        renderSvgTextElement({
          x: x1 + 42,
          cy: y + 9,
          lines: wrapped.lines,
          fontSize: 11,
          fill: fg,
          anchor: 'start'
        }),
        '</g>'
      )
    } else {
      const midX = (x1 + x2) / 2
      parts.push(
        `<g><title>${escapeXml(m.label)}</title>`,
        `<line x1="${x1}" y1="${y}" x2="${x2}" y2="${y}" stroke="${muted}" stroke-width="1.4"${dashAttr} marker-end="url(#arr)" />`,
        renderSvgTextElement({
          x: midX,
          cy: y - (wrapped.lines.length > 1 ? 14 : 9),
          lines: wrapped.lines,
          fontSize: 11,
          fill: fg
        }),
        '</g>'
      )
    }
  })

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: participants.length,
    edgeCount: messages.length,
    supported: true,
    notice: hasTruncatedLabel
      ? 'Long labels were abbreviated with "…"; switch to Source to inspect full text.'
      : undefined
  }
}

export function renderMermaidDiagram(code: string, dark = false): MermaidRenderResult {
  const key = `${dark ? 'd' : 'l'}:${hashMermaidSource(code)}`
  const hit = svgCache.get(key)
  if (hit) return hit

  const lines = splitMermaidStatements(code)

  const header = lines[0] ?? ''
  const lowerHeader = header.toLowerCase()

  if (lowerHeader.startsWith('sequencediagram')) {
    const seqRes = renderSequenceSvg(lines, dark)
    cacheResult(key, seqRes)
    return seqRes
  }

  const supportedHeader =
    lowerHeader.startsWith('flowchart') ||
    lowerHeader.startsWith('graph') ||
    lowerHeader.startsWith('statediagram') ||
    lowerHeader.startsWith('classdiagram')

  const isHorizontal = /\b(LR|RL)\b/i.test(header)
  const isReversed = /\b(RL|BT)\b/i.test(header)

  const nodeMap = new Map<string, ParsedNode>()
  const nodeOrder: string[] = []
  const edges: ParsedEdge[] = []

  const upsertNode = (raw: string): string | null => {
    const parsed = parseNodeToken(raw)
    if (!parsed) return null
    const existing = nodeMap.get(parsed.id)
    if (!existing) {
      nodeMap.set(parsed.id, parsed)
      nodeOrder.push(parsed.id)
    } else if (parsed.label !== parsed.id && existing.label === existing.id) {
      nodeMap.set(parsed.id, parsed)
    }
    return parsed.id
  }

  for (const line of lines.slice(1)) {
    if (/^(subgraph|end|direction|style|classDef|class|linkStyle|click)\b/i.test(line)) {
      continue
    }
    if (EDGE_OP_RE.test(line)) {
      const pairs = splitChainedEdges(line)
      for (const pair of pairs) {
        const fromId = upsertNode(pair.fromRaw)
        const toId = upsertNode(pair.toRaw)
        if (fromId && toId) {
          edges.push({ from: fromId, to: toId, label: pair.label, dashed: pair.dashed })
        }
      }
    } else if (supportedHeader) {
      upsertNode(line)
    }
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'

  if (!supportedHeader || (nodeOrder.length === 0 && edges.length === 0)) {
    const width = 460
    const height = 110
    const titleText = header || 'Mermaid'
    const fallbackMessage = !supportedHeader
      ? 'Diagram type not supported by static layout — switch to Source to view full Mermaid syntax.'
      : 'No Mermaid nodes or edges could be parsed — switch to Source to view full Mermaid syntax.'
    const svgMarkup = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
      `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
      `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${escapeXml(titleText.slice(0, 48))}</text>`,
      `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(fallbackMessage)}</text>`,
      '</svg>'
    ].join('')
    const res: MermaidRenderResult = {
      dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
      width,
      height,
      nodeCount: 0,
      edgeCount: 0,
      supported: false,
      notice: !supportedHeader
        ? `Diagram type "${titleText}" is shown in source view.`
        : 'No Mermaid nodes or edges could be parsed — inspect full syntax in Source view.'
    }
    cacheResult(key, res)
    return res
  }

  // Wrap every node and edge label up front so box sizing and edge gaps adapt cleanly with zero silent truncation
  let hasTruncatedLabel = false
  const wrappedNodes = new Map<string, WrappedLabel>()
  let maxNodeUnits = 12
  let maxNodeLines = 1
  for (const id of nodeOrder) {
    const node = nodeMap.get(id)
    if (!node) continue
    const wrapped = wrapLabelLines(node.label, 26, 3)
    if (wrapped.truncated) hasTruncatedLabel = true
    wrappedNodes.set(id, wrapped)
    maxNodeUnits = Math.max(maxNodeUnits, wrapped.maxUnits)
    maxNodeLines = Math.max(maxNodeLines, wrapped.lines.length)
  }

  const wrappedEdgeLabels = edges.map((edge) => {
    if (!edge.label) return null
    const wrapped = wrapLabelLines(edge.label, 24, 2)
    if (wrapped.truncated) hasTruncatedLabel = true
    return wrapped
  })
  const maxEdgeLabelUnits = wrappedEdgeLabels.reduce(
    (acc, item) => Math.max(acc, item?.maxUnits ?? 0),
    0
  )
  const maxEdgeLabelLines = wrappedEdgeLabels.reduce(
    (acc, item) => Math.max(acc, item?.lines.length ?? 0),
    0
  )

  // Assign topological layers via longest-path relaxation (cycle-safe) so branches sit side by side!
  const inDegree = new Map<string, number>()
  const outgoing = new Map<string, string[]>()
  for (const id of nodeOrder) {
    inDegree.set(id, 0)
    outgoing.set(id, [])
  }
  for (const e of edges) {
    if (e.from === e.to) continue
    outgoing.get(e.from)?.push(e.to)
    inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1)
  }

  const layerById = new Map<string, number>()
  const queue: string[] = []
  for (const id of nodeOrder) {
    if ((inDegree.get(id) ?? 0) === 0) {
      layerById.set(id, 0)
      queue.push(id)
    }
  }
  if (queue.length === 0 && nodeOrder.length > 0) {
    layerById.set(nodeOrder[0], 0)
    queue.push(nodeOrder[0])
  }

  const visited = new Set<string>()
  const maxLayerCap = Math.max(1, nodeOrder.length)
  while (queue.length > 0) {
    const cur = queue.shift()!
    const curLayer = layerById.get(cur) ?? 0
    if (visited.has(cur) && curLayer >= maxLayerCap) continue
    visited.add(cur)
    for (const next of outgoing.get(cur) ?? []) {
      const prevLayer = layerById.get(next)
      const candidate = Math.min(maxLayerCap, curLayer + 1)
      if (prevLayer === undefined || (candidate > prevLayer && candidate < nodeOrder.length)) {
        layerById.set(next, candidate)
        queue.push(next)
      }
    }
  }
  for (const id of nodeOrder) {
    if (!layerById.has(id)) layerById.set(id, 0)
  }

  const layers = new Map<number, string[]>()
  let maxLayer = 0
  for (const id of nodeOrder) {
    const l = layerById.get(id) ?? 0
    maxLayer = Math.max(maxLayer, l)
    const bucket = layers.get(l) ?? []
    bucket.push(id)
    layers.set(l, bucket)
  }

  const boxWidth = Math.min(248, Math.max(144, Math.ceil(maxNodeUnits * 7.2 + 28)))
  const boxHeight = Math.max(38, 22 + maxNodeLines * 15)
  const edgePillSpace = isHorizontal
    ? Math.ceil(maxEdgeLabelUnits * 6.4 + 28)
    : maxEdgeLabelLines > 0
      ? 24 + maxEdgeLabelLines * 14
      : 0
  const gapPrimary = Math.max(52, edgePillSpace)
  const gapCross = 26
  const padX = 28
  const headerH = 40
  const padBottom = 24

  let maxBucketSize = 1
  for (const bucket of layers.values()) {
    maxBucketSize = Math.max(maxBucketSize, bucket.length)
  }

  const layerCount = maxLayer + 1
  const width = isHorizontal
    ? Math.max(360, padX * 2 + layerCount * boxWidth + Math.max(0, layerCount - 1) * gapPrimary)
    : Math.max(360, padX * 2 + maxBucketSize * boxWidth + Math.max(0, maxBucketSize - 1) * gapCross)
  const height = isHorizontal
    ? Math.max(
        160,
        headerH + padBottom + maxBucketSize * boxHeight + Math.max(0, maxBucketSize - 1) * gapCross
      )
    : Math.max(
        160,
        headerH + padBottom + layerCount * boxHeight + Math.max(0, layerCount - 1) * gapPrimary
      )

  const coords = new Map<string, { x: number; y: number; cx: number; cy: number }>()
  for (let l = 0; l <= maxLayer; l += 1) {
    const visualLayer = isReversed ? maxLayer - l : l
    const bucket = layers.get(l) ?? []
    if (isHorizontal) {
      const colSpan = bucket.length * boxHeight + Math.max(0, bucket.length - 1) * gapCross
      const startY = headerH + Math.max(0, (height - headerH - padBottom - colSpan) / 2)
      const x = padX + visualLayer * (boxWidth + gapPrimary)
      bucket.forEach((id, idx) => {
        const y = startY + idx * (boxHeight + gapCross)
        coords.set(id, { x, y, cx: x + boxWidth / 2, cy: y + boxHeight / 2 })
      })
    } else {
      const rowSpan = bucket.length * boxWidth + Math.max(0, bucket.length - 1) * gapCross
      const startX = Math.max(padX, (width - rowSpan) / 2)
      const y = headerH + visualLayer * (boxHeight + gapPrimary)
      bucket.forEach((id, idx) => {
        const x = startX + idx * (boxWidth + gapCross)
        coords.set(id, { x, y, cx: x + boxWidth / 2, cy: y + boxHeight / 2 })
      })
    }
  }

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<defs><marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker></defs>`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padX}" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(header.slice(0, 48))}</text>`
  ]

  // Draw ONLY actual parsed edges (never synthetic adjacent edges!)
  edges.forEach((edge, edgeIdx) => {
    const a = coords.get(edge.from)
    const b = coords.get(edge.to)
    if (!a || !b) return
    const dashAttr = edge.dashed ? ' stroke-dasharray="5 3"' : ''
    let x1 = a.cx
    let y1 = a.cy
    let x2 = b.cx
    let y2 = b.cy

    if (edge.from === edge.to) {
      const lx = a.x + boxWidth
      const ly = a.cy
      parts.push(
        `<path d="M ${lx} ${ly - 6} C ${lx + 28} ${ly - 20}, ${lx + 28} ${ly + 20}, ${lx} ${ly + 6}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr} marker-end="url(#arr)" />`
      )
      return
    }

    if (isHorizontal) {
      if (b.cx >= a.cx) {
        x1 = a.x + boxWidth
        x2 = b.x
      } else {
        x1 = a.x
        x2 = b.x + boxWidth
      }
    } else {
      if (b.cy >= a.cy) {
        y1 = a.y + boxHeight
        y2 = b.y
      } else {
        y1 = a.y
        y2 = b.y + boxHeight
      }
    }

    const midX = (x1 + x2) / 2
    const midY = (y1 + y2) / 2
    const d = isHorizontal
      ? `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`
      : `M ${x1} ${y1} C ${x1} ${midY}, ${x2} ${midY}, ${x2} ${y2}`

    parts.push(
      `<path d="${d}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr} marker-end="url(#arr)" />`
    )
    const wrappedEdge = wrappedEdgeLabels[edgeIdx]
    if (edge.label && wrappedEdge) {
      const pillW = Math.max(32, Math.ceil(wrappedEdge.maxUnits * 6.4 + 14))
      const pillH = Math.max(18, 6 + wrappedEdge.lines.length * 13)
      parts.push(
        `<g><title>${escapeXml(edge.label)}</title>`,
        `<rect x="${midX - pillW / 2}" y="${midY - pillH / 2}" width="${pillW}" height="${pillH}" rx="4" fill="${bg}" stroke="${stroke}" stroke-width="0.8" />`,
        renderSvgTextElement({
          x: midX,
          cy: midY,
          lines: wrappedEdge.lines,
          fontSize: 10,
          fill: muted
        }),
        '</g>'
      )
    }
  })

  // Draw EVERY parsed node with multi-line wrapping + full <title> tooltip (zero silent truncation!)
  for (const id of nodeOrder) {
    const node = nodeMap.get(id)
    const pos = coords.get(id)
    if (!node || !pos) continue
    const wrapped = wrappedNodes.get(id) ?? {
      lines: [node.label],
      maxUnits: measureVisualUnits(node.label),
      truncated: false
    }
    const rx = node.shape === 'round' ? 18 : node.shape === 'circle' ? 19 : 8
    parts.push(`<g><title>${escapeXml(node.label)}</title>`)
    if (node.shape === 'diamond') {
      const pts = `${pos.cx},${pos.y} ${pos.x + boxWidth},${pos.cy} ${pos.cx},${pos.y + boxHeight} ${pos.x},${pos.cy}`
      parts.push(
        `<polygon points="${pts}" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`
      )
    } else {
      parts.push(
        `<rect x="${pos.x}" y="${pos.y}" width="${boxWidth}" height="${boxHeight}" rx="${rx}" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`
      )
    }
    parts.push(
      renderSvgTextElement({
        x: pos.cx,
        cy: pos.cy,
        lines: wrapped.lines,
        fontSize: 12,
        fill: fg
      }),
      '</g>'
    )
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  const result: MermaidRenderResult = {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: nodeOrder.length,
    edgeCount: edges.length,
    supported: true,
    notice: hasTruncatedLabel
      ? 'Long labels were abbreviated with "…"; switch to Source to inspect full text.'
      : undefined
  }
  cacheResult(key, result)
  return result
}

function cacheResult(key: string, result: MermaidRenderResult): void {
  if (svgCache.size > 256) {
    const firstKey = svgCache.keys().next().value
    if (firstKey) svgCache.delete(firstKey)
  }
  svgCache.set(key, result)
}

export function renderMermaidToCachedSvgDataUri(code: string, dark = false): string {
  return renderMermaidDiagram(code, dark).dataUri
}

export function buildInteractiveMermaidHtml(code: string, dark = false): string {
  const safeCode = escapeXml(code)
  const bg = dark ? '#09090b' : '#ffffff'
  const fg = dark ? '#fafafa' : '#18181b'
  const rendered = renderMermaidDiagram(code, dark)
  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<style>body{margin:0;padding:16px;background:${bg};color:${fg};font-family:system-ui,sans-serif;}.canvas{overflow:auto;padding:8px;border-radius:10px;}img{max-width:none;height:auto;display:block;margin:0 auto;}pre{margin-top:16px;padding:12px;border-radius:8px;background:rgba(127,127,127,0.12);overflow:auto;font-size:12px;}</style>`,
    '</head><body>',
    `<div class="canvas"><img src="${rendered.dataUri}" width="${rendered.width}" height="${rendered.height}" alt="Mermaid diagram (${rendered.nodeCount} nodes, ${rendered.edgeCount} edges)" /></div>`,
    `<pre><code>${safeCode}</code></pre>`,
    '</body></html>'
  ].join('')
}

/**
 * Renders structured `infographic` DSL blocks into clean isolated HTML/SVG for sandboxed viewing (C17).
 */
export function buildInfographicHtml(
  code: string,
  dark = false
): { html: string; title: string; itemCount: number } {
  const lines = code
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean)
  let title = 'Infographic'
  const items: Array<{ label: string; value?: string; desc?: string }> = []
  let current: { label: string; value?: string; desc?: string } | null = null

  for (const line of lines) {
    const titleMatch = line.match(/^title\s+(.+)$/i)
    if (titleMatch) {
      title = titleMatch[1].replace(/^["']|["']$/g, '').trim()
      continue
    }
    const labelMatch = line.match(/^(?:-\s*)?(?:label|name|heading)\s+(.+)$/i)
    if (labelMatch) {
      if (current) items.push(current)
      current = { label: labelMatch[1].replace(/^["']|["']$/g, '').trim() }
      continue
    }
    const valMatch = line.match(/^(?:value|metric|score|count)\s+(.+)$/i)
    if (valMatch && current) {
      current.value = valMatch[1].replace(/^["']|["']$/g, '').trim()
      continue
    }
    const descMatch = line.match(/^(?:desc|description|detail|subtitle)\s+(.+)$/i)
    if (descMatch && current) {
      current.desc = descMatch[1].replace(/^["']|["']$/g, '').trim()
      continue
    }
    const bulletMatch = line.match(/^[-*]\s+(.+)$/)
    if (bulletMatch) {
      if (current) items.push(current)
      const [l, ...rest] = bulletMatch[1].split(/[:—-]\s+/)
      current = { label: l.trim(), desc: rest.join(' - ').trim() || undefined }
    }
  }
  if (current) items.push(current)

  const bg = dark ? '#09090b' : '#ffffff'
  const card = dark ? '#18181b' : '#f4f4f5'
  const border = dark ? '#27272a' : '#e4e4e7'
  const fg = dark ? '#fafafa' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const palette = dark
    ? ['#38bdf8', '#a78bfa', '#34d399', '#fbbf24', '#fb7185']
    : ['#0284c7', '#7c3aed', '#059669', '#d97706', '#e11d48']

  const cardsHtml =
    items.length > 0
      ? items
          .map((item, idx) => {
            const accent = palette[idx % palette.length]
            return `<div class="card" style="border-top:3px solid ${accent}"><div class="idx" style="color:${accent}">0${idx + 1}</div><div class="label">${escapeXml(item.label)}</div>${item.value ? `<div class="val">${escapeXml(item.value)}</div>` : ''}${item.desc ? `<div class="desc">${escapeXml(item.desc)}</div>` : ''}</div>`
          })
          .join('')
      : `<pre class="raw">${escapeXml(code)}</pre>`

  const html = [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<style>body{margin:0;padding:18px;background:${bg};color:${fg};font-family:system-ui,-apple-system,sans-serif;}h2{margin:0 0 14px;font-size:16px;font-weight:700;}.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:12px;}.card{background:${card};border:1px solid ${border};border-radius:10px;padding:12px;}.idx{font-size:11px;font-weight:700;margin-bottom:4px;}.label{font-size:13px;font-weight:600;margin-bottom:4px;}.val{font-size:18px;font-weight:700;margin-bottom:4px;}.desc{font-size:12px;color:${muted};line-height:1.4;}.raw{font-size:12px;background:${card};padding:12px;border-radius:8px;overflow:auto;}</style>`,
    '</head><body>',
    `<h2>${escapeXml(title)}</h2><div class="grid">${cardsHtml}</div>`,
    '</body></html>'
  ].join('')

  return { html, title, itemCount: items.length }
}
