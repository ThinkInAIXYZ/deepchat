/**
 * Pooled singleton content-hash SVG pipeline for Mermaid diagrams inside virtualized chat streams.
 * Uses a real topological DAG layout engine (supporting branching, subgraphs, edge labels, LR/TD
 * directions, sequence diagrams, class diagrams, and unbounded node counts with zero silent
 * truncation) and caches by content hash.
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

interface ParsedSubgraph {
  key: string
  id: string
  title: string
  depth: number
  parentKey?: string
  memberNodeIds: Set<string>
  childKeys: string[]
}

interface ParsedClass {
  id: string
  displayName: string
  stereotype?: string
  members: string[]
}

type UmlMarkerKind = 'inherit' | 'comp' | 'agg' | 'arrow'

interface ParsedClassRelation {
  left: string
  right: string
  op: string
  dashed: boolean
  layoutFrom: string
  layoutTo: string
  pathFrom: string
  pathTo: string
  markerStart?: UmlMarkerKind
  markerEnd?: UmlMarkerKind
  startCard?: string
  endCard?: string
  label?: string
}

function stripWrappingQuotes(value: string): string {
  const trimmed = value.trim()
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    const quote = trimmed[0]
    const inner = trimmed.slice(1, -1)
    return (quote === '"' ? inner.replace(/\\"/g, '"') : inner.replace(/\\'/g, "'")).trim()
  }
  return trimmed
}

function parseNodeToken(raw: string): ParsedNode | null {
  const token = raw.trim().replace(/;$/, '').trim()
  if (!token) return null

  const patterns: Array<{ re: RegExp; shape: ParsedNode['shape'] }> = [
    { re: /^([A-Za-z0-9_.-]+)\s*\(\((.+)\)\)$/, shape: 'circle' },
    { re: /^([A-Za-z0-9_.-]+)\s*\(\[(.+)\]\)$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.-]+)\s*\[\[(.+)\]\]$/, shape: 'rect' },
    { re: /^([A-Za-z0-9_.-]+)\s*\[\((.+)\)\]$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.-]+)\s*\{\{(.+)\}\}$/, shape: 'diamond' },
    { re: /^([A-Za-z0-9_.-]+)\s*\[(.+)\]$/, shape: 'rect' },
    { re: /^([A-Za-z0-9_.-]+)\s*\((.+)\)$/, shape: 'round' },
    { re: /^([A-Za-z0-9_.-]+)\s*\{(.+)\}$/, shape: 'diamond' },
    { re: /^([A-Za-z0-9_.-]+)$/, shape: 'rect' }
  ]

  for (const { re, shape } of patterns) {
    const match = token.match(re)
    if (match) {
      const id = match[1].trim()
      const label = match[2] !== undefined ? stripWrappingQuotes(match[2]) || id : id
      return { id, label, shape }
    }
  }

  const fallbackId = token.replace(/[^A-Za-z0-9_.-]+/g, '_').slice(0, 32)
  if (!fallbackId) return null
  return { id: fallbackId, label: stripWrappingQuotes(token), shape: 'rect' }
}

interface MatchedEdgeOp {
  end: number
  label?: string
  dashed: boolean
}

const SIMPLE_EDGE_OP_RE = /(?:-+\.+-+>|-\.+-+|-->>|->>|<-+->|-{2,}>|={2,}>|-{3,}|={3,}|->)/y

function splitTopLevelAmpersands(expr: string): string[] {
  const parts: string[] = []
  let buf = ''
  let quote: '"' | "'" | null = null
  let bracketDepth = 0

  for (let i = 0; i < expr.length; i += 1) {
    const ch = expr[i]
    if (quote) {
      buf += ch
      if (ch === '\\' && i + 1 < expr.length) {
        buf += expr[i + 1]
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
    if (ch === '&' && bracketDepth === 0) {
      const piece = buf.trim()
      if (piece) parts.push(piece)
      buf = ''
      continue
    }
    buf += ch
  }

  const tail = buf.trim()
  if (tail) parts.push(tail)
  return parts
}

function scanInlineEdgeLabel(
  line: string,
  start: number,
  openSeq: string,
  closeSeqs: string[],
  dashed: boolean
): MatchedEdgeOp | null {
  if (!line.startsWith(openSeq, start)) return null
  const afterOpen = start + openSeq.length
  if (afterOpen >= line.length || !/\s/.test(line[afterOpen])) return null

  let quote: '"' | "'" | null = null
  for (let i = afterOpen; i < line.length; i += 1) {
    const ch = line[i]
    if (quote) {
      if (ch === '\\' && i + 1 < line.length) {
        i += 1
        continue
      }
      if (ch === quote) quote = null
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      continue
    }
    if (ch === '[' || ch === '(' || ch === '{') return null
    for (const closeSeq of closeSeqs) {
      if (line.startsWith(closeSeq, i)) {
        const rawLabel = line.slice(afterOpen, i).trim()
        if (!rawLabel) return null
        return {
          end: i + closeSeq.length,
          label: stripWrappingQuotes(rawLabel),
          dashed
        }
      }
    }
  }
  return null
}

function matchPipeLabelAt(line: string, start: number): { end: number; label: string } | null {
  let i = start
  while (i < line.length && /\s/.test(line[i])) i += 1
  if (line[i] !== '|') return null
  let quote: '"' | "'" | null = null
  for (let j = i + 1; j < line.length; j += 1) {
    const ch = line[j]
    if (quote) {
      if (ch === '\\' && j + 1 < line.length) {
        j += 1
        continue
      }
      if (ch === quote) quote = null
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      continue
    }
    if (ch === '|') {
      return {
        end: j + 1,
        label: stripWrappingQuotes(line.slice(i + 1, j))
      }
    }
  }
  return null
}

function matchEdgeOperatorAt(line: string, start: number): MatchedEdgeOp | null {
  const inlineMatch =
    scanInlineEdgeLabel(line, start, '--', ['-->', '---'], false) ??
    scanInlineEdgeLabel(line, start, '-.', ['.->', '.-'], true) ??
    scanInlineEdgeLabel(line, start, '==', ['==>', '==='], false)

  if (inlineMatch) {
    const pipe = matchPipeLabelAt(line, inlineMatch.end)
    if (pipe) {
      return {
        end: pipe.end,
        label: pipe.label || inlineMatch.label,
        dashed: inlineMatch.dashed
      }
    }
    return inlineMatch
  }

  SIMPLE_EDGE_OP_RE.lastIndex = start
  const opMatch = SIMPLE_EDGE_OP_RE.exec(line)
  if (!opMatch) return null
  const opStr = opMatch[0]
  let end = start + opStr.length
  let label: string | undefined
  const pipe = matchPipeLabelAt(line, end)
  if (pipe) {
    end = pipe.end
    label = pipe.label
  }
  return {
    end,
    label,
    dashed: opStr.includes('-.')
  }
}

function splitChainedEdges(
  line: string
): Array<{ fromRaw: string; toRaw: string; label?: string; dashed?: boolean }> {
  // Split chained statements like `A --> B --> C`, `A -->|yes| B`, or `A -- yes --> B`
  // while ignoring edge operators and `&` inside quotes or node shape brackets.
  const results: Array<{ fromRaw: string; toRaw: string; label?: string; dashed?: boolean }> = []
  const tokens: string[] = []
  const ops: Array<{ label?: string; dashed?: boolean }> = []

  let quote: '"' | "'" | null = null
  let bracketDepth = 0
  let lastIndex = 0

  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]
    if (quote) {
      if (ch === '\\' && i + 1 < line.length) {
        i += 1
        continue
      }
      if (ch === quote) quote = null
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      continue
    }
    if (ch === '[' || ch === '(' || ch === '{') {
      bracketDepth += 1
      continue
    }
    if ((ch === ']' || ch === ')' || ch === '}') && bracketDepth > 0) {
      bracketDepth -= 1
      continue
    }
    if (bracketDepth === 0) {
      const matched = matchEdgeOperatorAt(line, i)
      if (matched) {
        tokens.push(line.slice(lastIndex, i).trim())
        ops.push({ label: matched.label, dashed: matched.dashed })
        lastIndex = matched.end
        i = matched.end - 1
      }
    }
  }

  if (ops.length === 0) return results
  tokens.push(line.slice(lastIndex).trim())

  for (let i = 0; i < ops.length; i += 1) {
    const leftGroup = splitTopLevelAmpersands(tokens[i])
    const rightGroup = splitTopLevelAmpersands(tokens[i + 1])
    for (const l of leftGroup) {
      for (const r of rightGroup) {
        results.push({ fromRaw: l, toRaw: r, label: ops[i].label, dashed: ops[i].dashed })
      }
    }
  }
  return results
}

function assignTopologicalLayers(
  nodeOrder: string[],
  edges: Array<{ from: string; to: string }>
): { layerById: Map<string, number>; maxLayer: number } {
  const inDegree = new Map<string, number>()
  const outgoing = new Map<string, string[]>()
  for (const id of nodeOrder) {
    inDegree.set(id, 0)
    outgoing.set(id, [])
  }
  for (const e of edges) {
    if (e.from === e.to) continue
    if (!outgoing.has(e.from) || !inDegree.has(e.to)) continue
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

  let maxLayer = 0
  for (const l of layerById.values()) {
    maxLayer = Math.max(maxLayer, l)
  }
  return { layerById, maxLayer }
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
  const participantLabels = new Map<string, string>()
  const messages: Array<{ from: string; to: string; label: string; dashed: boolean }> = []
  const addParticipant = (rawId: string, rawLabel?: string) => {
    const id = stripWrappingQuotes(rawId)
    if (!id) return
    if (!participants.includes(id)) participants.push(id)
    if (rawLabel !== undefined) {
      const label = stripWrappingQuotes(rawLabel)
      if (label) {
        participantLabels.set(id, label)
        return
      }
    }
    if (!participantLabels.has(id)) {
      participantLabels.set(id, id)
    }
  }

  for (const line of lines.slice(1)) {
    const partAliasMatch = line.match(/^(?:participant|actor)\s+(.+?)\s+as\s+(.+)$/i)
    if (partAliasMatch) {
      addParticipant(partAliasMatch[1], partAliasMatch[2])
      continue
    }
    const partPlainMatch = line.match(/^(?:participant|actor)\s+(.+)$/i)
    if (partPlainMatch) {
      addParticipant(partPlainMatch[1])
      continue
    }
    const msgMatch = line.match(/^(.+?)\s*(-->>|->>|-->|->)\s*[+-]?\s*([^:]+?)\s*:\s*(.*)$/)
    if (msgMatch) {
      const from = stripWrappingQuotes(msgMatch[1])
      const op = msgMatch[2]
      const to = stripWrappingQuotes(msgMatch[3])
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
    const displayLabel = participantLabels.get(p) ?? p
    const wrapped = wrapLabelLines(displayLabel, 20, 2)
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
    const displayLabel = participantLabels.get(p) ?? p
    const wrapped = wrappedParticipants.get(p) ?? {
      lines: [displayLabel],
      maxUnits: measureVisualUnits(displayLabel),
      truncated: false
    }
    parts.push(
      `<line x1="${cx}" y1="${topY + partBoxH}" x2="${cx}" y2="${height - 18}" stroke="${stroke}" stroke-dasharray="4 4" />`,
      `<g data-participant-id="${escapeXml(p)}"><title>${escapeXml(displayLabel)}</title>`,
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

const CLASS_ID_SRC = '(?:`[^`]+`|[A-Za-z0-9_]+(?:[.-][A-Za-z0-9_]+)*(?:~[^~]+~)?)'
const CLASS_INLINE_BLOCK_RE = new RegExp(
  `^class\\s+(${CLASS_ID_SRC})(?:\\s*\\[\\s*(.+?)\\s*\\])?\\s*\\{(.*)\\}$`
)
const CLASS_OPEN_BLOCK_RE = new RegExp(
  `^class\\s+(${CLASS_ID_SRC})(?:\\s*\\[\\s*(.+?)\\s*\\])?\\s*\\{$`
)
const CLASS_DECL_RE = new RegExp(
  `^class\\s+(${CLASS_ID_SRC})(?:\\s*\\[\\s*(.+?)\\s*\\])?(?:\\s*:::\\S+)?$`
)
const CLASS_ANNOTATION_RE = new RegExp(`^(<<[^>]+>>)\\s+(${CLASS_ID_SRC})$`)
const CLASS_RELATION_RE = new RegExp(
  `^(${CLASS_ID_SRC})(?:\\s+"([^"]+)")?\\s*(<\\|--|--\\|>|<\\|\\.\\.|\\.\\.\\|>|\\*--|--\\*|o--|--o|<-->|<--|-->|<\\.\\.|\\.\\.>|--|\\.\\.)\\s*(?:"([^"]+)"\\s+)?(${CLASS_ID_SRC})(?:\\s*:\\s*(.+))?$`
)
const CLASS_MEMBER_RE = new RegExp(`^(${CLASS_ID_SRC})\\s*:\\s*(.+)$`)

function cleanClassId(raw: string): string {
  const trimmed = raw.trim()
  if (trimmed.length >= 2 && trimmed.startsWith('`') && trimmed.endsWith('`')) {
    return trimmed.slice(1, -1).trim()
  }
  return trimmed
}

function buildClassRelation(
  left: string,
  right: string,
  op: string,
  leftCard?: string,
  rightCard?: string,
  label?: string
): ParsedClassRelation {
  const dashed = op.includes('..')
  switch (op) {
    case '<|--':
    case '<|..':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: right,
        pathTo: left,
        markerEnd: 'inherit',
        startCard: rightCard,
        endCard: leftCard,
        label
      }
    case '--|>':
    case '..|>':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: right,
        layoutTo: left,
        pathFrom: left,
        pathTo: right,
        markerEnd: 'inherit',
        startCard: leftCard,
        endCard: rightCard,
        label
      }
    case '*--':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: right,
        pathTo: left,
        markerEnd: 'comp',
        startCard: rightCard,
        endCard: leftCard,
        label
      }
    case '--*':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: right,
        layoutTo: left,
        pathFrom: left,
        pathTo: right,
        markerEnd: 'comp',
        startCard: leftCard,
        endCard: rightCard,
        label
      }
    case 'o--':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: right,
        pathTo: left,
        markerEnd: 'agg',
        startCard: rightCard,
        endCard: leftCard,
        label
      }
    case '--o':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: right,
        layoutTo: left,
        pathFrom: left,
        pathTo: right,
        markerEnd: 'agg',
        startCard: leftCard,
        endCard: rightCard,
        label
      }
    case '<--':
    case '<..':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: right,
        layoutTo: left,
        pathFrom: right,
        pathTo: left,
        markerEnd: 'arrow',
        startCard: rightCard,
        endCard: leftCard,
        label
      }
    case '-->':
    case '..>':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: left,
        pathTo: right,
        markerEnd: 'arrow',
        startCard: leftCard,
        endCard: rightCard,
        label
      }
    case '<-->':
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: left,
        pathTo: right,
        markerStart: 'arrow',
        markerEnd: 'arrow',
        startCard: leftCard,
        endCard: rightCard,
        label
      }
    default:
      return {
        left,
        right,
        op,
        dashed,
        layoutFrom: left,
        layoutTo: right,
        pathFrom: left,
        pathTo: right,
        startCard: leftCard,
        endCard: rightCard,
        label
      }
  }
}

function renderClassDiagramSvg(code: string, dark: boolean): MermaidRenderResult {
  const rawLines = code
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('%%'))

  const header = rawLines[0] ?? 'classDiagram'
  const classes = new Map<string, ParsedClass>()
  const classOrder: string[] = []
  const relations: ParsedClassRelation[] = []
  const blockStack: Array<{ kind: 'class'; classId: string } | { kind: 'namespace' }> = []
  let isHorizontal = false
  let isReversed = false
  let unparsedLines = 0

  const ensureClass = (rawId: string, rawDisplayName?: string): ParsedClass => {
    const id = cleanClassId(rawId)
    let cls = classes.get(id)
    if (!cls) {
      cls = {
        id,
        displayName: rawDisplayName ? stripWrappingQuotes(rawDisplayName) || id : id,
        members: []
      }
      classes.set(id, cls)
      classOrder.push(id)
    } else if (rawDisplayName) {
      const nextDisplay = stripWrappingQuotes(rawDisplayName)
      if (nextDisplay) cls.displayName = nextDisplay
    }
    return cls
  }

  const pushClassBodyItems = (cls: ParsedClass, body: string) => {
    for (const part of body.split(';')) {
      const member = part.trim()
      if (!member) continue
      if (/^<<[^>]+>>$/.test(member)) {
        cls.stereotype = member
      } else {
        cls.members.push(member)
      }
    }
  }

  for (const line of rawLines.slice(1)) {
    const top = blockStack[blockStack.length - 1]
    if (top?.kind === 'class') {
      if (line === '}') {
        blockStack.pop()
        continue
      }
      const cls = classes.get(top.classId)
      if (line.endsWith('}')) {
        if (cls) pushClassBodyItems(cls, line.slice(0, -1))
        blockStack.pop()
        continue
      }
      if (cls) pushClassBodyItems(cls, line)
      continue
    }

    if (top?.kind === 'namespace' && line === '}') {
      blockStack.pop()
      continue
    }

    const dirMatch = line.match(/^direction\s+(LR|RL|TB|TD|BT)$/i)
    if (dirMatch) {
      const dir = dirMatch[1].toUpperCase()
      isHorizontal = dir === 'LR' || dir === 'RL'
      isReversed = dir === 'RL' || dir === 'BT'
      continue
    }

    if (/^namespace\s+.+\{$/.test(line)) {
      blockStack.push({ kind: 'namespace' })
      continue
    }

    if (
      /^(?:note|style|classDef|cssClass|click|link|callback|title|accTitle|accDescr)\b/i.test(line)
    ) {
      continue
    }

    const inlineBlockMatch = line.match(CLASS_INLINE_BLOCK_RE)
    if (inlineBlockMatch) {
      const cls = ensureClass(inlineBlockMatch[1], inlineBlockMatch[2])
      pushClassBodyItems(cls, inlineBlockMatch[3])
      continue
    }

    const openBlockMatch = line.match(CLASS_OPEN_BLOCK_RE)
    if (openBlockMatch) {
      const cls = ensureClass(openBlockMatch[1], openBlockMatch[2])
      blockStack.push({ kind: 'class', classId: cls.id })
      continue
    }

    const declMatch = line.match(CLASS_DECL_RE)
    if (declMatch) {
      ensureClass(declMatch[1], declMatch[2])
      continue
    }

    const annotationMatch = line.match(CLASS_ANNOTATION_RE)
    if (annotationMatch) {
      const cls = ensureClass(annotationMatch[2])
      cls.stereotype = annotationMatch[1]
      continue
    }

    const relMatch = line.match(CLASS_RELATION_RE)
    if (relMatch) {
      const leftCls = ensureClass(relMatch[1])
      const rightCls = ensureClass(relMatch[5])
      relations.push(
        buildClassRelation(
          leftCls.id,
          rightCls.id,
          relMatch[3],
          relMatch[2]?.trim(),
          relMatch[4]?.trim(),
          relMatch[6]?.trim()
        )
      )
      continue
    }

    const memberMatch = line.match(CLASS_MEMBER_RE)
    if (memberMatch) {
      const cls = ensureClass(memberMatch[1])
      pushClassBodyItems(cls, memberMatch[2])
      continue
    }

    unparsedLines += 1
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'

  if (classOrder.length === 0 && relations.length === 0) {
    const width = 460
    const height = 110
    const svgMarkup = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
      `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
      `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${escapeXml(header.slice(0, 48))}</text>`,
      `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">No valid classDiagram classes or relationships could be parsed — switch to Source to inspect.</text>`,
      '</svg>'
    ].join('')
    return {
      dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
      width,
      height,
      nodeCount: 0,
      edgeCount: 0,
      supported: false,
      notice:
        'No valid classDiagram classes or relationships could be parsed — inspect full syntax in Source view.'
    }
  }

  let hasTruncatedLabel = false
  const wrappedTitles = new Map<string, WrappedLabel>()
  const wrappedMembers = new Map<string, WrappedLabel[]>()
  let maxUnits = 14

  for (const id of classOrder) {
    const cls = classes.get(id)!
    const wrappedTitle = wrapLabelLines(cls.displayName, 28, 2)
    if (wrappedTitle.truncated) hasTruncatedLabel = true
    wrappedTitles.set(id, wrappedTitle)
    maxUnits = Math.max(maxUnits, wrappedTitle.maxUnits)
    if (cls.stereotype) {
      maxUnits = Math.max(maxUnits, measureVisualUnits(cls.stereotype))
    }
    const memberWraps = cls.members.map((member) => {
      const wrapped = wrapLabelLines(member, 34, 2)
      if (wrapped.truncated) hasTruncatedLabel = true
      maxUnits = Math.max(maxUnits, wrapped.maxUnits)
      return wrapped
    })
    wrappedMembers.set(id, memberWraps)
  }

  const wrappedEdgeLabels = relations.map((rel) => {
    if (!rel.label) return null
    const wrapped = wrapLabelLines(rel.label, 24, 2)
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

  const boxWidth = Math.min(290, Math.max(152, Math.ceil(maxUnits * 7.0 + 28)))
  const headerHeightById = new Map<string, number>()
  const boxHeightById = new Map<string, number>()

  for (const id of classOrder) {
    const cls = classes.get(id)!
    const titleLines = wrappedTitles.get(id)?.lines.length ?? 1
    const memberWraps = wrappedMembers.get(id) ?? []
    const clsHeaderH = (cls.stereotype ? 15 : 0) + 16 + titleLines * 16
    headerHeightById.set(id, clsHeaderH)
    if (memberWraps.length === 0) {
      boxHeightById.set(id, Math.max(40, clsHeaderH))
    } else {
      const totalMemberLines = memberWraps.reduce((acc, w) => acc + w.lines.length, 0)
      boxHeightById.set(id, clsHeaderH + 10 + totalMemberLines * 16 + 8)
    }
  }

  const { layerById, maxLayer } = assignTopologicalLayers(
    classOrder,
    relations.map((r) => ({ from: r.layoutFrom, to: r.layoutTo }))
  )

  const layers = new Map<number, string[]>()
  for (const id of classOrder) {
    const l = layerById.get(id) ?? 0
    const bucket = layers.get(l) ?? []
    bucket.push(id)
    layers.set(l, bucket)
  }

  const edgePillSpace = isHorizontal
    ? Math.ceil(maxEdgeLabelUnits * 6.4 + 34)
    : maxEdgeLabelLines > 0
      ? 30 + maxEdgeLabelLines * 14
      : 0
  const gapPrimary = Math.max(isHorizontal ? 72 : 60, edgePillSpace)
  const gapCross = 28
  const padX = 28
  const headerH = 42
  const padBottom = 26

  const coords = new Map<
    string,
    { x: number; y: number; w: number; h: number; cx: number; cy: number }
  >()
  let width = 360
  let height = 180

  if (isHorizontal) {
    const layerCount = maxLayer + 1
    const colHeights: number[] = []
    for (let l = 0; l <= maxLayer; l += 1) {
      const bucket = layers.get(l) ?? []
      const colSpan =
        bucket.reduce((acc, id) => acc + (boxHeightById.get(id) ?? 40), 0) +
        Math.max(0, bucket.length - 1) * gapCross
      colHeights.push(colSpan)
    }
    const maxColHeight = colHeights.reduce((acc, v) => Math.max(acc, v), 0)
    width = Math.max(
      360,
      padX * 2 + layerCount * boxWidth + Math.max(0, layerCount - 1) * gapPrimary
    )
    height = Math.max(180, headerH + padBottom + maxColHeight)

    for (let l = 0; l <= maxLayer; l += 1) {
      const visualLayer = isReversed ? maxLayer - l : l
      const bucket = layers.get(l) ?? []
      const colSpan = colHeights[l] ?? 0
      let y = headerH + Math.max(0, (height - headerH - padBottom - colSpan) / 2)
      const x = padX + visualLayer * (boxWidth + gapPrimary)
      for (const id of bucket) {
        const h = boxHeightById.get(id) ?? 40
        coords.set(id, { x, y, w: boxWidth, h, cx: x + boxWidth / 2, cy: y + h / 2 })
        y += h + gapCross
      }
    }
  } else {
    let maxRowWidth = 0
    const visualOrder: number[] = []
    for (let l = 0; l <= maxLayer; l += 1) {
      visualOrder.push(isReversed ? maxLayer - l : l)
    }
    const rowHeightByLayer = new Map<number, number>()
    for (let l = 0; l <= maxLayer; l += 1) {
      const bucket = layers.get(l) ?? []
      const rowW = bucket.length * boxWidth + Math.max(0, bucket.length - 1) * gapCross
      maxRowWidth = Math.max(maxRowWidth, rowW)
      const rowH = bucket.reduce((acc, id) => Math.max(acc, boxHeightById.get(id) ?? 40), 40)
      rowHeightByLayer.set(l, rowH)
    }

    const totalRowsH =
      visualOrder.reduce((acc, l) => acc + (rowHeightByLayer.get(l) ?? 40), 0) +
      Math.max(0, visualOrder.length - 1) * gapPrimary
    width = Math.max(360, padX * 2 + maxRowWidth)
    height = Math.max(180, headerH + padBottom + totalRowsH)

    let y = headerH
    for (const l of visualOrder) {
      const bucket = layers.get(l) ?? []
      const rowH = rowHeightByLayer.get(l) ?? 40
      const rowW = bucket.length * boxWidth + Math.max(0, bucket.length - 1) * gapCross
      const startX = Math.max(padX, (width - rowW) / 2)
      bucket.forEach((id, idx) => {
        const h = boxHeightById.get(id) ?? 40
        const x = startX + idx * (boxWidth + gapCross)
        const boxY = y + (rowH - h) / 2
        coords.set(id, { x, y: boxY, w: boxWidth, h, cx: x + boxWidth / 2, cy: boxY + h / 2 })
      })
      y += rowH + gapPrimary
    }
  }

  const markerRef = (kind?: UmlMarkerKind): string => {
    switch (kind) {
      case 'inherit':
        return 'url(#uml-inherit)'
      case 'comp':
        return 'url(#uml-comp)'
      case 'agg':
        return 'url(#uml-agg)'
      case 'arrow':
        return 'url(#uml-arrow)'
      default:
        return ''
    }
  }

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    '<defs>',
    `<marker id="uml-inherit" viewBox="0 0 12 12" refX="11" refY="6" markerWidth="10" markerHeight="10" orient="auto-start-reverse"><path d="M 1 1 L 11 6 L 1 11 Z" fill="${bg}" stroke="${muted}" stroke-width="1.3" /></marker>`,
    `<marker id="uml-comp" viewBox="0 0 14 10" refX="13" refY="5" markerWidth="11" markerHeight="8" orient="auto-start-reverse"><path d="M 1 5 L 7 1 L 13 5 L 7 9 Z" fill="${muted}" stroke="${muted}" stroke-width="1" /></marker>`,
    `<marker id="uml-agg" viewBox="0 0 14 10" refX="13" refY="5" markerWidth="11" markerHeight="8" orient="auto-start-reverse"><path d="M 1 5 L 7 1 L 13 5 L 7 9 Z" fill="${bg}" stroke="${muted}" stroke-width="1.2" /></marker>`,
    `<marker id="uml-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="8" markerHeight="8" orient="auto-start-reverse"><path d="M 1 1 L 9 5 L 1 9" fill="none" stroke="${muted}" stroke-width="1.4" /></marker>`,
    '</defs>',
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padX}" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(header.slice(0, 48))}</text>`
  ]

  relations.forEach((rel, relIdx) => {
    const a = coords.get(rel.pathFrom)
    const b = coords.get(rel.pathTo)
    if (!a || !b) return
    const dashAttr = rel.dashed ? ' stroke-dasharray="5 3"' : ''
    const startAttr = rel.markerStart ? ` marker-start="${markerRef(rel.markerStart)}"` : ''
    const endAttr = rel.markerEnd ? ` marker-end="${markerRef(rel.markerEnd)}"` : ''
    const titleText = `${rel.left} ${rel.op} ${rel.right}${rel.label ? ` : ${rel.label}` : ''}`

    if (rel.pathFrom === rel.pathTo) {
      const lx = a.x + a.w
      const ly = a.cy
      parts.push(
        `<g data-relation="${escapeXml(rel.op)}"><title>${escapeXml(titleText)}</title>`,
        `<path d="M ${lx} ${ly - 8} C ${lx + 32} ${ly - 22}, ${lx + 32} ${ly + 22}, ${lx} ${ly + 8}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr}${startAttr}${endAttr} />`,
        '</g>'
      )
      return
    }

    const sameRow = Math.abs(a.cy - b.cy) < Math.min(a.h, b.h) / 2
    const sameCol = Math.abs(a.cx - b.cx) < Math.min(a.w, b.w) / 2
    const connectHorizontal = isHorizontal ? !sameCol : sameRow

    let x1 = a.cx
    let y1 = a.cy
    let x2 = b.cx
    let y2 = b.cy
    if (connectHorizontal) {
      if (b.cx >= a.cx) {
        x1 = a.x + a.w
        x2 = b.x
      } else {
        x1 = a.x
        x2 = b.x + b.w
      }
    } else {
      if (b.cy >= a.cy) {
        y1 = a.y + a.h
        y2 = b.y
      } else {
        y1 = a.y
        y2 = b.y + b.h
      }
    }

    const midX = (x1 + x2) / 2
    const midY = (y1 + y2) / 2
    const d = connectHorizontal
      ? `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`
      : `M ${x1} ${y1} C ${x1} ${midY}, ${x2} ${midY}, ${x2} ${y2}`

    parts.push(
      `<g data-relation="${escapeXml(rel.op)}"><title>${escapeXml(titleText)}</title>`,
      `<path d="${d}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr}${startAttr}${endAttr} />`
    )

    if (rel.startCard) {
      const cx = Math.round((x1 + (x2 - x1) * 0.18 + (connectHorizontal ? 0 : 12)) * 10) / 10
      const cy = Math.round((y1 + (y2 - y1) * 0.18 + (connectHorizontal ? -8 : 0)) * 10) / 10
      parts.push(
        `<text x="${cx}" y="${cy}" text-anchor="middle" font-family="sans-serif" font-size="10" fill="${muted}">${escapeXml(rel.startCard)}</text>`
      )
    }
    if (rel.endCard) {
      const cx = Math.round((x1 + (x2 - x1) * 0.82 + (connectHorizontal ? 0 : 12)) * 10) / 10
      const cy = Math.round((y1 + (y2 - y1) * 0.82 + (connectHorizontal ? -8 : 0)) * 10) / 10
      parts.push(
        `<text x="${cx}" y="${cy}" text-anchor="middle" font-family="sans-serif" font-size="10" fill="${muted}">${escapeXml(rel.endCard)}</text>`
      )
    }

    const wrappedEdge = wrappedEdgeLabels[relIdx]
    if (rel.label && wrappedEdge) {
      const pillW = Math.max(36, Math.ceil(wrappedEdge.maxUnits * 6.4 + 14))
      const pillH = Math.max(18, 6 + wrappedEdge.lines.length * 13)
      parts.push(
        `<rect x="${midX - pillW / 2}" y="${midY - pillH / 2}" width="${pillW}" height="${pillH}" rx="4" fill="${bg}" stroke="${stroke}" stroke-width="0.8" />`,
        renderSvgTextElement({
          x: midX,
          cy: midY,
          lines: wrappedEdge.lines,
          fontSize: 10,
          fill: muted
        })
      )
    }
    parts.push('</g>')
  })

  for (const id of classOrder) {
    const cls = classes.get(id)!
    const pos = coords.get(id)
    if (!pos) continue
    const clsHeaderH = headerHeightById.get(id) ?? 32
    const wrappedTitle = wrappedTitles.get(id) ?? {
      lines: [cls.displayName],
      maxUnits: measureVisualUnits(cls.displayName),
      truncated: false
    }
    const memberWraps = wrappedMembers.get(id) ?? []

    parts.push(
      `<g data-class-id="${escapeXml(cls.id)}"><title>${escapeXml(cls.displayName)}</title>`,
      `<rect x="${pos.x}" y="${pos.y}" width="${pos.w}" height="${pos.h}" rx="6" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`
    )

    if (cls.stereotype) {
      parts.push(
        `<text x="${pos.cx}" y="${pos.y + 14}" text-anchor="middle" font-family="sans-serif" font-size="10" font-style="italic" fill="${muted}">${escapeXml(cls.stereotype)}</text>`
      )
    }

    const headerSectionH = memberWraps.length === 0 ? pos.h : clsHeaderH
    const titleTop = cls.stereotype ? pos.y + 15 : pos.y
    const titleAreaH = headerSectionH - (cls.stereotype ? 15 : 0)
    const titleCenterY = titleTop + titleAreaH / 2
    if (wrappedTitle.lines.length <= 1) {
      const baseline = Math.round((titleCenterY + 12 * 0.34) * 10) / 10
      parts.push(
        `<text x="${pos.cx}" y="${baseline}" text-anchor="middle" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${escapeXml(wrappedTitle.lines[0] ?? cls.displayName)}</text>`
      )
    } else {
      const lineHeight = 15
      const firstY =
        Math.round(
          (titleCenterY - ((wrappedTitle.lines.length - 1) * lineHeight) / 2 + 12 * 0.34) * 10
        ) / 10
      const tspans = wrappedTitle.lines
        .map(
          (line, idx) =>
            `<tspan x="${pos.cx}" dy="${idx === 0 ? 0 : lineHeight}">${escapeXml(line)}</tspan>`
        )
        .join('')
      parts.push(
        `<text x="${pos.cx}" y="${firstY}" text-anchor="middle" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${tspans}</text>`
      )
    }

    if (memberWraps.length > 0) {
      const divY = pos.y + clsHeaderH
      parts.push(
        `<line x1="${pos.x}" y1="${divY}" x2="${pos.x + pos.w}" y2="${divY}" stroke="${accent}" stroke-opacity="0.55" stroke-width="1" />`
      )
      let rowY = divY + 18
      for (const wrappedMember of memberWraps) {
        for (const memberLine of wrappedMember.lines) {
          parts.push(
            `<text x="${pos.x + 12}" y="${rowY}" font-family="monospace" font-size="11" fill="${fg}">${escapeXml(memberLine)}</text>`
          )
          rowY += 16
        }
      }
    }

    parts.push('</g>')
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')

  let notice: string | undefined
  if (unparsedLines > 0) {
    notice =
      'Some classDiagram statements could not be rendered; switch to Source to inspect full syntax.'
  } else if (hasTruncatedLabel) {
    notice = 'Long labels were abbreviated with "…"; switch to Source to inspect full text.'
  }

  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: classOrder.length,
    edgeCount: relations.length,
    supported: true,
    notice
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

  if (lowerHeader.startsWith('classdiagram')) {
    const classRes = renderClassDiagramSvg(code, dark)
    cacheResult(key, classRes)
    return classRes
  }

  const supportedHeader =
    lowerHeader.startsWith('flowchart') ||
    lowerHeader.startsWith('graph') ||
    lowerHeader.startsWith('statediagram')

  const isHorizontal = /\b(LR|RL)\b/i.test(header)
  const isReversed = /\b(RL|BT)\b/i.test(header)

  const nodeMap = new Map<string, ParsedNode>()
  const nodeOrder: string[] = []
  const edges: ParsedEdge[] = []
  const subgraphs: ParsedSubgraph[] = []
  const subgraphStack: ParsedSubgraph[] = []
  const nodeSubgraphPath = new Map<string, string[]>()

  const upsertNode = (raw: string): string | null => {
    const parsed = parseNodeToken(raw)
    if (!parsed) return null
    const existing = nodeMap.get(parsed.id)
    if (!existing) {
      nodeMap.set(parsed.id, parsed)
      nodeOrder.push(parsed.id)
    } else if (
      (parsed.label !== parsed.id && existing.label === existing.id) ||
      (parsed.shape !== 'rect' && existing.shape === 'rect' && parsed.label === existing.label)
    ) {
      nodeMap.set(parsed.id, parsed)
    }
    if (subgraphStack.length > 0 && !nodeSubgraphPath.has(parsed.id)) {
      nodeSubgraphPath.set(
        parsed.id,
        subgraphStack.map((sg) => sg.key)
      )
      for (const sg of subgraphStack) {
        sg.memberNodeIds.add(parsed.id)
      }
    }
    return parsed.id
  }

  for (const line of lines.slice(1)) {
    const subgraphMatch = line.match(/^subgraph(?:\s+(.*))?$/i)
    if (subgraphMatch) {
      const rest = (subgraphMatch[1] ?? '').trim()
      let sgId: string
      let sgTitle: string
      if (!rest) {
        sgId = `subgraph_${subgraphs.length + 1}`
        sgTitle = 'Subgraph'
      } else {
        const bracketMatch = rest.match(/^([A-Za-z0-9_.-]+)\s*\[(.+)\]$/)
        if (bracketMatch) {
          sgId = bracketMatch[1].trim()
          sgTitle = stripWrappingQuotes(bracketMatch[2]) || sgId
        } else {
          sgTitle = stripWrappingQuotes(rest)
          sgId = sgTitle
        }
      }
      const parent = subgraphStack[subgraphStack.length - 1]
      const sg: ParsedSubgraph = {
        key: `sg_${subgraphs.length}`,
        id: sgId,
        title: sgTitle,
        depth: subgraphStack.length,
        parentKey: parent?.key,
        memberNodeIds: new Set<string>(),
        childKeys: []
      }
      if (parent) parent.childKeys.push(sg.key)
      subgraphs.push(sg)
      subgraphStack.push(sg)
      continue
    }

    if (/^end$/i.test(line)) {
      if (subgraphStack.length > 0) subgraphStack.pop()
      continue
    }

    if (/^(direction|style|classDef|class|linkStyle|click)\b/i.test(line)) {
      continue
    }

    const pairs = splitChainedEdges(line)
    if (pairs.length > 0) {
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
  const { layerById, maxLayer } = assignTopologicalLayers(nodeOrder, edges)

  const layers = new Map<number, string[]>()
  for (const id of nodeOrder) {
    const l = layerById.get(id) ?? 0
    const bucket = layers.get(l) ?? []
    bucket.push(id)
    layers.set(l, bucket)
  }

  const nonEmptySubgraphs = subgraphs.filter((sg) => sg.memberNodeIds.size > 0)
  const hasSubgraphs = nonEmptySubgraphs.length > 0
  const maxSubgraphDepth = nonEmptySubgraphs.reduce((acc, sg) => Math.max(acc, sg.depth + 1), 0)

  if (hasSubgraphs) {
    const groupFirstSeen = new Map<string, number>()
    let groupCounter = 0
    for (const id of nodeOrder) {
      const groupKey = (nodeSubgraphPath.get(id) ?? []).join('/')
      if (!groupFirstSeen.has(groupKey)) {
        groupFirstSeen.set(groupKey, groupCounter)
        groupCounter += 1
      }
    }
    for (const [l, bucket] of layers.entries()) {
      const sorted = [...bucket].sort((a, b) => {
        const ga = groupFirstSeen.get((nodeSubgraphPath.get(a) ?? []).join('/')) ?? 0
        const gb = groupFirstSeen.get((nodeSubgraphPath.get(b) ?? []).join('/')) ?? 0
        return ga - gb
      })
      layers.set(l, sorted)
    }
  }

  const boxWidth = Math.min(248, Math.max(144, Math.ceil(maxNodeUnits * 7.2 + 28)))
  const boxHeight = Math.max(38, 22 + maxNodeLines * 15)
  const edgePillSpace = isHorizontal
    ? Math.ceil(maxEdgeLabelUnits * 6.4 + 28)
    : maxEdgeLabelLines > 0
      ? 24 + maxEdgeLabelLines * 14
      : 0
  const gapPrimary = Math.max(
    52,
    edgePillSpace,
    hasSubgraphs ? (isHorizontal ? 36 + maxSubgraphDepth * 28 : 36 + maxSubgraphDepth * 34) : 0
  )
  const gapCross = hasSubgraphs
    ? isHorizontal
      ? 26 + maxSubgraphDepth * 34
      : 26 + maxSubgraphDepth * 24
    : 26
  const padX = 28
  const headerH = 40
  const padBottom = 24

  let maxBucketSize = 1
  for (const bucket of layers.values()) {
    maxBucketSize = Math.max(maxBucketSize, bucket.length)
  }

  const layerCount = maxLayer + 1
  let width = isHorizontal
    ? Math.max(360, padX * 2 + layerCount * boxWidth + Math.max(0, layerCount - 1) * gapPrimary)
    : Math.max(360, padX * 2 + maxBucketSize * boxWidth + Math.max(0, maxBucketSize - 1) * gapCross)
  let height = isHorizontal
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

  interface SubgraphBox {
    sg: ParsedSubgraph
    x: number
    y: number
    w: number
    h: number
  }
  const subgraphBoxes = new Map<string, SubgraphBox>()
  if (hasSubgraphs) {
    const sortedByDepthDesc = [...nonEmptySubgraphs].sort((a, b) => b.depth - a.depth)
    const sgPadX = 16
    const sgPadTop = 30
    const sgPadBottom = 16

    for (const sg of sortedByDepthDesc) {
      let minX = Number.POSITIVE_INFINITY
      let minY = Number.POSITIVE_INFINITY
      let maxX = Number.NEGATIVE_INFINITY
      let maxY = Number.NEGATIVE_INFINITY

      for (const nodeId of sg.memberNodeIds) {
        const pos = coords.get(nodeId)
        if (!pos) continue
        minX = Math.min(minX, pos.x)
        minY = Math.min(minY, pos.y)
        maxX = Math.max(maxX, pos.x + boxWidth)
        maxY = Math.max(maxY, pos.y + boxHeight)
      }
      for (const childKey of sg.childKeys) {
        const childBox = subgraphBoxes.get(childKey)
        if (!childBox) continue
        minX = Math.min(minX, childBox.x)
        minY = Math.min(minY, childBox.y)
        maxX = Math.max(maxX, childBox.x + childBox.w)
        maxY = Math.max(maxY, childBox.y + childBox.h)
      }

      if (!Number.isFinite(minX)) continue
      const x = minX - sgPadX
      const y = minY - sgPadTop
      const contentW = maxX - minX + sgPadX * 2
      const h = maxY - minY + sgPadTop + sgPadBottom
      const titleMinW = Math.ceil(measureVisualUnits(sg.title) * 6.8 + 28)

      let w = contentW
      if (titleMinW > contentW) {
        const proposedRight = x + titleMinW
        let collidesOutside = false
        for (const [nodeId, pos] of coords.entries()) {
          if (sg.memberNodeIds.has(nodeId)) continue
          const overlapsY = pos.y < y + h && pos.y + boxHeight > y
          const overlapsX = pos.x < proposedRight + 10 && pos.x + boxWidth > x
          if (overlapsX && overlapsY) {
            collidesOutside = true
            break
          }
        }
        if (!collidesOutside) {
          w = titleMinW
        }
      }

      subgraphBoxes.set(sg.key, { sg, x, y, w, h })
    }

    let contentMinX = Number.POSITIVE_INFINITY
    let contentMinY = Number.POSITIVE_INFINITY
    let contentMaxX = Number.NEGATIVE_INFINITY
    let contentMaxY = Number.NEGATIVE_INFINITY

    for (const pos of coords.values()) {
      contentMinX = Math.min(contentMinX, pos.x)
      contentMinY = Math.min(contentMinY, pos.y)
      contentMaxX = Math.max(contentMaxX, pos.x + boxWidth)
      contentMaxY = Math.max(contentMaxY, pos.y + boxHeight)
    }
    for (const box of subgraphBoxes.values()) {
      contentMinX = Math.min(contentMinX, box.x)
      contentMinY = Math.min(contentMinY, box.y)
      contentMaxX = Math.max(contentMaxX, box.x + box.w)
      contentMaxY = Math.max(contentMaxY, box.y + box.h)
    }

    const minLeft = 24
    const minTop = 42
    const shiftX = contentMinX < minLeft ? minLeft - contentMinX : 0
    const shiftY = contentMinY < minTop ? minTop - contentMinY : 0

    if (shiftX !== 0 || shiftY !== 0) {
      for (const pos of coords.values()) {
        pos.x += shiftX
        pos.y += shiftY
        pos.cx += shiftX
        pos.cy += shiftY
      }
      for (const box of subgraphBoxes.values()) {
        box.x += shiftX
        box.y += shiftY
      }
      contentMaxX += shiftX
      contentMaxY += shiftY
    }

    width = Math.max(360, Math.ceil(contentMaxX + padX))
    height = Math.max(160, Math.ceil(contentMaxY + padBottom))
  }

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<defs><marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker></defs>`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padX}" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(header.slice(0, 48))}</text>`
  ]

  // Draw subgraph containers behind edges and nodes (shallowest to deepest)
  const orderedSubgraphBoxes = [...subgraphBoxes.values()].sort((a, b) => a.sg.depth - b.sg.depth)
  for (const box of orderedSubgraphBoxes) {
    const maxTitleUnits = Math.max(8, Math.floor((box.w - 24) / 6.8))
    const wrappedTitle = wrapLabelLines(box.sg.title, maxTitleUnits, 1)
    if (wrappedTitle.truncated) hasTruncatedLabel = true
    parts.push(
      `<g data-subgraph="${escapeXml(box.sg.id)}"><title>${escapeXml(box.sg.title)}</title>`,
      `<rect x="${box.x}" y="${box.y}" width="${box.w}" height="${box.h}" rx="10" fill="${accent}" fill-opacity="0.05" stroke="${muted}" stroke-opacity="0.65" stroke-width="1.2" stroke-dasharray="5 3" />`,
      `<text x="${box.x + 12}" y="${box.y + 19}" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(wrappedTitle.lines[0] ?? box.sg.title)}</text>`,
      '</g>'
    )
  }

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
    parts.push(`<g data-node-id="${escapeXml(node.id)}"><title>${escapeXml(node.label)}</title>`)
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
