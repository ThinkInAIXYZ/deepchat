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
  className?: string
}

interface SafeNodeStyle {
  fill?: string
  stroke?: string
  strokeWidth?: string
  strokeDasharray?: string
  color?: string
}

const CSS_NAMED_COLORS: Record<string, string> = {
  aliceblue: '#f0f8ff',
  antiquewhite: '#faebd7',
  aqua: '#00ffff',
  aquamarine: '#7fffd4',
  azure: '#f0ffff',
  beige: '#f5f5dc',
  bisque: '#ffe4c4',
  black: '#000000',
  blanchedalmond: '#ffebcd',
  blue: '#0000ff',
  blueviolet: '#8a2be2',
  brown: '#a52a2a',
  burlywood: '#deb887',
  cadetblue: '#5f9ea0',
  chartreuse: '#7fff00',
  chocolate: '#d2691e',
  coral: '#ff7f50',
  cornflowerblue: '#6495ed',
  cornsilk: '#fff8dc',
  crimson: '#dc143c',
  cyan: '#00ffff',
  darkblue: '#00008b',
  darkcyan: '#008b8b',
  darkgoldenrod: '#b8860b',
  darkgray: '#a9a9a9',
  darkgreen: '#006400',
  darkgrey: '#a9a9a9',
  darkkhaki: '#bdb76b',
  darkmagenta: '#8b008b',
  darkolivegreen: '#556b2f',
  darkorange: '#ff8c00',
  darkorchid: '#9932cc',
  darkred: '#8b0000',
  darksalmon: '#e9967a',
  darkseagreen: '#8fbc8f',
  darkslateblue: '#483d8b',
  darkslategray: '#2f4f4f',
  darkslategrey: '#2f4f4f',
  darkturquoise: '#00ced1',
  darkviolet: '#9400d3',
  deeppink: '#ff1493',
  deepskyblue: '#00bfff',
  dimgray: '#696969',
  dimgrey: '#696969',
  dodgerblue: '#1e90ff',
  firebrick: '#b22222',
  floralwhite: '#fffaf0',
  forestgreen: '#228b22',
  fuchsia: '#ff00ff',
  gainsboro: '#dcdcdc',
  ghostwhite: '#f8f8ff',
  gold: '#ffd700',
  goldenrod: '#daa520',
  gray: '#808080',
  green: '#008000',
  greenyellow: '#adff2f',
  grey: '#808080',
  honeydew: '#f0fff0',
  hotpink: '#ff69b4',
  indianred: '#cd5c5c',
  indigo: '#4b0082',
  ivory: '#fffff0',
  khaki: '#f0e68c',
  lavender: '#e6e6fa',
  lavenderblush: '#fff0f5',
  lawngreen: '#7cfc00',
  lemonchiffon: '#fffacd',
  lightblue: '#add8e6',
  lightcoral: '#f08080',
  lightcyan: '#e0ffff',
  lightgoldenrodyellow: '#fafad2',
  lightgray: '#d3d3d3',
  lightgreen: '#90ee90',
  lightgrey: '#d3d3d3',
  lightpink: '#ffb6c1',
  lightsalmon: '#ffa07a',
  lightseagreen: '#20b2aa',
  lightskyblue: '#87cefa',
  lightslategray: '#778899',
  lightslategrey: '#778899',
  lightsteelblue: '#b0c4de',
  lightyellow: '#ffffe0',
  lime: '#00ff00',
  limegreen: '#32cd32',
  linen: '#faf0e6',
  magenta: '#ff00ff',
  maroon: '#800000',
  mediumaquamarine: '#66cdaa',
  mediumblue: '#0000cd',
  mediumorchid: '#ba55d3',
  mediumpurple: '#9370db',
  mediumseagreen: '#3cb371',
  mediumslateblue: '#7b68ee',
  mediumspringgreen: '#00fa9a',
  mediumturquoise: '#48d1cc',
  mediumvioletred: '#c71585',
  midnightblue: '#191970',
  mintcream: '#f5fffa',
  mistyrose: '#ffe4e1',
  moccasin: '#ffe4b5',
  navajowhite: '#ffdead',
  navy: '#000080',
  oldlace: '#fdf5e6',
  olive: '#808000',
  olivedrab: '#6b8e23',
  orange: '#ffa500',
  orangered: '#ff4500',
  orchid: '#da70d6',
  palegoldenrod: '#eee8aa',
  palegreen: '#98fb98',
  paleturquoise: '#afeeee',
  palevioletred: '#db7093',
  papayawhip: '#ffefd5',
  peachpuff: '#ffdab9',
  peru: '#cd853f',
  pink: '#ffc0cb',
  plum: '#dda0dd',
  powderblue: '#b0e0e6',
  purple: '#800080',
  rebeccapurple: '#663399',
  red: '#ff0000',
  rosybrown: '#bc8f8f',
  royalblue: '#4169e1',
  saddlebrown: '#8b4513',
  salmon: '#fa8072',
  sandybrown: '#f4a460',
  seagreen: '#2e8b57',
  seashell: '#fff5ee',
  sienna: '#a0522d',
  silver: '#c0c0c0',
  skyblue: '#87ceeb',
  slateblue: '#6a5acd',
  slategray: '#708090',
  slategrey: '#708090',
  snow: '#fffafa',
  springgreen: '#00ff7f',
  steelblue: '#4682b4',
  tan: '#d2b48c',
  teal: '#008080',
  thistle: '#d8bfd8',
  tomato: '#ff6347',
  turquoise: '#40e0d0',
  violet: '#ee82ee',
  wheat: '#f5deb3',
  white: '#ffffff',
  whitesmoke: '#f5f5f5',
  yellow: '#ffff00',
  yellowgreen: '#9acd32'
}

const HEX_COLOR_RE = /^#(?:[0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/i
const RGB_COLOR_RE =
  /^rgba?\(\s*(\d{1,3}(?:\.\d+)?%?)\s*(?:,\s*|\s+)(\d{1,3}(?:\.\d+)?%?)\s*(?:,\s*|\s+)(\d{1,3}(?:\.\d+)?%?)(?:\s*(?:,|\/)\s*(0|1|0?\.\d+|\d{1,3}(?:\.\d+)?%))?\s*\)$/i
const HSL_COLOR_RE =
  /^hsla?\(\s*(\d{1,3}(?:\.\d+)?)(?:deg)?\s*(?:,\s*|\s+)(\d{1,3}(?:\.\d+)?)%\s*(?:,\s*|\s+)(\d{1,3}(?:\.\d+)?)%(?:\s*(?:,|\/)\s*(0|1|0?\.\d+|\d{1,3}(?:\.\d+)?%))?\s*\)$/i

function parseRgbChannel(token: string): number | null {
  if (token.endsWith('%')) {
    const pct = Number(token.slice(0, -1))
    if (!Number.isFinite(pct) || pct < 0 || pct > 100) return null
    return Math.round((pct / 100) * 255)
  }
  const n = Number(token)
  if (!Number.isFinite(n) || n < 0 || n > 255) return null
  return Math.round(n)
}

function parseAlphaChannel(token?: string): number | null {
  if (token === undefined) return 1
  if (token.endsWith('%')) {
    const pct = Number(token.slice(0, -1))
    if (!Number.isFinite(pct) || pct < 0 || pct > 100) return null
    return pct / 100
  }
  const n = Number(token)
  if (!Number.isFinite(n) || n < 0 || n > 1) return null
  return n
}

function hslToRgb(h: number, sPct: number, lPct: number): [number, number, number] {
  const s = sPct / 100
  const l = lPct / 100
  const c = (1 - Math.abs(2 * l - 1)) * s
  const hp = (((h % 360) + 360) % 360) / 60
  const x = c * (1 - Math.abs((hp % 2) - 1))
  let r1 = 0
  let g1 = 0
  let b1 = 0
  if (hp < 1) [r1, g1, b1] = [c, x, 0]
  else if (hp < 2) [r1, g1, b1] = [x, c, 0]
  else if (hp < 3) [r1, g1, b1] = [0, c, x]
  else if (hp < 4) [r1, g1, b1] = [0, x, c]
  else if (hp < 5) [r1, g1, b1] = [x, 0, c]
  else [r1, g1, b1] = [c, 0, x]
  const m = l - c / 2
  return [Math.round((r1 + m) * 255), Math.round((g1 + m) * 255), Math.round((b1 + m) * 255)]
}

function parseSafeColorToRgba(
  raw: string,
  allowNone: boolean
): { css: string; rgba: [number, number, number, number] | null } | null {
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 64) return null
  const lower = trimmed.toLowerCase()

  if (allowNone && (lower === 'none' || lower === 'transparent')) {
    return { css: lower, rgba: null }
  }

  if (HEX_COLOR_RE.test(trimmed)) {
    const hex = lower.slice(1)
    let r = 0
    let g = 0
    let b = 0
    let a = 1
    if (hex.length === 3 || hex.length === 4) {
      r = parseInt(hex[0] + hex[0], 16)
      g = parseInt(hex[1] + hex[1], 16)
      b = parseInt(hex[2] + hex[2], 16)
      if (hex.length === 4) a = parseInt(hex[3] + hex[3], 16) / 255
    } else {
      r = parseInt(hex.slice(0, 2), 16)
      g = parseInt(hex.slice(2, 4), 16)
      b = parseInt(hex.slice(4, 6), 16)
      if (hex.length === 8) a = parseInt(hex.slice(6, 8), 16) / 255
    }
    return { css: trimmed, rgba: [r, g, b, a] }
  }

  if (/^[a-z]{3,24}$/.test(lower)) {
    const mapped = CSS_NAMED_COLORS[lower]
    if (!mapped) return null
    const r = parseInt(mapped.slice(1, 3), 16)
    const g = parseInt(mapped.slice(3, 5), 16)
    const b = parseInt(mapped.slice(5, 7), 16)
    return { css: lower, rgba: [r, g, b, 1] }
  }

  const rgbMatch = trimmed.match(RGB_COLOR_RE)
  if (rgbMatch) {
    const r = parseRgbChannel(rgbMatch[1])
    const g = parseRgbChannel(rgbMatch[2])
    const b = parseRgbChannel(rgbMatch[3])
    const a = parseAlphaChannel(rgbMatch[4])
    if (r === null || g === null || b === null || a === null) return null
    const css = a < 1 ? `rgba(${r}, ${g}, ${b}, ${fmtCoord(a)})` : `rgb(${r}, ${g}, ${b})`
    return { css, rgba: [r, g, b, a] }
  }

  const hslMatch = trimmed.match(HSL_COLOR_RE)
  if (hslMatch) {
    const h = Number(hslMatch[1])
    const s = Number(hslMatch[2])
    const l = Number(hslMatch[3])
    const a = parseAlphaChannel(hslMatch[4])
    if (
      !Number.isFinite(h) ||
      h < 0 ||
      h > 360 ||
      !Number.isFinite(s) ||
      s < 0 ||
      s > 100 ||
      !Number.isFinite(l) ||
      l < 0 ||
      l > 100 ||
      a === null
    ) {
      return null
    }
    const [r, g, b] = hslToRgb(h, s, l)
    const css =
      a < 1
        ? `hsla(${fmtCoord(h)}, ${fmtCoord(s)}%, ${fmtCoord(l)}%, ${fmtCoord(a)})`
        : `hsl(${fmtCoord(h)}, ${fmtCoord(s)}%, ${fmtCoord(l)}%)`
    return { css, rgba: [r, g, b, a] }
  }

  return null
}

function sanitizeStrokeWidth(raw: string): string | undefined {
  const match = raw.trim().match(/^(\d+(?:\.\d+)?)(px)?$/i)
  if (!match) return undefined
  const num = Number(match[1])
  if (!Number.isFinite(num) || num < 0.5 || num > 8) return undefined
  return match[2] ? `${fmtCoord(num)}px` : `${fmtCoord(num)}`
}

function sanitizeStrokeDasharray(raw: string): string | undefined {
  const trimmed = raw.trim()
  if (/^none$/i.test(trimmed)) return 'none'
  if (!/^\d+(?:\.\d+)?(?:[\s,]+\d+(?:\.\d+)?){0,7}$/.test(trimmed)) return undefined
  const nums = trimmed.split(/[\s,]+/).map((n) => Number(n))
  if (nums.some((n) => !Number.isFinite(n) || n < 0 || n > 32)) return undefined
  return nums.map((n) => fmtCoord(n)).join(' ')
}

function splitTopLevelCommas(raw: string): string[] {
  const parts: string[] = []
  let buf = ''
  let parenDepth = 0
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]
    if (ch === '(') parenDepth += 1
    else if (ch === ')' && parenDepth > 0) parenDepth -= 1
    if (ch === ',' && parenDepth === 0) {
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

function parseSafeNodeStyle(rawProps: string): SafeNodeStyle {
  const style: SafeNodeStyle = {}
  for (const decl of splitTopLevelCommas(rawProps)) {
    const colonIdx = decl.indexOf(':')
    if (colonIdx <= 0) continue
    const key = decl.slice(0, colonIdx).trim().toLowerCase()
    const val = decl.slice(colonIdx + 1).trim()
    if (!val) continue
    if (key === 'fill') {
      const parsed = parseSafeColorToRgba(val, true)
      if (parsed) style.fill = parsed.css
    } else if (key === 'stroke') {
      const parsed = parseSafeColorToRgba(val, true)
      if (parsed) style.stroke = parsed.css
    } else if (key === 'color') {
      const parsed = parseSafeColorToRgba(val, false)
      if (parsed) style.color = parsed.css
    } else if (key === 'stroke-width') {
      const sw = sanitizeStrokeWidth(val)
      if (sw) style.strokeWidth = sw
    } else if (key === 'stroke-dasharray') {
      const da = sanitizeStrokeDasharray(val)
      if (da) style.strokeDasharray = da
    }
  }
  return style
}

function relativeLuminance(r: number, g: number, b: number): number {
  const linearize = (ch: number) => {
    const c = ch / 255
    return c <= 0.03928 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4)
  }
  return 0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

function pickContrastingTextColor(fillCss: string, dark: boolean, fallbackFg: string): string {
  const parsed = parseSafeColorToRgba(fillCss, true)
  if (!parsed || !parsed.rgba) return fallbackFg
  const [r, g, b, a] = parsed.rgba
  const bgR = dark ? 24 : 255
  const bgG = dark ? 24 : 255
  const bgB = dark ? 27 : 255
  const cr = r * a + bgR * (1 - a)
  const cg = g * a + bgG * (1 - a)
  const cb = b * a + bgB * (1 - a)
  const lum = relativeLuminance(cr, cg, cb)
  return lum < 0.35 ? '#ffffff' : '#111827'
}

type FlowArrowHead = 'none' | 'arrow' | 'circle' | 'cross'
type FlowLineStyle = 'solid' | 'dashed' | 'thick'

interface ParsedEdge {
  from: string
  to: string
  label?: string
  dashed?: boolean
  lineStyle: FlowLineStyle
  startArrow: FlowArrowHead
  endArrow: FlowArrowHead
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
  let token = raw.trim().replace(/;$/, '').trim()
  if (!token) return null

  let className: string | undefined
  const classSuffixMatch = token.match(/:::([A-Za-z0-9_-]+)$/)
  if (classSuffixMatch) {
    className = classSuffixMatch[1]
    token = token.slice(0, token.length - classSuffixMatch[0].length).trim()
    if (!token) return null
  }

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
      return { id, label, shape, className }
    }
  }

  const fallbackId = token.replace(/[^A-Za-z0-9_.-]+/g, '_').slice(0, 32)
  if (!fallbackId) return null
  return { id: fallbackId, label: stripWrappingQuotes(token), shape: 'rect', className }
}

interface MatchedEdgeOp {
  end: number
  label?: string
  lineStyle: FlowLineStyle
  startArrow: FlowArrowHead
  endArrow: FlowArrowHead
}

interface InlineEdgeCloseRule {
  re: RegExp
  endArrow: FlowArrowHead
}

interface InlineEdgeSpec {
  openSeq: string
  lineStyle: FlowLineStyle
  startArrow: FlowArrowHead
  requireWordStartBoundary?: boolean
  closeRules: InlineEdgeCloseRule[]
}

const SOLID_INLINE_CLOSE_RULES: InlineEdgeCloseRule[] = [
  { re: /-{2,}>/y, endArrow: 'arrow' },
  { re: /-{2,}o(?=\s|\|)/y, endArrow: 'circle' },
  { re: /-{2,}x(?=\s|\|)/y, endArrow: 'cross' },
  { re: /-{3,}/y, endArrow: 'none' }
]

const SOLID_INLINE_STARTED_CLOSE_RULES: InlineEdgeCloseRule[] = [
  ...SOLID_INLINE_CLOSE_RULES,
  { re: /-{2,}(?=\s|\|)/y, endArrow: 'none' }
]

const DASHED_INLINE_CLOSE_RULES: InlineEdgeCloseRule[] = [
  { re: /\.+-+>/y, endArrow: 'arrow' },
  { re: /\.+-+o(?=\s|\|)/y, endArrow: 'circle' },
  { re: /\.+-+x(?=\s|\|)/y, endArrow: 'cross' },
  { re: /\.+-+/y, endArrow: 'none' }
]

const THICK_INLINE_CLOSE_RULES: InlineEdgeCloseRule[] = [
  { re: /={2,}>/y, endArrow: 'arrow' },
  { re: /={2,}o(?=\s|\|)/y, endArrow: 'circle' },
  { re: /={2,}x(?=\s|\|)/y, endArrow: 'cross' },
  { re: /={3,}/y, endArrow: 'none' }
]

const THICK_INLINE_STARTED_CLOSE_RULES: InlineEdgeCloseRule[] = [
  ...THICK_INLINE_CLOSE_RULES,
  { re: /={2,}(?=\s|\|)/y, endArrow: 'none' }
]

const INLINE_EDGE_SPECS: InlineEdgeSpec[] = [
  {
    openSeq: '<--',
    lineStyle: 'solid',
    startArrow: 'arrow',
    closeRules: SOLID_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: '<-.',
    lineStyle: 'dashed',
    startArrow: 'arrow',
    closeRules: DASHED_INLINE_CLOSE_RULES
  },
  {
    openSeq: '<==',
    lineStyle: 'thick',
    startArrow: 'arrow',
    closeRules: THICK_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: 'o--',
    lineStyle: 'solid',
    startArrow: 'circle',
    requireWordStartBoundary: true,
    closeRules: SOLID_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: 'o-.',
    lineStyle: 'dashed',
    startArrow: 'circle',
    requireWordStartBoundary: true,
    closeRules: DASHED_INLINE_CLOSE_RULES
  },
  {
    openSeq: 'o==',
    lineStyle: 'thick',
    startArrow: 'circle',
    requireWordStartBoundary: true,
    closeRules: THICK_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: 'x--',
    lineStyle: 'solid',
    startArrow: 'cross',
    requireWordStartBoundary: true,
    closeRules: SOLID_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: 'x-.',
    lineStyle: 'dashed',
    startArrow: 'cross',
    requireWordStartBoundary: true,
    closeRules: DASHED_INLINE_CLOSE_RULES
  },
  {
    openSeq: 'x==',
    lineStyle: 'thick',
    startArrow: 'cross',
    requireWordStartBoundary: true,
    closeRules: THICK_INLINE_STARTED_CLOSE_RULES
  },
  {
    openSeq: '--',
    lineStyle: 'solid',
    startArrow: 'none',
    closeRules: SOLID_INLINE_CLOSE_RULES
  },
  {
    openSeq: '-.',
    lineStyle: 'dashed',
    startArrow: 'none',
    closeRules: DASHED_INLINE_CLOSE_RULES
  },
  {
    openSeq: '==',
    lineStyle: 'thick',
    startArrow: 'none',
    closeRules: THICK_INLINE_CLOSE_RULES
  }
]

const FLOW_DASHED_BODY_RE = /-+(?:\.+-+)+/y
const FLOW_THICK_BODY_RE = /={2,}/y
const FLOW_SOLID_BODY_RE = /-{2,}/y

function flowMarkerRef(kind: FlowArrowHead, position: 'start' | 'end'): string {
  if (kind === 'none') return ''
  if (kind === 'arrow') return position === 'start' ? 'url(#arr-start)' : 'url(#arr)'
  if (kind === 'circle') {
    return position === 'start' ? 'url(#flow-circle-start)' : 'url(#flow-circle-end)'
  }
  return position === 'start' ? 'url(#flow-cross-start)' : 'url(#flow-cross-end)'
}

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
  spec: InlineEdgeSpec,
  canMatchWordStartHead: boolean
): MatchedEdgeOp | null {
  if (spec.requireWordStartBoundary && !canMatchWordStartHead) return null
  if (!line.startsWith(spec.openSeq, start)) return null
  const afterOpen = start + spec.openSeq.length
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
    for (const rule of spec.closeRules) {
      rule.re.lastIndex = i
      const closeMatch = rule.re.exec(line)
      if (closeMatch) {
        const rawLabel = line.slice(afterOpen, i).trim()
        if (!rawLabel) return null
        return {
          end: i + closeMatch[0].length,
          label: stripWrappingQuotes(rawLabel),
          lineStyle: spec.lineStyle,
          startArrow: spec.startArrow,
          endArrow: rule.endArrow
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

function matchFlowEndHeadAt(
  line: string,
  pos: number,
  allowDoubleArrow: boolean
): { end: number; endArrow: FlowArrowHead } {
  if (allowDoubleArrow && line.startsWith('>>', pos)) {
    return { end: pos + 2, endArrow: 'arrow' }
  }
  const ch = line[pos]
  if (ch === '>') {
    return { end: pos + 1, endArrow: 'arrow' }
  }
  if ((ch === 'o' || ch === 'x') && pos + 1 < line.length && /[\s|]/.test(line[pos + 1])) {
    return { end: pos + 1, endArrow: ch === 'o' ? 'circle' : 'cross' }
  }
  return { end: pos, endArrow: 'none' }
}

function matchSimpleEdgeOpAt(
  line: string,
  start: number,
  canMatchWordStartHead: boolean
): MatchedEdgeOp | null {
  let startArrow: FlowArrowHead = 'none'
  let bodyStart = start
  const first = line[start]
  if (first === '<') {
    startArrow = 'arrow'
    bodyStart = start + 1
  } else if (canMatchWordStartHead && first === 'o') {
    startArrow = 'circle'
    bodyStart = start + 1
  } else if (canMatchWordStartHead && first === 'x') {
    startArrow = 'cross'
    bodyStart = start + 1
  }

  FLOW_DASHED_BODY_RE.lastIndex = bodyStart
  const dashedMatch = FLOW_DASHED_BODY_RE.exec(line)
  if (dashedMatch) {
    const { end, endArrow } = matchFlowEndHeadAt(line, bodyStart + dashedMatch[0].length, false)
    return { end, lineStyle: 'dashed', startArrow, endArrow }
  }

  FLOW_THICK_BODY_RE.lastIndex = bodyStart
  const thickMatch = FLOW_THICK_BODY_RE.exec(line)
  if (thickMatch) {
    const len = thickMatch[0].length
    const { end, endArrow } = matchFlowEndHeadAt(line, bodyStart + len, false)
    if (startArrow !== 'none' || endArrow !== 'none' || len >= 3) {
      return { end, lineStyle: 'thick', startArrow, endArrow }
    }
  }

  FLOW_SOLID_BODY_RE.lastIndex = bodyStart
  const solidMatch = FLOW_SOLID_BODY_RE.exec(line)
  if (solidMatch) {
    const len = solidMatch[0].length
    const { end, endArrow } = matchFlowEndHeadAt(line, bodyStart + len, true)
    if (startArrow !== 'none' || endArrow !== 'none' || len >= 3) {
      return { end, lineStyle: 'solid', startArrow, endArrow }
    }
  }

  if (startArrow === 'none') {
    if (line.startsWith('->>', start)) {
      return { end: start + 3, lineStyle: 'solid', startArrow: 'none', endArrow: 'arrow' }
    }
    if (line.startsWith('->', start)) {
      return { end: start + 2, lineStyle: 'solid', startArrow: 'none', endArrow: 'arrow' }
    }
  }

  return null
}

function matchEdgeOperatorAt(line: string, start: number, lastIndex: number): MatchedEdgeOp | null {
  const prefixTrimmed = line.slice(lastIndex, start).trim()
  const canMatchWordStartHead =
    prefixTrimmed.length > 0 &&
    !prefixTrimmed.endsWith('&') &&
    start > lastIndex &&
    /[\s\]})]/.test(line[start - 1])

  for (const spec of INLINE_EDGE_SPECS) {
    const inlineMatch = scanInlineEdgeLabel(line, start, spec, canMatchWordStartHead)
    if (inlineMatch) {
      const pipe = matchPipeLabelAt(line, inlineMatch.end)
      if (pipe) {
        return {
          ...inlineMatch,
          end: pipe.end,
          label: pipe.label || inlineMatch.label
        }
      }
      return inlineMatch
    }
  }

  const simpleMatch = matchSimpleEdgeOpAt(line, start, canMatchWordStartHead)
  if (!simpleMatch) return null
  let end = simpleMatch.end
  let label: string | undefined
  const pipe = matchPipeLabelAt(line, end)
  if (pipe) {
    end = pipe.end
    label = pipe.label
  }
  return {
    ...simpleMatch,
    end,
    label
  }
}

function splitChainedEdges(line: string): Array<{
  fromRaw: string
  toRaw: string
  label?: string
  dashed?: boolean
  lineStyle: FlowLineStyle
  startArrow: FlowArrowHead
  endArrow: FlowArrowHead
}> {
  // Split chained statements like `A --> B --> C`, `A -->|yes| B`, or `A -- yes --> B`
  // while ignoring edge operators and `&` inside quotes or node shape brackets.
  const results: Array<{
    fromRaw: string
    toRaw: string
    label?: string
    dashed?: boolean
    lineStyle: FlowLineStyle
    startArrow: FlowArrowHead
    endArrow: FlowArrowHead
  }> = []
  const tokens: string[] = []
  const ops: Array<{
    label?: string
    lineStyle: FlowLineStyle
    startArrow: FlowArrowHead
    endArrow: FlowArrowHead
  }> = []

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
      const matched = matchEdgeOperatorAt(line, i, lastIndex)
      if (matched) {
        tokens.push(line.slice(lastIndex, i).trim())
        ops.push({
          label: matched.label,
          lineStyle: matched.lineStyle,
          startArrow: matched.startArrow,
          endArrow: matched.endArrow
        })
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
        results.push({
          fromRaw: l,
          toRaw: r,
          label: ops[i].label,
          dashed: ops[i].lineStyle === 'dashed',
          lineStyle: ops[i].lineStyle,
          startArrow: ops[i].startArrow,
          endArrow: ops[i].endArrow
        })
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
  const outgoing = new Map<string, Array<{ to: string; idx: number }>>()
  for (const id of nodeOrder) {
    inDegree.set(id, 0)
    outgoing.set(id, [])
  }
  edges.forEach((e, idx) => {
    if (e.from === e.to) return
    if (!outgoing.has(e.from) || !inDegree.has(e.to)) return
    outgoing.get(e.from)?.push({ to: e.to, idx })
    inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1)
  })

  // Break cycles via DFS back-edge detection (starting from root nodes first) so longest-path
  // layering never gets scrambled when a cycle exists inside a larger graph.
  const backEdgeIndices = new Set<number>()
  const visitState = new Map<string, 0 | 1 | 2>()
  for (const id of nodeOrder) visitState.set(id, 0)

  const dfs = (startId: string) => {
    const stack: Array<{ id: string; nextIdx: number }> = [{ id: startId, nextIdx: 0 }]
    visitState.set(startId, 1)
    while (stack.length > 0) {
      const top = stack[stack.length - 1]
      const adj = outgoing.get(top.id) ?? []
      if (top.nextIdx >= adj.length) {
        visitState.set(top.id, 2)
        stack.pop()
        continue
      }
      const edge = adj[top.nextIdx]
      top.nextIdx += 1
      const state = visitState.get(edge.to) ?? 0
      if (state === 1) {
        backEdgeIndices.add(edge.idx)
      } else if (state === 0) {
        visitState.set(edge.to, 1)
        stack.push({ id: edge.to, nextIdx: 0 })
      }
    }
  }

  for (const id of nodeOrder) {
    if ((inDegree.get(id) ?? 0) === 0 && visitState.get(id) === 0) {
      dfs(id)
    }
  }
  for (const id of nodeOrder) {
    if (visitState.get(id) === 0) {
      dfs(id)
    }
  }

  // Longest-path topological layering on the acyclic edge subset
  const dagInDegree = new Map<string, number>()
  const dagOutgoing = new Map<string, string[]>()
  for (const id of nodeOrder) {
    dagInDegree.set(id, 0)
    dagOutgoing.set(id, [])
  }
  edges.forEach((e, idx) => {
    if (e.from === e.to || backEdgeIndices.has(idx)) return
    if (!dagOutgoing.has(e.from) || !dagInDegree.has(e.to)) return
    dagOutgoing.get(e.from)?.push(e.to)
    dagInDegree.set(e.to, (dagInDegree.get(e.to) ?? 0) + 1)
  })

  const layerById = new Map<string, number>()
  const queue: string[] = []
  for (const id of nodeOrder) {
    if ((dagInDegree.get(id) ?? 0) === 0) {
      layerById.set(id, 0)
      queue.push(id)
    }
  }

  let head = 0
  while (head < queue.length) {
    const cur = queue[head]
    head += 1
    const curLayer = layerById.get(cur) ?? 0
    for (const next of dagOutgoing.get(cur) ?? []) {
      const candidate = curLayer + 1
      const prev = layerById.get(next)
      if (prev === undefined || candidate > prev) {
        layerById.set(next, candidate)
      }
      const rem = (dagInDegree.get(next) ?? 1) - 1
      dagInDegree.set(next, rem)
      if (rem === 0) {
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

function wrapMultilineLabel(raw: string, maxUnitsPerLine: number, maxLines: number): WrappedLabel {
  const segments = raw
    .split(/<br\s*\/?>|\r?\n/gi)
    .map((seg) => seg.trim())
    .filter((seg, idx, arr) => seg.length > 0 || arr.length === 1)

  if (segments.length <= 1) {
    return wrapLabelLines(segments[0] ?? raw, maxUnitsPerLine, maxLines)
  }

  const allLines: string[] = []
  let truncated = false
  for (let i = 0; i < segments.length; i += 1) {
    const remaining = maxLines - allLines.length
    if (remaining <= 0) {
      truncated = true
      if (allLines.length > 0) {
        const lastIdx = allLines.length - 1
        allLines[lastIdx] = truncateToVisualUnits(
          `${allLines[lastIdx]} ${segments[i]}`,
          maxUnitsPerLine
        )
      }
      break
    }
    const isLastSegment = i === segments.length - 1
    const wrapped = wrapLabelLines(segments[i], maxUnitsPerLine, remaining)
    allLines.push(...wrapped.lines)
    if (wrapped.truncated) truncated = true
    if (!isLastSegment && allLines.length >= maxLines) {
      truncated = true
      const lastIdx = allLines.length - 1
      if (!allLines[lastIdx].endsWith('…')) {
        allLines[lastIdx] = truncateToVisualUnits(`${allLines[lastIdx]} …`, maxUnitsPerLine)
      }
      break
    }
  }

  const maxUnits = allLines.reduce((acc, line) => Math.max(acc, measureVisualUnits(line)), 0)
  return { lines: allLines.length > 0 ? allLines : [''], maxUnits, truncated }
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

interface NodeRect {
  x: number
  y: number
  w: number
  h: number
  cx: number
  cy: number
}

interface RoutedGraphEdge {
  edgeIndex: number
  from: string
  to: string
  d: string
  dashed: boolean
  routed: 'direct' | 'gutter' | 'self'
  labelPos?: { x: number; y: number; w: number; h: number }
}

function fmtCoord(value: number): number {
  return Math.round(value * 10) / 10
}

function evalCubic(p0: number, p1: number, p2: number, p3: number, t: number): number {
  const mt = 1 - t
  return mt * mt * mt * p0 + 3 * mt * mt * t * p1 + 3 * mt * t * t * p2 + t * t * t * p3
}

function buildRoundedOrthogonalPath(
  points: Array<{ x: number; y: number }>,
  maxRadius = 14
): string {
  // Collapse consecutive duplicate points
  const cleaned: Array<{ x: number; y: number }> = []
  for (const pt of points) {
    const prev = cleaned[cleaned.length - 1]
    if (!prev || Math.hypot(pt.x - prev.x, pt.y - prev.y) > 0.5) {
      cleaned.push(pt)
    }
  }
  if (cleaned.length < 2) return ''
  if (cleaned.length === 2) {
    return `M ${fmtCoord(cleaned[0].x)} ${fmtCoord(cleaned[0].y)} L ${fmtCoord(cleaned[1].x)} ${fmtCoord(cleaned[1].y)}`
  }

  const segs: string[] = [`M ${fmtCoord(cleaned[0].x)} ${fmtCoord(cleaned[0].y)}`]
  for (let i = 1; i < cleaned.length - 1; i += 1) {
    const prev = cleaned[i - 1]
    const curr = cleaned[i]
    const next = cleaned[i + 1]
    const vx1 = prev.x - curr.x
    const vy1 = prev.y - curr.y
    const vx2 = next.x - curr.x
    const vy2 = next.y - curr.y
    const d1 = Math.hypot(vx1, vy1)
    const d2 = Math.hypot(vx2, vy2)
    if (d1 < 0.5 || d2 < 0.5) {
      segs.push(`L ${fmtCoord(curr.x)} ${fmtCoord(curr.y)}`)
      continue
    }
    const r = Math.min(maxRadius, d1 * 0.45, d2 * 0.45)
    const ax = curr.x + (vx1 / d1) * r
    const ay = curr.y + (vy1 / d1) * r
    const bx = curr.x + (vx2 / d2) * r
    const by = curr.y + (vy2 / d2) * r
    segs.push(
      `L ${fmtCoord(ax)} ${fmtCoord(ay)} Q ${fmtCoord(curr.x)} ${fmtCoord(curr.y)} ${fmtCoord(bx)} ${fmtCoord(by)}`
    )
  }
  const last = cleaned[cleaned.length - 1]
  segs.push(`L ${fmtCoord(last.x)} ${fmtCoord(last.y)}`)
  return segs.join(' ')
}

function computeRoutedGraphEdges(opts: {
  nodes: Map<string, NodeRect>
  edges: Array<{ from: string; to: string; label?: string; dashed?: boolean }>
  wrappedEdgeLabels: Array<WrappedLabel | null>
  layerById: Map<string, number>
  isHorizontal: boolean
  gapPrimary: number
  extraBounds?: { minX?: number; minY?: number; maxX: number; maxY: number }
  obstacleIds?: Set<string>
}): { edges: RoutedGraphEdge[]; minX: number; minY: number; maxX: number; maxY: number } {
  const {
    nodes,
    edges,
    wrappedEdgeLabels,
    layerById,
    isHorizontal,
    gapPrimary,
    extraBounds,
    obstacleIds
  } = opts
  let minX = extraBounds?.minX ?? Number.POSITIVE_INFINITY
  let minY = extraBounds?.minY ?? Number.POSITIVE_INFINITY
  let baseGutterX = extraBounds?.maxX ?? 0
  let baseGutterY = extraBounds?.maxY ?? 0
  for (const rect of nodes.values()) {
    minX = Math.min(minX, rect.x)
    minY = Math.min(minY, rect.y)
    baseGutterX = Math.max(baseGutterX, rect.x + rect.w)
    baseGutterY = Math.max(baseGutterY, rect.y + rect.h)
  }
  if (!Number.isFinite(minX)) minX = 0
  if (!Number.isFinite(minY)) minY = 0

  let maxX = baseGutterX
  let maxY = baseGutterY

  const pillSizes = edges.map((edge, idx) => {
    const wrapped = wrappedEdgeLabels[idx]
    if (!edge.label || !wrapped) return null
    return {
      w: Math.max(32, Math.ceil(wrapped.maxUnits * 6.4 + 14)),
      h: Math.max(18, 6 + wrapped.lines.length * 13)
    }
  })

  const cubicIntersectsOtherNode = (
    fromId: string,
    toId: string,
    x0: number,
    y0: number,
    cx1: number,
    cy1: number,
    cx2: number,
    cy2: number,
    x3: number,
    y3: number
  ): boolean => {
    const margin = 6
    const samples = 32
    for (let i = 1; i < samples; i += 1) {
      const t = i / samples
      const px = evalCubic(x0, cx1, cx2, x3, t)
      const py = evalCubic(y0, cy1, cy2, y3, t)
      for (const [id, rect] of nodes.entries()) {
        if (id === fromId || id === toId) continue
        if (obstacleIds && !obstacleIds.has(id)) continue
        if (
          px >= rect.x - margin &&
          px <= rect.x + rect.w + margin &&
          py >= rect.y - margin &&
          py <= rect.y + rect.h + margin
        ) {
          return true
        }
      }
    }
    return false
  }

  const routedByIndex = new Map<number, RoutedGraphEdge>()
  const gutterQueue: Array<{ idx: number; span: number }> = []
  const directGroups = new Map<string, number[]>()
  const selfCountByNode = new Map<string, number>()

  edges.forEach((edge, idx) => {
    const a = nodes.get(edge.from)
    const b = nodes.get(edge.to)
    if (!a || !b) return
    const pill = pillSizes[idx]

    if (edge.from === edge.to) {
      const selfIdx = selfCountByNode.get(edge.from) ?? 0
      selfCountByNode.set(edge.from, selfIdx + 1)
      const lx = a.x + a.w
      const ly = a.cy
      const reach = 30 + selfIdx * 24
      const spreadY = 20 + selfIdx * 14
      const ctrlX = lx + reach
      const d = `M ${fmtCoord(lx)} ${fmtCoord(ly - 6)} C ${fmtCoord(ctrlX)} ${fmtCoord(ly - spreadY)}, ${fmtCoord(ctrlX)} ${fmtCoord(ly + spreadY)}, ${fmtCoord(lx)} ${fmtCoord(ly + 6)}`
      let labelPos: RoutedGraphEdge['labelPos']
      if (pill) {
        const labelX = lx + reach - 4 + pill.w / 2
        const labelY = ly + selfIdx * (pill.h + 6)
        labelPos = { x: fmtCoord(labelX), y: fmtCoord(labelY), w: pill.w, h: pill.h }
        maxX = Math.max(maxX, labelX + pill.w / 2)
        minY = Math.min(minY, labelY - pill.h / 2)
        maxY = Math.max(maxY, labelY + pill.h / 2)
      }
      maxX = Math.max(maxX, ctrlX)
      minY = Math.min(minY, ly - spreadY)
      maxY = Math.max(maxY, ly + spreadY)
      routedByIndex.set(idx, {
        edgeIndex: idx,
        from: edge.from,
        to: edge.to,
        d,
        dashed: Boolean(edge.dashed),
        routed: 'self',
        labelPos
      })
      return
    }

    const fromLayer = layerById.get(edge.from) ?? 0
    const toLayer = layerById.get(edge.to) ?? 0

    let x1 = a.cx
    let y1 = a.cy
    let x2 = b.cx
    let y2 = b.cy
    if (isHorizontal) {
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
    const cx1 = isHorizontal ? midX : x1
    const cy1 = isHorizontal ? y1 : midY
    const cx2 = isHorizontal ? midX : x2
    const cy2 = isHorizontal ? y2 : midY

    const isBackOrSameLayer = toLayer <= fromLayer
    const isOccludedSkipEdge =
      Math.abs(toLayer - fromLayer) > 1 &&
      cubicIntersectsOtherNode(edge.from, edge.to, x1, y1, cx1, cy1, cx2, cy2, x2, y2)

    if (isBackOrSameLayer || isOccludedSkipEdge) {
      gutterQueue.push({ idx, span: Math.abs(toLayer - fromLayer) })
      return
    }

    const pairKey = edge.from < edge.to ? `${edge.from}\0${edge.to}` : `${edge.to}\0${edge.from}`
    const group = directGroups.get(pairKey) ?? []
    group.push(idx)
    directGroups.set(pairKey, group)
  })

  for (const group of directGroups.values()) {
    if (group.length === 1) {
      const idx = group[0]
      const edge = edges[idx]
      const a = nodes.get(edge.from)!
      const b = nodes.get(edge.to)!
      const pill = pillSizes[idx]

      let x1 = a.cx
      let y1 = a.cy
      let x2 = b.cx
      let y2 = b.cy
      if (isHorizontal) {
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
      const cx1 = isHorizontal ? midX : x1
      const cy1 = isHorizontal ? y1 : midY
      const cx2 = isHorizontal ? midX : x2
      const cy2 = isHorizontal ? y2 : midY
      const d = `M ${fmtCoord(x1)} ${fmtCoord(y1)} C ${fmtCoord(cx1)} ${fmtCoord(cy1)}, ${fmtCoord(cx2)} ${fmtCoord(cy2)}, ${fmtCoord(x2)} ${fmtCoord(y2)}`
      let labelPos: RoutedGraphEdge['labelPos']
      if (pill) {
        labelPos = { x: fmtCoord(midX), y: fmtCoord(midY), w: pill.w, h: pill.h }
        minX = Math.min(minX, midX - pill.w / 2)
        minY = Math.min(minY, midY - pill.h / 2)
        maxX = Math.max(maxX, midX + pill.w / 2)
        maxY = Math.max(maxY, midY + pill.h / 2)
      }
      routedByIndex.set(idx, {
        edgeIndex: idx,
        from: edge.from,
        to: edge.to,
        d,
        dashed: Boolean(edge.dashed),
        routed: 'direct',
        labelPos
      })
      continue
    }

    // Multiple parallel direct edges sharing the same pair of endpoints: fan curves and labels
    // symmetrically along the chord normal so curves and label pills never overlap.
    const refEdge = edges[group[0]]
    const refA = nodes.get(refEdge.from)!
    const refB = nodes.get(refEdge.to)!
    let refX1 = refA.cx
    let refY1 = refA.cy
    let refX2 = refB.cx
    let refY2 = refB.cy
    if (isHorizontal) {
      if (refB.cx >= refA.cx) {
        refX1 = refA.x + refA.w
        refX2 = refB.x
      } else {
        refX1 = refA.x
        refX2 = refB.x + refB.w
      }
    } else {
      if (refB.cy >= refA.cy) {
        refY1 = refA.y + refA.h
        refY2 = refB.y
      } else {
        refY1 = refA.y
        refY2 = refB.y + refB.h
      }
    }

    const chordDx = refX2 - refX1
    const chordDy = refY2 - refY1
    const chordLen = Math.hypot(chordDx, chordDy) || 1
    let nx = -chordDy / chordLen
    let ny = chordDx / chordLen
    if (isHorizontal) {
      if (ny < 0 || (Math.abs(ny) < 1e-6 && nx < 0)) {
        nx = -nx
        ny = -ny
      }
    } else {
      if (nx < 0 || (Math.abs(nx) < 1e-6 && ny < 0)) {
        nx = -nx
        ny = -ny
      }
    }

    const offsets: number[] = [0]
    for (let i = 0; i < group.length - 1; i += 1) {
      const pillA = pillSizes[group[i]]
      const pillB = pillSizes[group[i + 1]]
      let needed = 38
      if (pillA && pillB) {
        const reqX =
          Math.abs(nx) > 0.05
            ? ((pillA.w + pillB.w) / 2 + 12) / Math.abs(nx)
            : Number.POSITIVE_INFINITY
        const reqY =
          Math.abs(ny) > 0.05
            ? ((pillA.h + pillB.h) / 2 + 10) / Math.abs(ny)
            : Number.POSITIVE_INFINITY
        needed = Math.max(needed, Math.min(reqX, reqY))
      } else if (pillA || pillB) {
        const p = (pillA ?? pillB)!
        const reqX = Math.abs(nx) > 0.05 ? (p.w / 2 + 16) / Math.abs(nx) : Number.POSITIVE_INFINITY
        const reqY = Math.abs(ny) > 0.05 ? (p.h / 2 + 14) / Math.abs(ny) : Number.POSITIVE_INFINITY
        needed = Math.max(needed, Math.min(reqX, reqY))
      }
      offsets.push(offsets[i] + needed)
    }
    const centerOff = (offsets[0] + offsets[offsets.length - 1]) / 2
    for (let i = 0; i < offsets.length; i += 1) {
      offsets[i] -= centerOff
    }

    const maxAbsOffset = offsets.reduce((acc, v) => Math.max(acc, Math.abs(v)), 0)

    for (let i = 0; i < group.length; i += 1) {
      const idx = group[i]
      const edge = edges[idx]
      const a = nodes.get(edge.from)!
      const b = nodes.get(edge.to)!
      const pill = pillSizes[idx]
      const offset = offsets[i]

      let bx1 = a.cx
      let by1 = a.cy
      let bx2 = b.cx
      let by2 = b.cy
      if (isHorizontal) {
        if (b.cx >= a.cx) {
          bx1 = a.x + a.w
          bx2 = b.x
        } else {
          bx1 = a.x
          bx2 = b.x + b.w
        }
      } else {
        if (b.cy >= a.cy) {
          by1 = a.y + a.h
          by2 = b.y
        } else {
          by1 = a.y
          by2 = b.y + b.h
        }
      }

      const normRatio = maxAbsOffset > 0 ? offset / maxAbsOffset : 0
      let x1 = bx1
      let y1 = by1
      let x2 = bx2
      let y2 = by2
      if (isHorizontal) {
        const maxPortA = Math.min(10, a.h * 0.24, Math.abs(maxAbsOffset) * 0.55)
        const maxPortB = Math.min(10, b.h * 0.24, Math.abs(maxAbsOffset) * 0.55)
        y1 = by1 + normRatio * maxPortA
        y2 = by2 + normRatio * maxPortB
      } else {
        const maxPortA = Math.min(18, a.w * 0.24, Math.abs(maxAbsOffset) * 0.55)
        const maxPortB = Math.min(18, b.w * 0.24, Math.abs(maxAbsOffset) * 0.55)
        x1 = bx1 + normRatio * maxPortA
        x2 = bx2 + normRatio * maxPortB
      }

      const apexX = (bx1 + bx2) / 2 + offset * nx
      const apexY = (by1 + by2) / 2 + offset * ny
      const qx = 2 * apexX - (x1 + x2) / 2
      const qy = 2 * apexY - (y1 + y2) / 2

      const d = `M ${fmtCoord(x1)} ${fmtCoord(y1)} Q ${fmtCoord(qx)} ${fmtCoord(qy)} ${fmtCoord(x2)} ${fmtCoord(y2)}`

      for (let s = 0; s <= 16; s += 1) {
        const t = s / 16
        const mt = 1 - t
        const px = mt * mt * x1 + 2 * mt * t * qx + t * t * x2
        const py = mt * mt * y1 + 2 * mt * t * qy + t * t * y2
        minX = Math.min(minX, px - 4)
        minY = Math.min(minY, py - 4)
        maxX = Math.max(maxX, px + 4)
        maxY = Math.max(maxY, py + 4)
      }

      let labelPos: RoutedGraphEdge['labelPos']
      if (pill) {
        labelPos = { x: fmtCoord(apexX), y: fmtCoord(apexY), w: pill.w, h: pill.h }
        minX = Math.min(minX, apexX - pill.w / 2)
        minY = Math.min(minY, apexY - pill.h / 2)
        maxX = Math.max(maxX, apexX + pill.w / 2)
        maxY = Math.max(maxY, apexY + pill.h / 2)
      }

      routedByIndex.set(idx, {
        edgeIndex: idx,
        from: edge.from,
        to: edge.to,
        d,
        dashed: Boolean(edge.dashed),
        routed: 'direct',
        labelPos
      })
    }
  }

  // Ensure outside gutter lanes clear any fanned direct edges and their labels
  baseGutterX = Math.max(baseGutterX, maxX)
  baseGutterY = Math.max(baseGutterY, maxY)

  // Shorter-span gutter edges get inner lanes; longer-span edges get outer lanes to avoid crossings.
  gutterQueue.sort((lhs, rhs) => lhs.span - rhs.span || lhs.idx - rhs.idx)

  const exitTotals = new Map<string, number>()
  const entryTotals = new Map<string, number>()
  for (const item of gutterQueue) {
    const e = edges[item.idx]
    exitTotals.set(e.from, (exitTotals.get(e.from) ?? 0) + 1)
    entryTotals.set(e.to, (entryTotals.get(e.to) ?? 0) + 1)
  }
  const exitUsed = new Map<string, number>()
  const entryUsed = new Map<string, number>()

  const nextPortOffset = (
    nodeId: string,
    sideSpan: number,
    totals: Map<string, number>,
    used: Map<string, number>
  ): number => {
    const total = totals.get(nodeId) ?? 1
    const seq = used.get(nodeId) ?? 0
    used.set(nodeId, seq + 1)
    if (total <= 1 || sideSpan < 26) return 0
    const maxSpread = Math.min(10, sideSpan * 0.25)
    return ((seq / (total - 1)) * 2 - 1) * maxSpread
  }

  const horizontalSegBlocked = (
    fromId: string,
    toId: string,
    segX1: number,
    segX2: number,
    segY: number
  ): boolean => {
    const lo = Math.min(segX1, segX2) + 1
    const hi = Math.max(segX1, segX2) - 1
    for (const [id, rect] of nodes.entries()) {
      if (id === fromId || id === toId) continue
      if (obstacleIds && !obstacleIds.has(id)) continue
      if (
        rect.x < hi &&
        rect.x + rect.w > lo &&
        segY >= rect.y - 4 &&
        segY <= rect.y + rect.h + 4
      ) {
        return true
      }
    }
    return false
  }

  const verticalSegBlocked = (
    fromId: string,
    toId: string,
    segX: number,
    segY1: number,
    segY2: number
  ): boolean => {
    const lo = Math.min(segY1, segY2) + 1
    const hi = Math.max(segY1, segY2) - 1
    for (const [id, rect] of nodes.entries()) {
      if (id === fromId || id === toId) continue
      if (obstacleIds && !obstacleIds.has(id)) continue
      if (
        rect.y < hi &&
        rect.y + rect.h > lo &&
        segX >= rect.x - 4 &&
        segX <= rect.x + rect.w + 4
      ) {
        return true
      }
    }
    return false
  }

  let prevLaneEdge = isHorizontal ? baseGutterY : baseGutterX
  const laneGap = 24
  let sameLayerDipCount = 0

  for (const item of gutterQueue) {
    const edge = edges[item.idx]
    const a = nodes.get(edge.from)
    const b = nodes.get(edge.to)
    if (!a || !b) continue
    const pill = pillSizes[item.idx]

    if (!isHorizontal) {
      const halfPill = pill ? pill.w / 2 : 0
      const gutterX = Math.max(
        prevLaneEdge + laneGap + halfPill,
        baseGutterX + Math.max(34, halfPill + 14)
      )
      prevLaneEdge = gutterX + halfPill

      const exitOff = nextPortOffset(edge.from, a.h, exitTotals, exitUsed)
      const entryOff = nextPortOffset(edge.to, b.h, entryTotals, entryUsed)
      const startX = a.x + a.w
      const startY = a.cy + exitOff
      const endX = b.x + b.w
      const endY = b.cy + entryOff

      const exitBlocked = horizontalSegBlocked(edge.from, edge.to, startX, gutterX, startY)
      const entryBlocked = horizontalSegBlocked(edge.from, edge.to, gutterX, endX, endY)

      const pts: Array<{ x: number; y: number }> = []
      let gutterStartY = startY
      let gutterEndY = endY

      if (exitBlocked) {
        const exitGapY = a.y + a.h + Math.min(18, Math.max(10, gapPrimary * 0.36))
        pts.push({ x: a.cx, y: a.y + a.h }, { x: a.cx, y: exitGapY }, { x: gutterX, y: exitGapY })
        gutterStartY = exitGapY
        maxY = Math.max(maxY, exitGapY + 6)
      } else {
        pts.push({ x: startX, y: startY }, { x: gutterX, y: startY })
      }

      if (entryBlocked) {
        const entryGapY = b.y + b.h + Math.min(18, Math.max(10, gapPrimary * 0.36))
        pts.push({ x: gutterX, y: entryGapY }, { x: b.cx, y: entryGapY }, { x: b.cx, y: b.y + b.h })
        gutterEndY = entryGapY
        maxY = Math.max(maxY, entryGapY + 6)
      } else if (!exitBlocked && Math.abs(endY - startY) < 4) {
        // Same-row nodes with no vertical delta: dip below the row and return cleanly
        const dipY = Math.max(a.y + a.h, b.y + b.h) + 22 + sameLayerDipCount * 28
        sameLayerDipCount += 1
        pts.length = 0
        pts.push(
          { x: a.cx, y: a.y + a.h },
          { x: a.cx, y: dipY },
          { x: b.cx, y: dipY },
          { x: b.cx, y: b.y + b.h }
        )
        gutterStartY = dipY
        gutterEndY = dipY
        maxY = Math.max(maxY, dipY + (pill ? pill.h / 2 : 6))
      } else {
        pts.push({ x: gutterX, y: endY }, { x: endX, y: endY })
      }

      const d = buildRoundedOrthogonalPath(pts, 14)
      let labelPos: RoutedGraphEdge['labelPos']
      if (pill) {
        const labelX = Math.abs(gutterEndY - gutterStartY) < 4 ? (a.cx + b.cx) / 2 : gutterX
        const labelY = (gutterStartY + gutterEndY) / 2
        labelPos = { x: fmtCoord(labelX), y: fmtCoord(labelY), w: pill.w, h: pill.h }
        minX = Math.min(minX, labelX - pill.w / 2)
        minY = Math.min(minY, labelY - pill.h / 2)
        maxX = Math.max(maxX, labelX + pill.w / 2)
        maxY = Math.max(maxY, labelY + pill.h / 2)
      }
      maxX = Math.max(maxX, gutterX + 8)
      routedByIndex.set(item.idx, {
        edgeIndex: item.idx,
        from: edge.from,
        to: edge.to,
        d,
        dashed: Boolean(edge.dashed),
        routed: 'gutter',
        labelPos
      })
    } else {
      const halfPill = pill ? pill.h / 2 : 0
      const gutterY = Math.max(
        prevLaneEdge + laneGap + halfPill,
        baseGutterY + Math.max(34, halfPill + 14)
      )
      prevLaneEdge = gutterY + halfPill

      const exitOff = nextPortOffset(edge.from, a.w, exitTotals, exitUsed)
      const entryOff = nextPortOffset(edge.to, b.w, entryTotals, entryUsed)
      const startX = a.cx + exitOff
      const startY = a.y + a.h
      const endX = b.cx + entryOff
      const endY = b.y + b.h

      const exitBlocked = verticalSegBlocked(edge.from, edge.to, startX, startY, gutterY)
      const entryBlocked = verticalSegBlocked(edge.from, edge.to, endX, gutterY, endY)

      const pts: Array<{ x: number; y: number }> = []
      let gutterStartX = startX
      let gutterEndX = endX

      if (exitBlocked) {
        const exitGapX = a.x + a.w + Math.min(18, Math.max(10, gapPrimary * 0.36))
        pts.push({ x: a.x + a.w, y: a.cy }, { x: exitGapX, y: a.cy }, { x: exitGapX, y: gutterY })
        gutterStartX = exitGapX
        maxX = Math.max(maxX, exitGapX + 6)
      } else {
        pts.push({ x: startX, y: startY }, { x: startX, y: gutterY })
      }

      if (entryBlocked) {
        const entryGapX = b.x + b.w + Math.min(18, Math.max(10, gapPrimary * 0.36))
        pts.push({ x: entryGapX, y: gutterY }, { x: entryGapX, y: b.cy }, { x: b.x + b.w, y: b.cy })
        gutterEndX = entryGapX
        maxX = Math.max(maxX, entryGapX + 6)
      } else if (!exitBlocked && Math.abs(endX - startX) < 4) {
        const dipX = Math.max(a.x + a.w, b.x + b.w) + 22 + sameLayerDipCount * 32
        sameLayerDipCount += 1
        pts.length = 0
        pts.push(
          { x: a.x + a.w, y: a.cy },
          { x: dipX, y: a.cy },
          { x: dipX, y: b.cy },
          { x: b.x + b.w, y: b.cy }
        )
        gutterStartX = dipX
        gutterEndX = dipX
        maxX = Math.max(maxX, dipX + (pill ? pill.w / 2 : 6))
      } else {
        pts.push({ x: endX, y: gutterY }, { x: endX, y: endY })
      }

      const d = buildRoundedOrthogonalPath(pts, 14)
      let labelPos: RoutedGraphEdge['labelPos']
      if (pill) {
        const labelX = (gutterStartX + gutterEndX) / 2
        const labelY = Math.abs(gutterEndX - gutterStartX) < 4 ? (a.cy + b.cy) / 2 : gutterY
        labelPos = { x: fmtCoord(labelX), y: fmtCoord(labelY), w: pill.w, h: pill.h }
        minX = Math.min(minX, labelX - pill.w / 2)
        minY = Math.min(minY, labelY - pill.h / 2)
        maxX = Math.max(maxX, labelX + pill.w / 2)
        maxY = Math.max(maxY, labelY + pill.h / 2)
      }
      maxY = Math.max(maxY, gutterY + 8)
      routedByIndex.set(item.idx, {
        edgeIndex: item.idx,
        from: edge.from,
        to: edge.to,
        d,
        dashed: Boolean(edge.dashed),
        routed: 'gutter',
        labelPos
      })
    }
  }

  const ordered: RoutedGraphEdge[] = []
  for (let i = 0; i < edges.length; i += 1) {
    const item = routedByIndex.get(i)
    if (item) ordered.push(item)
  }
  return { edges: ordered, minX, minY, maxX, maxY }
}

type SeqFragmentKind = 'alt' | 'opt' | 'loop' | 'par' | 'critical' | 'break' | 'rect'
type SeqDividerKind = 'else' | 'and' | 'option'

interface SeqFragmentSection {
  dividerKeyword?: SeqDividerKind
  label: string
  dividerY: number
  hasContent: boolean
}

interface SeqFragment {
  id: string
  kind: SeqFragmentKind
  depth: number
  parentId?: string
  childIds: string[]
  sections: SeqFragmentSection[]
  participantIds: Set<string>
  messageIndices: number[]
  noteIndices: number[]
  rectColor?: string
  topY: number
  bottomY: number
  x: number
  w: number
}

type SeqArrowHead = 'arrow' | 'cross' | 'open' | 'none'

interface SeqMessage {
  from: string
  to: string
  label: string
  dashed: boolean
  arrowStart: SeqArrowHead
  arrowEnd: SeqArrowHead
  activation?: '+' | '-'
  stepNumber?: number
  wrapped: WrappedLabel
  y: number
}

interface SeqActivation {
  actor: string
  depth: number
  startY: number
  endY: number
}

function parseSeqArrowOperator(op: string): {
  dashed: boolean
  arrowStart: SeqArrowHead
  arrowEnd: SeqArrowHead
} {
  switch (op) {
    case '<<->>':
      return { dashed: false, arrowStart: 'arrow', arrowEnd: 'arrow' }
    case '<<-->>':
      return { dashed: true, arrowStart: 'arrow', arrowEnd: 'arrow' }
    case '--x':
      return { dashed: true, arrowStart: 'none', arrowEnd: 'cross' }
    case '-x':
      return { dashed: false, arrowStart: 'none', arrowEnd: 'cross' }
    case '--)':
      return { dashed: true, arrowStart: 'none', arrowEnd: 'open' }
    case '-)':
      return { dashed: false, arrowStart: 'none', arrowEnd: 'open' }
    case '-->>':
    case '-->':
      return { dashed: true, arrowStart: 'none', arrowEnd: 'arrow' }
    case '->>':
    case '->':
      return { dashed: false, arrowStart: 'none', arrowEnd: 'arrow' }
    default:
      return { dashed: op.startsWith('--'), arrowStart: 'none', arrowEnd: 'none' }
  }
}

function seqMarkerRef(kind: SeqArrowHead): string {
  switch (kind) {
    case 'arrow':
      return 'url(#seq-arrow)'
    case 'cross':
      return 'url(#seq-cross)'
    case 'open':
      return 'url(#seq-open)'
    default:
      return ''
  }
}

function seqStepBadgeWidth(stepNumber: number): number {
  return Math.max(16, Math.ceil(String(stepNumber).length * 6.5 + 9))
}

interface SeqNote {
  placement: 'left' | 'right' | 'over'
  targets: string[]
  rawText: string
  wrapped: WrappedLabel
  x: number
  y: number
  w: number
  h: number
}

type SeqTimelineStep =
  | { type: 'fragment-open'; fragment: SeqFragment }
  | { type: 'fragment-divider'; fragment: SeqFragment; sectionIndex: number }
  | { type: 'fragment-close'; fragment: SeqFragment }
  | { type: 'message'; messageIndex: number }
  | { type: 'note'; noteIndex: number }
  | { type: 'activate'; actor: string }
  | { type: 'deactivate'; actor: string }

const SEQ_DIVIDER_PARENTS: Record<SeqDividerKind, SeqFragmentKind> = {
  else: 'alt',
  and: 'par',
  option: 'critical'
}

const SEQ_RECT_COLOR_RE =
  /^(?:rgba?\(\s*[^)]+\s*\)|hsla?\(\s*[^)]+\s*\)|#[0-9a-f]{3,8}|(?:red|blue|green|yellow|orange|purple|pink|gray|grey|cyan|teal|lavender|lightblue|lightgreen|lightyellow))$/i

function renderSequenceSvg(code: string, dark: boolean): MermaidRenderResult {
  const rawLines = code
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('%%'))

  const participants: string[] = []
  const participantLabels = new Map<string, string>()
  const messages: SeqMessage[] = []
  const notes: SeqNote[] = []
  const fragments: SeqFragment[] = []
  const fragmentById = new Map<string, SeqFragment>()
  const fragmentStack: SeqFragment[] = []
  const steps: SeqTimelineStep[] = []
  let boxDepth = 0
  let autonumberActive = false
  let autonumberNext = 1
  let autonumberStep = 1
  let structuralError: string | undefined
  let unparsedLines = 0
  let hasTruncatedLabel = false

  const addParticipant = (rawId: string, rawLabel?: string): string => {
    const id = stripWrappingQuotes(rawId)
    if (!id) return ''
    if (!participants.includes(id)) participants.push(id)
    if (rawLabel !== undefined) {
      const label = stripWrappingQuotes(rawLabel)
      if (label) {
        participantLabels.set(id, label)
        return id
      }
    }
    if (!participantLabels.has(id)) {
      participantLabels.set(id, id)
    }
    return id
  }

  const resolveParticipant = (rawRef: string): string => {
    const cleaned = stripWrappingQuotes(rawRef)
    if (!cleaned) return ''
    if (participants.includes(cleaned)) return cleaned
    for (const [pid, label] of participantLabels.entries()) {
      if (label === cleaned) return pid
    }
    return addParticipant(cleaned)
  }

  for (const line of rawLines.slice(1)) {
    const directive = line.replace(/;$/, '').trim()

    if (/^box(?:\s+.*)?$/i.test(directive)) {
      boxDepth += 1
      continue
    }
    if (boxDepth > 0 && /^end$/i.test(directive)) {
      boxDepth -= 1
      continue
    }

    const partAliasMatch = directive.match(
      /^(?:create\s+)?(?:participant|actor)\s+(.+?)\s+as\s+(.+)$/i
    )
    if (partAliasMatch) {
      addParticipant(partAliasMatch[1], partAliasMatch[2])
      continue
    }
    const partPlainMatch = directive.match(/^(?:create\s+)?(?:participant|actor)\s+(.+)$/i)
    if (partPlainMatch) {
      addParticipant(partPlainMatch[1])
      continue
    }

    const autoNumMatch = directive.match(/^autonumber(?:\s+(off)|(?:\s+(-?\d+)(?:\s+(-?\d+))?))?$/i)
    if (autoNumMatch) {
      if (autoNumMatch[1]) {
        autonumberActive = false
      } else {
        autonumberActive = true
        if (autoNumMatch[2] !== undefined) {
          autonumberNext = Number(autoNumMatch[2])
          autonumberStep = autoNumMatch[3] !== undefined ? Number(autoNumMatch[3]) : 1
        }
      }
      continue
    }

    const activateMatch = directive.match(/^(activate|deactivate)\s+(.+)$/i)
    if (activateMatch) {
      const kind = activateMatch[1].toLowerCase() as 'activate' | 'deactivate'
      const actor = resolveParticipant(activateMatch[2])
      if (!actor) {
        unparsedLines += 1
        continue
      }
      for (const activeFrag of fragmentStack) {
        activeFrag.participantIds.add(actor)
      }
      steps.push({ type: kind, actor })
      continue
    }

    if (
      /^(?:destroy\s+.+|title\s+.+|accTitle\b.*|accDescr\b.*|link\s+.+|links\s+.+|properties\s+.+)$/i.test(
        directive
      )
    ) {
      continue
    }

    const fragOpenMatch = directive.match(/^(alt|opt|loop|par|critical|break|rect)(?:\s+(.*))?$/i)
    if (fragOpenMatch) {
      const kind = fragOpenMatch[1].toLowerCase() as SeqFragmentKind
      const rawArg = (fragOpenMatch[2] ?? '').trim()
      const rectColor = kind === 'rect' && SEQ_RECT_COLOR_RE.test(rawArg) ? rawArg : undefined
      const label = rectColor ? '' : rawArg
      const parent = fragmentStack[fragmentStack.length - 1]
      const frag: SeqFragment = {
        id: `frag_${fragments.length}`,
        kind,
        depth: fragmentStack.length,
        parentId: parent?.id,
        childIds: [],
        sections: [{ label, dividerY: 0, hasContent: false }],
        participantIds: new Set<string>(),
        messageIndices: [],
        noteIndices: [],
        rectColor,
        topY: 0,
        bottomY: 0,
        x: 0,
        w: 0
      }
      if (parent) {
        parent.childIds.push(frag.id)
        const parentSec = parent.sections[parent.sections.length - 1]
        if (parentSec) parentSec.hasContent = true
      }
      fragments.push(frag)
      fragmentById.set(frag.id, frag)
      fragmentStack.push(frag)
      steps.push({ type: 'fragment-open', fragment: frag })
      continue
    }

    const fragDividerMatch = directive.match(/^(else|and|option)(?:\s+(.*))?$/i)
    if (fragDividerMatch) {
      const dividerKeyword = fragDividerMatch[1].toLowerCase() as SeqDividerKind
      const label = (fragDividerMatch[2] ?? '').trim()
      const top = fragmentStack[fragmentStack.length - 1]
      if (!top || top.kind !== SEQ_DIVIDER_PARENTS[dividerKeyword]) {
        structuralError = `Unexpected "${dividerKeyword}" clause outside matching "${SEQ_DIVIDER_PARENTS[dividerKeyword]}" block.`
        break
      }
      const sectionIndex = top.sections.length
      top.sections.push({ dividerKeyword, label, dividerY: 0, hasContent: false })
      steps.push({ type: 'fragment-divider', fragment: top, sectionIndex })
      continue
    }

    if (/^end$/i.test(directive)) {
      const closed = fragmentStack.pop()
      if (!closed) {
        structuralError = 'Unmatched "end" in sequenceDiagram.'
        break
      }
      steps.push({ type: 'fragment-close', fragment: closed })
      continue
    }

    const noteMatch = line.match(/^note\s+(left\s+of|right\s+of|over)\s+([^:]+?)\s*:\s*(.*)$/i)
    if (noteMatch) {
      const placementRaw = noteMatch[1].toLowerCase().replace(/\s+/g, ' ')
      const placement: SeqNote['placement'] =
        placementRaw === 'left of' ? 'left' : placementRaw === 'right of' ? 'right' : 'over'
      const targets = noteMatch[2]
        .split(',')
        .map((t) => addParticipant(t))
        .filter((t) => t.length > 0)
      if (targets.length === 0) {
        unparsedLines += 1
        continue
      }
      const rawText = noteMatch[3].trim()
      const maxNoteUnits = placement === 'over' && targets.length > 1 ? 42 : 26
      const wrapped = wrapMultilineLabel(rawText, maxNoteUnits, 6)
      if (wrapped.truncated) hasTruncatedLabel = true
      const noteIndex = notes.length
      notes.push({
        placement,
        targets,
        rawText,
        wrapped,
        x: 0,
        y: 0,
        w: 0,
        h: 0
      })
      for (const activeFrag of fragmentStack) {
        activeFrag.noteIndices.push(noteIndex)
        for (const t of targets) activeFrag.participantIds.add(t)
        const sec = activeFrag.sections[activeFrag.sections.length - 1]
        if (sec) sec.hasContent = true
      }
      steps.push({ type: 'note', noteIndex })
      continue
    }

    const msgMatch = directive.match(
      /^(.+?)\s*(<<-->>|<<->>|-->>|->>|--x|-x|--\)|-\)|-->|->)\s*([+-])?\s*([^:]+?)(?:\s*:\s*(.*))?$/
    )
    if (msgMatch) {
      const from = addParticipant(msgMatch[1])
      const op = msgMatch[2]
      const activation = (msgMatch[3] as '+' | '-' | undefined) ?? undefined
      const to = addParticipant(msgMatch[4])
      const label = (msgMatch[5] ?? '').trim()
      if (!from || !to) {
        unparsedLines += 1
        continue
      }
      const wrapped = wrapMultilineLabel(label, 34, 2)
      if (wrapped.truncated) hasTruncatedLabel = true
      const arrow = parseSeqArrowOperator(op)
      let stepNumber: number | undefined
      if (autonumberActive) {
        stepNumber = autonumberNext
        autonumberNext += autonumberStep
      }
      const messageIndex = messages.length
      messages.push({
        from,
        to,
        label,
        dashed: arrow.dashed,
        arrowStart: arrow.arrowStart,
        arrowEnd: arrow.arrowEnd,
        activation,
        stepNumber,
        wrapped,
        y: 0
      })
      for (const activeFrag of fragmentStack) {
        activeFrag.messageIndices.push(messageIndex)
        activeFrag.participantIds.add(from)
        activeFrag.participantIds.add(to)
        const sec = activeFrag.sections[activeFrag.sections.length - 1]
        if (sec) sec.hasContent = true
      }
      steps.push({ type: 'message', messageIndex })
      continue
    }

    unparsedLines += 1
  }

  if (!structuralError && fragmentStack.length > 0) {
    structuralError = `Unclosed "${fragmentStack[fragmentStack.length - 1].kind}" block in sequenceDiagram.`
  }
  if (!structuralError && boxDepth > 0) {
    structuralError = 'Unclosed "box" block in sequenceDiagram.'
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'
  const fragStroke = dark ? '#60a5fa' : '#3b82f6'
  const fragTagBg = dark ? '#1e3a5f' : '#dbeafe'
  const actFill = dark ? '#1e3a5f' : '#dbeafe'
  const actStroke = dark ? '#60a5fa' : '#2563eb'
  const noteFill = dark ? '#332d18' : '#fefce8'
  const noteStroke = dark ? '#a16207' : '#ca8a04'

  const hasRenderable = participants.length > 0 || messages.length > 0 || notes.length > 0
  if (structuralError || !hasRenderable) {
    const width = 460
    const height = 110
    const reason =
      structuralError ?? 'No sequence participants, messages, or notes could be parsed.'
    const svgMarkup = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
      `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
      `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">sequenceDiagram</text>`,
      `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(reason.slice(0, 86))}</text>`,
      '</svg>'
    ].join('')
    return {
      dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
      width,
      height,
      nodeCount: 0,
      edgeCount: 0,
      supported: false,
      notice: `${reason} Switch to Source to inspect.`
    }
  }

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

  const partBoxW = Math.min(200, Math.max(116, Math.ceil(maxPartUnits * 7.2 + 24)))
  const partBoxH = Math.max(32, 18 + maxPartLines * 15)

  // Ensure adjacent lifeline spacing accommodates any interior left/right notes
  let requiredSideNoteGap = 0
  for (const note of notes) {
    if (note.placement === 'left' || note.placement === 'right') {
      const targetIdx = participants.indexOf(note.targets[0])
      const isInterior =
        (note.placement === 'left' && targetIdx > 0) ||
        (note.placement === 'right' && targetIdx >= 0 && targetIdx < participants.length - 1)
      if (isInterior) {
        const estW = Math.max(96, Math.ceil(note.wrapped.maxUnits * 6.8 + 24))
        requiredSideNoteGap = Math.max(requiredSideNoteGap, estW + 28)
      }
    }
  }

  // Ensure adjacent lifeline spacing accommodates numbered messages cleanly without touching lifelines
  let requiredNumberedMsgGap = 0
  for (const m of messages) {
    if (m.stepNumber === undefined || m.from === m.to) continue
    const fromIdx = participants.indexOf(m.from)
    const toIdx = participants.indexOf(m.to)
    if (Math.abs(fromIdx - toIdx) === 1) {
      const badgeW = seqStepBadgeWidth(m.stepNumber)
      const labelW = m.label ? Math.ceil(m.wrapped.maxUnits * 6.4) + 5 : 0
      requiredNumberedMsgGap = Math.max(requiredNumberedMsgGap, badgeW + labelW + 28)
    }
  }

  const colWidth = Math.max(156, partBoxW + 36, requiredSideNoteGap, requiredNumberedMsgGap)
  const padX = 28
  const topY = 44

  const colX = new Map<string, number>()
  participants.forEach((p, idx) => {
    colX.set(p, padX + idx * colWidth + colWidth / 2)
  })

  // Assign chronological Y coordinates across fragments, messages, notes, and activation intervals
  const activeStacks = new Map<string, Array<{ actor: string; depth: number; startY: number }>>()
  const activations: SeqActivation[] = []
  let lastAnchorY: number | undefined

  const pushActivation = (actor: string, startY: number) => {
    const stack = activeStacks.get(actor) ?? []
    stack.push({ actor, depth: stack.length, startY })
    activeStacks.set(actor, stack)
  }

  const popActivation = (actor: string, endY: number) => {
    const stack = activeStacks.get(actor)
    if (!stack || stack.length === 0) return
    const open = stack.pop()!
    const safeEndY = endY > open.startY ? endY : open.startY + 14
    activations.push({
      actor: open.actor,
      depth: open.depth,
      startY: open.startY,
      endY: safeEndY
    })
  }

  let cursorY = topY + partBoxH + 18
  for (let sIdx = 0; sIdx < steps.length; sIdx += 1) {
    const step = steps[sIdx]
    if (step.type === 'fragment-open') {
      if (sIdx > 0) cursorY += 4
      step.fragment.topY = cursorY
      cursorY += 28
      lastAnchorY = undefined
    } else if (step.type === 'fragment-divider') {
      const prevSec = step.fragment.sections[step.sectionIndex - 1]
      if (prevSec && !prevSec.hasContent) cursorY += 14
      const dividerY = cursorY + 4
      step.fragment.sections[step.sectionIndex].dividerY = dividerY
      cursorY = dividerY + 26
      lastAnchorY = undefined
    } else if (step.type === 'fragment-close') {
      const lastSec = step.fragment.sections[step.fragment.sections.length - 1]
      if (lastSec && !lastSec.hasContent) cursorY += 14
      step.fragment.bottomY = cursorY + 4
      cursorY = step.fragment.bottomY + 12
      lastAnchorY = step.fragment.bottomY
    } else if (step.type === 'message') {
      const m = messages[step.messageIndex]
      if (m.from === m.to) {
        m.y = cursorY + 8
        const loopH = Math.max(20, m.wrapped.lines.length * 14)
        cursorY = m.y + loopH + 14
        const arrivalY = m.y + 18
        if (m.activation === '+') {
          pushActivation(m.to, arrivalY)
        } else if (m.activation === '-') {
          popActivation(m.from, arrivalY)
        }
        lastAnchorY = arrivalY
      } else {
        const labelOffset = m.wrapped.lines.length > 1 ? 30 : m.stepNumber !== undefined ? 22 : 20
        m.y = cursorY + labelOffset
        cursorY = m.y + 18
        if (m.activation === '+') {
          pushActivation(m.to, m.y)
        } else if (m.activation === '-') {
          popActivation(m.from, m.y)
        }
        lastAnchorY = m.y
      }
    } else if (step.type === 'note') {
      const note = notes[step.noteIndex]
      const noteH = Math.max(28, 14 + note.wrapped.lines.length * 15)
      note.y = cursorY + 6
      note.h = noteH
      cursorY = note.y + noteH + 12
      lastAnchorY = note.y + noteH
    } else if (step.type === 'activate') {
      pushActivation(step.actor, lastAnchorY ?? cursorY)
    } else if (step.type === 'deactivate') {
      popActivation(step.actor, lastAnchorY ?? cursorY)
    }
  }

  // Close any unclosed activations cleanly at the bottom of the message area
  for (const stack of activeStacks.values()) {
    while (stack.length > 0) {
      const open = stack.pop()!
      const endY = Math.max(open.startY + 16, cursorY - 4)
      activations.push({
        actor: open.actor,
        depth: open.depth,
        startY: open.startY,
        endY
      })
    }
  }
  for (const act of activations) {
    cursorY = Math.max(cursorY, act.endY + 8)
  }

  const getActiveDepth = (actor: string, y: number): number | undefined => {
    let maxDepth: number | undefined
    for (const act of activations) {
      if (act.actor !== actor) continue
      if (act.startY <= y + 0.5 && act.endY >= y - 0.5) {
        if (maxDepth === undefined || act.depth > maxDepth) {
          maxDepth = act.depth
        }
      }
    }
    return maxDepth
  }

  // Compute horizontal bounds for notes
  for (const note of notes) {
    const textW = Math.ceil(note.wrapped.maxUnits * 6.8 + 24)
    if (note.placement === 'over') {
      const xs = note.targets.map((t) => colX.get(t) ?? padX)
      const minTargetX = Math.min(...xs)
      const maxTargetX = Math.max(...xs)
      if (xs.length <= 1) {
        note.w = Math.max(Math.round(partBoxW * 0.9), textW)
        note.x = minTargetX - note.w / 2
      } else {
        const sidePad = Math.min(Math.round(partBoxW / 2), 42)
        const spanW = maxTargetX - minTargetX + sidePad * 2
        note.w = Math.max(spanW, textW)
        note.x = (minTargetX + maxTargetX) / 2 - note.w / 2
      }
    } else if (note.placement === 'left') {
      const anchorX = colX.get(note.targets[0]) ?? padX
      note.w = Math.max(96, textW)
      note.x = anchorX - 14 - note.w
    } else {
      const anchorX = colX.get(note.targets[0]) ?? padX
      note.w = Math.max(96, textW)
      note.x = anchorX + 14
    }
  }

  // Compute horizontal bounds for fragments (deepest to shallowest so parents wrap children)
  const fragsByDepthDesc = [...fragments].sort((a, b) => b.depth - a.depth)
  const allPartXs = participants.map((p) => colX.get(p) ?? padX)
  const fallbackMinX = allPartXs.length > 0 ? Math.min(...allPartXs) - 44 : padX
  const fallbackMaxX = allPartXs.length > 0 ? Math.max(...allPartXs) + 44 : padX + 200

  for (const frag of fragsByDepthDesc) {
    let minX = Number.POSITIVE_INFINITY
    let maxX = Number.NEGATIVE_INFINITY

    for (const pid of frag.participantIds) {
      const px = colX.get(pid)
      if (px === undefined) continue
      minX = Math.min(minX, px - 42)
      maxX = Math.max(maxX, px + 42)
    }
    for (const msgIdx of frag.messageIndices) {
      const m = messages[msgIdx]
      if (m && m.from === m.to) {
        const px = colX.get(m.from) ?? padX
        const badgeExtra = m.stepNumber !== undefined ? seqStepBadgeWidth(m.stepNumber) + 6 : 0
        maxX = Math.max(maxX, px + 52 + badgeExtra + Math.ceil(m.wrapped.maxUnits * 6.8))
      }
    }
    for (const noteIdx of frag.noteIndices) {
      const n = notes[noteIdx]
      if (!n) continue
      minX = Math.min(minX, n.x - 12)
      maxX = Math.max(maxX, n.x + n.w + 12)
    }
    for (const childId of frag.childIds) {
      const child = fragmentById.get(childId)
      if (!child) continue
      minX = Math.min(minX, child.x - 12)
      maxX = Math.max(maxX, child.x + child.w + 12)
    }

    if (!Number.isFinite(minX)) {
      minX = fallbackMinX
      maxX = fallbackMaxX
    }

    const tagW = Math.max(38, Math.ceil(measureVisualUnits(frag.kind) * 7.2 + 16))
    const firstLabel = frag.sections[0]?.label ?? ''
    const firstHeaderW =
      tagW + (firstLabel ? Math.ceil(measureVisualUnits(`[${firstLabel}]`) * 6.8 + 20) : 12)
    const maxDividerW = frag.sections.slice(1).reduce((acc, sec) => {
      const text = `[${sec.label || sec.dividerKeyword}]`
      return Math.max(acc, Math.ceil(measureVisualUnits(text) * 6.8 + 24))
    }, 0)
    const minFragW = Math.max(firstHeaderW, maxDividerW)

    frag.x = minX
    frag.w = Math.max(maxX - minX, minFragW)
  }

  // Compute global horizontal bounds and shift right if any left-of note or fragment extends past padX
  let globalMinX = Number.POSITIVE_INFINITY
  let globalMaxX = Number.NEGATIVE_INFINITY
  for (const p of participants) {
    const cx = colX.get(p) ?? padX
    globalMinX = Math.min(globalMinX, cx - partBoxW / 2)
    globalMaxX = Math.max(globalMaxX, cx + partBoxW / 2)
  }
  for (const m of messages) {
    if (m.from === m.to) {
      const cx = colX.get(m.from) ?? padX
      const dOut = getActiveDepth(m.from, m.y)
      const dIn = getActiveDepth(m.to, m.y + 18)
      const startOff = dOut !== undefined ? 5 + dOut * 6 : 0
      const endOff = dIn !== undefined ? 5 + dIn * 6 : 4
      const selfPad = Math.max(startOff, endOff) + 42
      const badgeExtra = m.stepNumber !== undefined ? seqStepBadgeWidth(m.stepNumber) + 6 : 0
      globalMaxX = Math.max(
        globalMaxX,
        cx + selfPad + badgeExtra + Math.ceil(m.wrapped.maxUnits * 6.8)
      )
    }
  }
  for (const act of activations) {
    const cx = colX.get(act.actor) ?? padX
    globalMaxX = Math.max(globalMaxX, cx + 5 + act.depth * 6 + 6)
  }
  for (const n of notes) {
    globalMinX = Math.min(globalMinX, n.x)
    globalMaxX = Math.max(globalMaxX, n.x + n.w)
  }
  for (const f of fragments) {
    globalMinX = Math.min(globalMinX, f.x)
    globalMaxX = Math.max(globalMaxX, f.x + f.w)
  }

  const shiftX = globalMinX < padX ? Math.ceil(padX - globalMinX) : 0
  if (shiftX > 0) {
    for (const p of participants) {
      colX.set(p, (colX.get(p) ?? padX) + shiftX)
    }
    for (const n of notes) n.x += shiftX
    for (const f of fragments) f.x += shiftX
    globalMaxX += shiftX
  }

  const baseWidth = Math.max(380, padX * 2 + Math.max(participants.length, 2) * colWidth)
  const width = Math.max(baseWidth, Math.ceil(globalMaxX + padX))
  const height = Math.max(180, Math.ceil(cursorY + 18))

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    '<defs>',
    `<marker id="seq-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker>`,
    `<marker id="seq-cross" viewBox="0 0 10 10" refX="5" refY="5" markerWidth="8" markerHeight="8" orient="auto"><path d="M 1.5 1.5 L 8.5 8.5 M 8.5 1.5 L 1.5 8.5" fill="none" stroke="${muted}" stroke-width="1.8" stroke-linecap="round" /></marker>`,
    `<marker id="seq-open" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 1 1 L 9 5 L 1 9" fill="none" stroke="${muted}" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" /></marker>`,
    '</defs>',
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="18" y="24" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">sequenceDiagram</text>`
  ]

  // 1. Participant lifelines (behind fragments, notes, and messages)
  for (const p of participants) {
    const cx = colX.get(p) ?? padX
    parts.push(
      `<line x1="${cx}" y1="${topY + partBoxH}" x2="${cx}" y2="${height - 18}" stroke="${stroke}" stroke-dasharray="4 4" />`
    )
  }

  // 2. Fragment containers (shallowest to deepest, behind messages and notes)
  const fragsByDepthAsc = [...fragments].sort((a, b) => a.depth - b.depth)
  for (const frag of fragsByDepthAsc) {
    const fx = fmtCoord(frag.x)
    const fy = fmtCoord(frag.topY)
    const fw = fmtCoord(frag.w)
    const fh = fmtCoord(Math.max(24, frag.bottomY - frag.topY))
    const tagW = Math.max(38, Math.ceil(measureVisualUnits(frag.kind) * 7.2 + 16))
    const boxFill = frag.rectColor ?? fragStroke
    const boxFillOpacity = frag.rectColor ? '0.16' : '0.04'
    const firstLabel = frag.sections[0]?.label ?? ''
    const titleText = firstLabel ? `${frag.kind} ${firstLabel}` : frag.kind

    parts.push(
      `<g data-fragment-id="${escapeXml(frag.id)}" data-fragment-kind="${escapeXml(frag.kind)}"><title>${escapeXml(titleText)}</title>`,
      `<rect x="${fx}" y="${fy}" width="${fw}" height="${fh}" rx="4" fill="${escapeXml(boxFill)}" fill-opacity="${boxFillOpacity}" stroke="${fragStroke}" stroke-opacity="0.7" stroke-width="1.2" />`,
      `<path d="M ${fx} ${fy} H ${fmtCoord(fx + tagW)} V ${fmtCoord(fy + 14)} L ${fmtCoord(fx + tagW - 6)} ${fmtCoord(fy + 20)} H ${fx} Z" fill="${fragTagBg}" stroke="${fragStroke}" stroke-opacity="0.7" stroke-width="1" />`,
      `<text x="${fmtCoord(fx + (tagW - 4) / 2)}" y="${fmtCoord(fy + 13.5)}" text-anchor="middle" font-family="sans-serif" font-size="10" font-weight="600" fill="${fg}">${escapeXml(frag.kind)}</text>`
    )

    if (firstLabel) {
      parts.push(
        `<text x="${fmtCoord(fx + tagW + 8)}" y="${fmtCoord(fy + 14)}" font-family="sans-serif" font-size="11" font-weight="600" fill="${fg}">[${escapeXml(firstLabel)}]</text>`
      )
    }

    for (let secIdx = 1; secIdx < frag.sections.length; secIdx += 1) {
      const sec = frag.sections[secIdx]
      const divY = fmtCoord(sec.dividerY)
      const divLabel = sec.label || sec.dividerKeyword || 'else'
      parts.push(
        `<line data-fragment-divider="${escapeXml(sec.dividerKeyword ?? 'else')}" x1="${fx}" y1="${divY}" x2="${fmtCoord(fx + fw)}" y2="${divY}" stroke="${fragStroke}" stroke-opacity="0.75" stroke-width="1.1" stroke-dasharray="5 3" />`,
        `<text x="${fmtCoord(fx + 10)}" y="${fmtCoord(divY + 15)}" font-family="sans-serif" font-size="11" font-weight="600" fill="${fg}">[${escapeXml(divLabel)}]</text>`
      )
    }

    parts.push('</g>')
  }

  // 3. Participant header boxes
  for (const p of participants) {
    const cx = colX.get(p) ?? padX
    const displayLabel = participantLabels.get(p) ?? p
    const wrapped = wrappedParticipants.get(p) ?? {
      lines: [displayLabel],
      maxUnits: measureVisualUnits(displayLabel),
      truncated: false
    }
    parts.push(
      `<g data-participant-id="${escapeXml(p)}"><title>${escapeXml(displayLabel)}</title>`,
      `<rect x="${fmtCoord(cx - partBoxW / 2)}" y="${topY}" width="${partBoxW}" height="${partBoxH}" rx="7" fill="${cardBg}" stroke="${accent}" stroke-width="1.3" />`,
      renderSvgTextElement({
        x: fmtCoord(cx),
        cy: topY + partBoxH / 2,
        lines: wrapped.lines,
        fontSize: 12,
        fill: fg
      }),
      '</g>'
    )
  }

  // 4. Activation bars (rendered after lifelines/fragments and before message arrows/labels)
  const sortedActivations = [...activations].sort(
    (a, b) => a.depth - b.depth || a.startY - b.startY
  )
  for (const act of sortedActivations) {
    const cx = colX.get(act.actor) ?? padX
    const barW = 10
    const barX = fmtCoord(cx - barW / 2 + act.depth * 6)
    const barY = fmtCoord(act.startY)
    const barH = fmtCoord(Math.max(12, act.endY - act.startY))
    parts.push(
      `<rect class="mermaid-seq-activation" data-actor="${escapeXml(act.actor)}" data-depth="${act.depth}" x="${barX}" y="${barY}" width="${barW}" height="${barH}" rx="2" fill="${actFill}" stroke="${actStroke}" stroke-width="1.2" />`
    )
  }

  // 5. Messages & Notes in chronological order
  for (const step of steps) {
    if (step.type === 'message') {
      const m = messages[step.messageIndex]
      const x1 = colX.get(m.from) ?? padX
      const x2 = colX.get(m.to) ?? padX
      const y = fmtCoord(m.y)
      const dashAttr = m.dashed ? ' stroke-dasharray="5 3"' : ''
      const startMarker = seqMarkerRef(m.arrowStart)
      const endMarker = seqMarkerRef(m.arrowEnd)
      const startMarkerAttr = startMarker
        ? ` data-arrow-start="${m.arrowStart}" marker-start="${startMarker}"`
        : ''
      const endMarkerAttr = endMarker
        ? ` data-arrow-end="${m.arrowEnd}" marker-end="${endMarker}"`
        : ` data-arrow-end="${m.arrowEnd}"`
      const stepAttr = m.stepNumber !== undefined ? ` data-step-number="${m.stepNumber}"` : ''

      if (x1 === x2) {
        const dOut = getActiveDepth(m.from, m.y)
        const dIn = getActiveDepth(m.to, m.y + 18)
        const startX = dOut !== undefined ? x1 + 5 + dOut * 6 : x1
        const endX = dIn !== undefined ? x1 + 5 + dIn * 6 : x1 + 4
        const loopRightX = Math.max(startX, endX) + 32
        const selfStartX = loopRightX + 6
        parts.push(
          `<g${stepAttr} data-message-from="${escapeXml(m.from)}" data-message-to="${escapeXml(m.to)}"><title>${escapeXml(m.label)}</title>`,
          `<path d="M ${fmtCoord(startX)} ${y} H ${fmtCoord(loopRightX)} V ${fmtCoord(y + 18)} H ${fmtCoord(endX)}" fill="none" stroke="${muted}" stroke-width="1.4"${dashAttr}${startMarkerAttr}${endMarkerAttr} />`
        )
        if (m.stepNumber !== undefined) {
          const badgeW = seqStepBadgeWidth(m.stepNumber)
          const badgeH = 16
          const badgeCy = y + 9
          parts.push(
            `<rect data-step-badge="${m.stepNumber}" x="${fmtCoord(selfStartX)}" y="${fmtCoord(badgeCy - badgeH / 2)}" width="${badgeW}" height="${badgeH}" rx="8" fill="${accent}" />`,
            `<text x="${fmtCoord(selfStartX + badgeW / 2)}" y="${fmtCoord(badgeCy + 3.4)}" text-anchor="middle" font-family="sans-serif" font-size="10" font-weight="700" fill="#ffffff">${m.stepNumber}</text>`
          )
          if (m.label) {
            parts.push(
              renderSvgTextElement({
                x: fmtCoord(selfStartX + badgeW + 5),
                cy: badgeCy,
                lines: m.wrapped.lines,
                fontSize: 11,
                fill: fg,
                anchor: 'start'
              })
            )
          }
        } else if (m.label) {
          parts.push(
            renderSvgTextElement({
              x: fmtCoord(selfStartX),
              cy: y + 9,
              lines: m.wrapped.lines,
              fontSize: 11,
              fill: fg,
              anchor: 'start'
            })
          )
        }
        parts.push('</g>')
      } else {
        const dFrom = getActiveDepth(m.from, m.y)
        const dTo = getActiveDepth(m.to, m.y)
        const movingRight = x2 > x1
        const lineX1 = dFrom !== undefined ? x1 + (movingRight ? 5 : -5) + dFrom * 6 : x1
        const lineX2 = dTo !== undefined ? x2 + (movingRight ? -5 : 5) + dTo * 6 : x2
        const midX = fmtCoord((lineX1 + lineX2) / 2)
        parts.push(
          `<g${stepAttr} data-message-from="${escapeXml(m.from)}" data-message-to="${escapeXml(m.to)}"><title>${escapeXml(m.label)}</title>`,
          `<line x1="${fmtCoord(lineX1)}" y1="${y}" x2="${fmtCoord(lineX2)}" y2="${y}" stroke="${muted}" stroke-width="1.4"${dashAttr}${startMarkerAttr}${endMarkerAttr} />`
        )
        if (m.stepNumber !== undefined) {
          const labelCy = y - (m.wrapped.lines.length > 1 ? 15 : 11)
          const badgeW = seqStepBadgeWidth(m.stepNumber)
          const badgeH = 16
          if (m.label) {
            const textW = Math.ceil(m.wrapped.maxUnits * 6.4)
            const gap = 5
            const totalW = badgeW + gap + textW
            const startX = midX - totalW / 2
            parts.push(
              `<rect data-step-badge="${m.stepNumber}" x="${fmtCoord(startX)}" y="${fmtCoord(labelCy - badgeH / 2)}" width="${badgeW}" height="${badgeH}" rx="8" fill="${accent}" />`,
              `<text x="${fmtCoord(startX + badgeW / 2)}" y="${fmtCoord(labelCy + 3.4)}" text-anchor="middle" font-family="sans-serif" font-size="10" font-weight="700" fill="#ffffff">${m.stepNumber}</text>`,
              renderSvgTextElement({
                x: fmtCoord(startX + badgeW + gap),
                cy: labelCy,
                lines: m.wrapped.lines,
                fontSize: 11,
                fill: fg,
                anchor: 'start'
              })
            )
          } else {
            parts.push(
              `<rect data-step-badge="${m.stepNumber}" x="${fmtCoord(midX - badgeW / 2)}" y="${fmtCoord(labelCy - badgeH / 2)}" width="${badgeW}" height="${badgeH}" rx="8" fill="${accent}" />`,
              `<text x="${fmtCoord(midX)}" y="${fmtCoord(labelCy + 3.4)}" text-anchor="middle" font-family="sans-serif" font-size="10" font-weight="700" fill="#ffffff">${m.stepNumber}</text>`
            )
          }
        } else if (m.label) {
          parts.push(
            renderSvgTextElement({
              x: midX,
              cy: y - (m.wrapped.lines.length > 1 ? 14 : 9),
              lines: m.wrapped.lines,
              fontSize: 11,
              fill: fg
            })
          )
        }
        parts.push('</g>')
      }
    } else if (step.type === 'note') {
      const note = notes[step.noteIndex]
      const nx = fmtCoord(note.x)
      const ny = fmtCoord(note.y)
      const nw = fmtCoord(note.w)
      const nh = fmtCoord(note.h)
      parts.push(
        `<g data-note-placement="${escapeXml(note.placement)}" data-note-targets="${escapeXml(note.targets.join(','))}"><title>${escapeXml(note.rawText)}</title>`,
        `<rect x="${nx}" y="${ny}" width="${nw}" height="${nh}" rx="5" fill="${noteFill}" stroke="${noteStroke}" stroke-width="1.2" />`,
        renderSvgTextElement({
          x: fmtCoord(nx + nw / 2),
          cy: ny + nh / 2,
          lines: note.wrapped.lines,
          fontSize: 11,
          fill: fg
        }),
        '</g>'
      )
    }
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')

  let notice: string | undefined
  if (unparsedLines > 0) {
    notice =
      'Some sequenceDiagram statements could not be rendered; switch to Source to inspect full syntax.'
  } else if (hasTruncatedLabel) {
    notice = 'Long labels were abbreviated with "…"; switch to Source to inspect full text.'
  }

  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: participants.length,
    edgeCount: messages.length,
    supported: true,
    notice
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

type StateNodeKind = 'state' | 'start' | 'end' | 'choice' | 'fork' | 'join'

interface ParsedStateNode {
  id: string
  label: string
  kind: StateNodeKind
  descriptions: string[]
}

interface ParsedStateTransition {
  from: string
  to: string
  label?: string
}

interface ParsedStateComposite {
  key: string
  id: string
  title: string
  depth: number
  parentKey?: string
  memberStateIds: Set<string>
  childKeys: string[]
}

interface ParsedStateNote {
  target: string
  placement: 'left' | 'right'
  text: string
  wrapped: WrappedLabel
  x: number
  y: number
  w: number
  h: number
}

function renderStateDiagramSvg(code: string, dark: boolean): MermaidRenderResult {
  const rawLines = code
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('%%'))

  const header = rawLines[0] ?? 'stateDiagram-v2'
  const states = new Map<string, ParsedStateNode>()
  const stateOrder: string[] = []
  const transitions: ParsedStateTransition[] = []
  const composites: ParsedStateComposite[] = []
  const compositeById = new Map<string, ParsedStateComposite>()
  const compositeStack: ParsedStateComposite[] = []
  const stateCompositePath = new Map<string, string[]>()
  const notes: ParsedStateNote[] = []
  let activeNote: { target: string; placement: 'left' | 'right'; lines: string[] } | null = null
  let isHorizontal = false
  let isReversed = false
  let structuralError: string | undefined
  let unparsedLines = 0
  let hasTruncatedLabel = false

  const registerInActiveComposites = (id: string) => {
    if (compositeStack.length > 0 && !stateCompositePath.has(id)) {
      stateCompositePath.set(
        id,
        compositeStack.map((c) => c.key)
      )
      for (const comp of compositeStack) {
        comp.memberStateIds.add(id)
      }
    }
  }

  const ensureState = (
    id: string,
    opts?: { label?: string; kind?: StateNodeKind }
  ): ParsedStateNode => {
    let existing = states.get(id)
    if (!existing) {
      existing = {
        id,
        label: opts?.label ?? id,
        kind: opts?.kind ?? 'state',
        descriptions: []
      }
      states.set(id, existing)
      stateOrder.push(id)
    } else {
      if (opts?.label && (existing.label === existing.id || opts.label !== id)) {
        existing.label = opts.label
      }
      if (opts?.kind && existing.kind === 'state') {
        existing.kind = opts.kind
      }
    }
    registerInActiveComposites(id)
    return existing
  }

  const resolveEndpoint = (rawToken: string, role: 'from' | 'to'): string => {
    const token = rawToken.trim()
    if (token === '[*]') {
      const scope =
        compositeStack.length > 0 ? `${compositeStack[compositeStack.length - 1].key}__` : ''
      const kind: StateNodeKind = role === 'from' ? 'start' : 'end'
      const id = `${scope}__${kind}__`
      ensureState(id, { label: role === 'from' ? 'Start' : 'End', kind })
      return id
    }
    ensureState(token)
    return token
  }

  for (const line of rawLines.slice(1)) {
    if (activeNote) {
      if (/^end\s+note$/i.test(line)) {
        const text = activeNote.lines.join('\n').trim()
        const wrapped = wrapMultilineLabel(text, 26, 6)
        if (wrapped.truncated) hasTruncatedLabel = true
        notes.push({
          target: activeNote.target,
          placement: activeNote.placement,
          text,
          wrapped,
          x: 0,
          y: 0,
          w: 0,
          h: 0
        })
        activeNote = null
        continue
      }
      activeNote.lines.push(line)
      continue
    }

    if (line === '}') {
      if (compositeStack.length === 0) {
        structuralError = 'Unmatched "}" in stateDiagram.'
        break
      }
      compositeStack.pop()
      continue
    }

    if (line === '--' && compositeStack.length > 0) {
      continue
    }

    const dirMatch = line.match(/^direction\s+(LR|RL|TB|TD|BT)$/i)
    if (dirMatch) {
      if (compositeStack.length === 0) {
        const dir = dirMatch[1].toUpperCase()
        isHorizontal = dir === 'LR' || dir === 'RL'
        isReversed = dir === 'RL' || dir === 'BT'
      }
      continue
    }

    if (/^(?:classDef|class|style|title|accTitle|accDescr)\b/i.test(line)) {
      continue
    }

    const inlineNoteMatch = line.match(/^note\s+(left|right)\s+of\s+([A-Za-z0-9_.-]+)\s*:\s*(.+)$/i)
    if (inlineNoteMatch) {
      const placement = inlineNoteMatch[1].toLowerCase() as 'left' | 'right'
      const target = inlineNoteMatch[2].trim()
      const text = inlineNoteMatch[3].trim()
      ensureState(target)
      const wrapped = wrapMultilineLabel(text, 26, 6)
      if (wrapped.truncated) hasTruncatedLabel = true
      notes.push({ target, placement, text, wrapped, x: 0, y: 0, w: 0, h: 0 })
      continue
    }

    const blockNoteMatch = line.match(/^note\s+(left|right)\s+of\s+([A-Za-z0-9_.-]+)$/i)
    if (blockNoteMatch) {
      const placement = blockNoteMatch[1].toLowerCase() as 'left' | 'right'
      const target = blockNoteMatch[2].trim()
      ensureState(target)
      activeNote = { target, placement, lines: [] }
      continue
    }

    const compAliasOpen = line.match(
      /^state\s+(?:"([^"]+)"|'([^']+)')\s+as\s+([A-Za-z0-9_.-]+)\s*\{$/i
    )
    if (compAliasOpen) {
      const title = (compAliasOpen[1] ?? compAliasOpen[2] ?? '').trim()
      const id = compAliasOpen[3].trim()
      const parent = compositeStack[compositeStack.length - 1]
      const comp: ParsedStateComposite = {
        key: `comp_${composites.length}`,
        id,
        title: title || id,
        depth: compositeStack.length,
        parentKey: parent?.key,
        memberStateIds: new Set<string>(),
        childKeys: []
      }
      if (parent) parent.childKeys.push(comp.key)
      composites.push(comp)
      compositeById.set(id, comp)
      compositeStack.push(comp)
      continue
    }

    const compOpen = line.match(/^state\s+([A-Za-z0-9_.-]+)\s*\{$/i)
    if (compOpen) {
      const id = compOpen[1].trim()
      const parent = compositeStack[compositeStack.length - 1]
      const comp: ParsedStateComposite = {
        key: `comp_${composites.length}`,
        id,
        title: id,
        depth: compositeStack.length,
        parentKey: parent?.key,
        memberStateIds: new Set<string>(),
        childKeys: []
      }
      if (parent) parent.childKeys.push(comp.key)
      composites.push(comp)
      compositeById.set(id, comp)
      compositeStack.push(comp)
      continue
    }

    const stereoMatch = line.match(/^state\s+([A-Za-z0-9_.-]+)\s*<<(choice|fork|join)>>$/i)
    if (stereoMatch) {
      const id = stereoMatch[1].trim()
      const kind = stereoMatch[2].toLowerCase() as 'choice' | 'fork' | 'join'
      ensureState(id, { kind })
      continue
    }

    const stateAliasMatch = line.match(
      /^state\s+(?:"([^"]+)"|'([^']+)')\s+as\s+([A-Za-z0-9_.-]+)$/i
    )
    if (stateAliasMatch) {
      const label = (stateAliasMatch[1] ?? stateAliasMatch[2] ?? '').trim()
      const id = stateAliasMatch[3].trim()
      ensureState(id, { label: label || id })
      continue
    }

    const statePlainMatch = line.match(/^state\s+([A-Za-z0-9_.-]+)$/i)
    if (statePlainMatch) {
      ensureState(statePlainMatch[1].trim())
      continue
    }

    const transMatch = line.match(
      /^(\[\*\]|[A-Za-z0-9_.-]+)\s*(-->|->)\s*(\[\*\]|[A-Za-z0-9_.-]+)(?:\s*:\s*(.*))?$/
    )
    if (transMatch) {
      const from = resolveEndpoint(transMatch[1], 'from')
      const to = resolveEndpoint(transMatch[3], 'to')
      const label = transMatch[4]?.trim() || undefined
      transitions.push({ from, to, label })
      continue
    }

    const descMatch = line.match(/^([A-Za-z0-9_.-]+)\s*:\s*(.+)$/)
    if (descMatch) {
      const st = ensureState(descMatch[1].trim())
      const desc = descMatch[2].trim()
      if (desc) st.descriptions.push(desc)
      continue
    }

    unparsedLines += 1
  }

  if (!structuralError && activeNote) {
    structuralError = 'Unclosed "note" block in stateDiagram.'
  }
  if (!structuralError && compositeStack.length > 0) {
    structuralError = 'Unclosed composite state block in stateDiagram.'
  }

  // Promote empty composite declarations into regular leaf states; remove non-empty composite IDs
  // from leaf stateOrder if referenced by an outer transition so we don't draw a duplicate box.
  const nonEmptyComposites: ParsedStateComposite[] = []
  const nonEmptyCompositeById = new Map<string, ParsedStateComposite>()
  for (const comp of composites) {
    if (comp.memberStateIds.size > 0) {
      nonEmptyComposites.push(comp)
      nonEmptyCompositeById.set(comp.id, comp)
    } else {
      ensureState(comp.id, { label: comp.title })
    }
  }
  const leafStateOrder = stateOrder.filter((id) => !nonEmptyCompositeById.has(id))

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'
  const noteFill = dark ? '#332d18' : '#fefce8'
  const noteStroke = dark ? '#a16207' : '#ca8a04'

  if (structuralError || (leafStateOrder.length === 0 && transitions.length === 0)) {
    const width = 460
    const height = 110
    const reason = structuralError ?? 'No valid stateDiagram states or transitions could be parsed.'
    const svgMarkup = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
      `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
      `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${escapeXml(header.slice(0, 48))}</text>`,
      `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(reason.slice(0, 86))}</text>`,
      '</svg>'
    ].join('')
    return {
      dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
      width,
      height,
      nodeCount: 0,
      edgeCount: 0,
      supported: false,
      notice: `${reason} Switch to Source to inspect.`
    }
  }

  // Wrap labels and descriptions for every regular leaf state
  const wrappedTitles = new Map<string, WrappedLabel>()
  const wrappedDescs = new Map<string, WrappedLabel[]>()
  let maxUnits = 8
  for (const id of leafStateOrder) {
    const st = states.get(id)!
    if (st.kind !== 'state') continue
    const wt = wrapMultilineLabel(st.label, 26, 3)
    if (wt.truncated) hasTruncatedLabel = true
    wrappedTitles.set(id, wt)
    maxUnits = Math.max(maxUnits, wt.maxUnits)
    const descs = st.descriptions.map((d) => {
      const wd = wrapMultilineLabel(d, 30, 2)
      if (wd.truncated) hasTruncatedLabel = true
      maxUnits = Math.max(maxUnits, wd.maxUnits)
      return wd
    })
    wrappedDescs.set(id, descs)
  }

  const wrappedEdgeLabels = transitions.map((tr) => {
    if (!tr.label) return null
    const wrapped = wrapMultilineLabel(tr.label, 24, 2)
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

  const defaultStateW = Math.min(256, Math.max(108, Math.ceil(maxUnits * 7.2 + 28)))
  const sizeById = new Map<string, { w: number; h: number; titleH: number }>()
  for (const id of leafStateOrder) {
    const st = states.get(id)!
    if (st.kind === 'start' || st.kind === 'end') {
      sizeById.set(id, { w: 24, h: 24, titleH: 24 })
    } else if (st.kind === 'choice') {
      sizeById.set(id, { w: 34, h: 34, titleH: 34 })
    } else if (st.kind === 'fork' || st.kind === 'join') {
      sizeById.set(id, isHorizontal ? { w: 10, h: 52, titleH: 52 } : { w: 68, h: 10, titleH: 10 })
    } else {
      const titleLines = wrappedTitles.get(id)?.lines.length ?? 1
      const titleH = Math.max(36, 18 + titleLines * 15)
      const descs = wrappedDescs.get(id) ?? []
      if (descs.length === 0) {
        sizeById.set(id, { w: defaultStateW, h: Math.max(38, titleH), titleH })
      } else {
        const descLines = descs.reduce((acc, w) => acc + w.lines.length, 0)
        sizeById.set(id, { w: defaultStateW, h: titleH + 8 + descLines * 15 + 8, titleH })
      }
    }
  }

  // Expand transitions touching composite containers to their member states for layering
  const layoutEdges: Array<{ from: string; to: string }> = []
  for (const tr of transitions) {
    const fromComp = nonEmptyCompositeById.get(tr.from)
    const toComp = nonEmptyCompositeById.get(tr.to)
    const fromIds = fromComp ? [...fromComp.memberStateIds] : [tr.from]
    const toIds = toComp ? [...toComp.memberStateIds] : [tr.to]
    for (const f of fromIds) {
      for (const t of toIds) {
        if (f !== t) layoutEdges.push({ from: f, to: t })
      }
    }
  }

  const { layerById, maxLayer } = assignTopologicalLayers(leafStateOrder, layoutEdges)

  const layers = new Map<number, string[]>()
  for (const id of leafStateOrder) {
    const l = layerById.get(id) ?? 0
    const bucket = layers.get(l) ?? []
    bucket.push(id)
    layers.set(l, bucket)
  }

  const hasComposites = nonEmptyComposites.length > 0
  const maxCompDepth = nonEmptyComposites.reduce((acc, c) => Math.max(acc, c.depth + 1), 0)
  if (hasComposites) {
    const groupFirstSeen = new Map<string, number>()
    let groupCounter = 0
    for (const id of leafStateOrder) {
      const groupKey = (stateCompositePath.get(id) ?? []).join('/')
      if (!groupFirstSeen.has(groupKey)) {
        groupFirstSeen.set(groupKey, groupCounter)
        groupCounter += 1
      }
    }
    for (const [l, bucket] of layers.entries()) {
      const sorted = [...bucket].sort((a, b) => {
        const ga = groupFirstSeen.get((stateCompositePath.get(a) ?? []).join('/')) ?? 0
        const gb = groupFirstSeen.get((stateCompositePath.get(b) ?? []).join('/')) ?? 0
        return ga - gb
      })
      layers.set(l, sorted)
    }
  }

  const edgePillSpace = isHorizontal
    ? Math.ceil(maxEdgeLabelUnits * 6.4 + 34)
    : maxEdgeLabelLines > 0
      ? 30 + maxEdgeLabelLines * 14
      : 0
  const gapPrimary = Math.max(
    54,
    edgePillSpace,
    hasComposites ? (isHorizontal ? 38 + maxCompDepth * 28 : 38 + maxCompDepth * 34) : 0
  )
  const gapCross = hasComposites
    ? isHorizontal
      ? 28 + maxCompDepth * 34
      : 28 + maxCompDepth * 24
    : 28
  const padX = 28
  const headerH = 42
  const padBottom = 26

  const coords = new Map<string, NodeRect>()
  let width = 360
  let height = 180

  if (isHorizontal) {
    const visualOrder: number[] = []
    for (let l = 0; l <= maxLayer; l += 1) {
      visualOrder.push(isReversed ? maxLayer - l : l)
    }
    const colWidthByLayer = new Map<number, number>()
    const colHeightByLayer = new Map<number, number>()
    let maxColH = 0
    for (let l = 0; l <= maxLayer; l += 1) {
      const bucket = layers.get(l) ?? []
      const colW = bucket.reduce((acc, id) => Math.max(acc, sizeById.get(id)?.w ?? 40), 24)
      const colH =
        bucket.reduce((acc, id) => acc + (sizeById.get(id)?.h ?? 38), 0) +
        Math.max(0, bucket.length - 1) * gapCross
      colWidthByLayer.set(l, colW)
      colHeightByLayer.set(l, colH)
      maxColH = Math.max(maxColH, colH)
    }
    const totalColsW =
      visualOrder.reduce((acc, l) => acc + (colWidthByLayer.get(l) ?? 24), 0) +
      Math.max(0, visualOrder.length - 1) * gapPrimary
    width = Math.max(360, padX * 2 + totalColsW)
    height = Math.max(180, headerH + padBottom + maxColH)

    let x = padX
    for (const l of visualOrder) {
      const bucket = layers.get(l) ?? []
      const colW = colWidthByLayer.get(l) ?? 24
      const colH = colHeightByLayer.get(l) ?? 0
      let y = headerH + Math.max(0, (height - headerH - padBottom - colH) / 2)
      for (const id of bucket) {
        const sz = sizeById.get(id) ?? { w: 40, h: 38, titleH: 38 }
        const bx = x + (colW - sz.w) / 2
        coords.set(id, { x: bx, y, w: sz.w, h: sz.h, cx: bx + sz.w / 2, cy: y + sz.h / 2 })
        y += sz.h + gapCross
      }
      x += colW + gapPrimary
    }
  } else {
    const visualOrder: number[] = []
    for (let l = 0; l <= maxLayer; l += 1) {
      visualOrder.push(isReversed ? maxLayer - l : l)
    }
    const rowWidthByLayer = new Map<number, number>()
    const rowHeightByLayer = new Map<number, number>()
    let maxRowW = 0
    for (let l = 0; l <= maxLayer; l += 1) {
      const bucket = layers.get(l) ?? []
      const rowW =
        bucket.reduce((acc, id) => acc + (sizeById.get(id)?.w ?? 40), 0) +
        Math.max(0, bucket.length - 1) * gapCross
      const rowH = bucket.reduce((acc, id) => Math.max(acc, sizeById.get(id)?.h ?? 24), 24)
      rowWidthByLayer.set(l, rowW)
      rowHeightByLayer.set(l, rowH)
      maxRowW = Math.max(maxRowW, rowW)
    }
    const totalRowsH =
      visualOrder.reduce((acc, l) => acc + (rowHeightByLayer.get(l) ?? 24), 0) +
      Math.max(0, visualOrder.length - 1) * gapPrimary
    width = Math.max(360, padX * 2 + maxRowW)
    height = Math.max(180, headerH + padBottom + totalRowsH)

    let y = headerH
    for (const l of visualOrder) {
      const bucket = layers.get(l) ?? []
      const rowW = rowWidthByLayer.get(l) ?? 0
      const rowH = rowHeightByLayer.get(l) ?? 24
      let x = Math.max(padX, (width - rowW) / 2)
      for (const id of bucket) {
        const sz = sizeById.get(id) ?? { w: 40, h: 38, titleH: 38 }
        const by = y + (rowH - sz.h) / 2
        coords.set(id, { x, y: by, w: sz.w, h: sz.h, cx: x + sz.w / 2, cy: by + sz.h / 2 })
        x += sz.w + gapCross
      }
      y += rowH + gapPrimary
    }
  }

  interface CompositeBox {
    comp: ParsedStateComposite
    x: number
    y: number
    w: number
    h: number
  }
  const compositeBoxes = new Map<string, CompositeBox>()
  if (hasComposites) {
    const sortedByDepthDesc = [...nonEmptyComposites].sort((a, b) => b.depth - a.depth)
    const cPadX = 16
    const cPadTop = 30
    const cPadBottom = 16
    for (const comp of sortedByDepthDesc) {
      let minX = Number.POSITIVE_INFINITY
      let minY = Number.POSITIVE_INFINITY
      let maxX = Number.NEGATIVE_INFINITY
      let maxY = Number.NEGATIVE_INFINITY
      for (const stateId of comp.memberStateIds) {
        const pos = coords.get(stateId)
        if (!pos) continue
        minX = Math.min(minX, pos.x)
        minY = Math.min(minY, pos.y)
        maxX = Math.max(maxX, pos.x + pos.w)
        maxY = Math.max(maxY, pos.y + pos.h)
      }
      for (const childKey of comp.childKeys) {
        const childBox = compositeBoxes.get(childKey)
        if (!childBox) continue
        minX = Math.min(minX, childBox.x)
        minY = Math.min(minY, childBox.y)
        maxX = Math.max(maxX, childBox.x + childBox.w)
        maxY = Math.max(maxY, childBox.y + childBox.h)
      }
      if (!Number.isFinite(minX)) continue
      const x = minX - cPadX
      const y = minY - cPadTop
      const contentW = maxX - minX + cPadX * 2
      const h = maxY - minY + cPadTop + cPadBottom
      const titleMinW = Math.ceil(measureVisualUnits(comp.title) * 6.8 + 28)
      compositeBoxes.set(comp.key, { comp, x, y, w: Math.max(contentW, titleMinW), h })
    }
  }

  // Position state notes cleanly beside their target state (avoiding overlaps with peer nodes)
  const noteRectMap = new Map<string, NodeRect>()
  for (const [id, rect] of coords.entries()) noteRectMap.set(id, rect)
  for (const box of compositeBoxes.values()) {
    noteRectMap.set(box.comp.id, {
      x: box.x,
      y: box.y,
      w: box.w,
      h: box.h,
      cx: box.x + box.w / 2,
      cy: box.y + box.h / 2
    })
  }

  const overlapsAnyState = (
    targetId: string,
    x: number,
    y: number,
    w: number,
    h: number
  ): boolean => {
    for (const [id, rect] of coords.entries()) {
      if (id === targetId) continue
      if (
        rect.x < x + w + 8 &&
        rect.x + rect.w > x - 8 &&
        rect.y < y + h + 6 &&
        rect.y + rect.h > y - 6
      ) {
        return true
      }
    }
    return false
  }

  for (const note of notes) {
    const targetRect = noteRectMap.get(note.target)
    if (!targetRect) continue
    note.w = Math.max(96, Math.ceil(note.wrapped.maxUnits * 6.8 + 24))
    note.h = Math.max(28, 14 + note.wrapped.lines.length * 15)
    note.y = targetRect.cy - note.h / 2

    if (note.placement === 'right') {
      const sideX = targetRect.x + targetRect.w + 22
      if (isHorizontal && overlapsAnyState(note.target, sideX, note.y, note.w, note.h)) {
        note.x = targetRect.cx - note.w / 2
        note.y = targetRect.y + targetRect.h + 20
      } else {
        let candidateX = sideX
        for (const [id, rect] of coords.entries()) {
          if (id === note.target) continue
          if (
            rect.y < note.y + note.h + 6 &&
            rect.y + rect.h > note.y - 6 &&
            rect.x + rect.w > candidateX - 8
          ) {
            candidateX = Math.max(candidateX, rect.x + rect.w + 22)
          }
        }
        note.x = candidateX
      }
    } else {
      const sideX = targetRect.x - 22 - note.w
      if (isHorizontal && overlapsAnyState(note.target, sideX, note.y, note.w, note.h)) {
        note.x = targetRect.cx - note.w / 2
        note.y = targetRect.y - note.h - 20
      } else {
        let candidateX = sideX
        for (const [id, rect] of coords.entries()) {
          if (id === note.target) continue
          if (
            rect.y < note.y + note.h + 6 &&
            rect.y + rect.h > note.y - 6 &&
            rect.x < candidateX + note.w + 8
          ) {
            candidateX = Math.min(candidateX, rect.x - 22 - note.w)
          }
        }
        note.x = candidateX
      }
    }
  }

  // Normalize minX / minY across states, composites, and notes so nothing clips left/top
  let contentMinX = Number.POSITIVE_INFINITY
  let contentMinY = Number.POSITIVE_INFINITY
  let contentMaxX = Number.NEGATIVE_INFINITY
  let contentMaxY = Number.NEGATIVE_INFINITY
  for (const pos of coords.values()) {
    contentMinX = Math.min(contentMinX, pos.x)
    contentMinY = Math.min(contentMinY, pos.y)
    contentMaxX = Math.max(contentMaxX, pos.x + pos.w)
    contentMaxY = Math.max(contentMaxY, pos.y + pos.h)
  }
  for (const box of compositeBoxes.values()) {
    contentMinX = Math.min(contentMinX, box.x)
    contentMinY = Math.min(contentMinY, box.y)
    contentMaxX = Math.max(contentMaxX, box.x + box.w)
    contentMaxY = Math.max(contentMaxY, box.y + box.h)
  }
  for (const note of notes) {
    if (note.w <= 0) continue
    contentMinX = Math.min(contentMinX, note.x)
    contentMinY = Math.min(contentMinY, note.y)
    contentMaxX = Math.max(contentMaxX, note.x + note.w)
    contentMaxY = Math.max(contentMaxY, note.y + note.h)
  }

  const shiftX = contentMinX < 24 ? Math.ceil(24 - contentMinX) : 0
  const shiftY = contentMinY < 42 ? Math.ceil(42 - contentMinY) : 0
  if (shiftX !== 0 || shiftY !== 0) {
    for (const pos of coords.values()) {
      pos.x += shiftX
      pos.y += shiftY
      pos.cx += shiftX
      pos.cy += shiftY
    }
    for (const box of compositeBoxes.values()) {
      box.x += shiftX
      box.y += shiftY
    }
    for (const note of notes) {
      note.x += shiftX
      note.y += shiftY
    }
    contentMaxX += shiftX
    contentMaxY += shiftY
  }

  // Build endpoint map (leaf states + composite containers) for transition routing
  const routeNodeRects = new Map<string, NodeRect>(coords)
  const routeLayerById = new Map<string, number>(layerById)
  for (const box of compositeBoxes.values()) {
    routeNodeRects.set(box.comp.id, {
      x: box.x,
      y: box.y,
      w: box.w,
      h: box.h,
      cx: box.x + box.w / 2,
      cy: box.y + box.h / 2
    })
    let compLayer = 0
    for (const memberId of box.comp.memberStateIds) {
      compLayer = Math.max(compLayer, layerById.get(memberId) ?? 0)
    }
    routeLayerById.set(box.comp.id, compLayer)
  }

  let routed = computeRoutedGraphEdges({
    nodes: routeNodeRects,
    edges: transitions.map((tr) => ({ from: tr.from, to: tr.to, label: tr.label })),
    wrappedEdgeLabels,
    layerById: routeLayerById,
    isHorizontal,
    gapPrimary,
    extraBounds: { minX: contentMinX, minY: contentMinY, maxX: contentMaxX, maxY: contentMaxY },
    obstacleIds: new Set(leafStateOrder)
  })
  const routeShiftX = routed.minX < 20 ? Math.ceil(24 - routed.minX) : 0
  const routeShiftY = routed.minY < 38 ? Math.ceil(40 - routed.minY) : 0
  if (routeShiftX > 0 || routeShiftY > 0) {
    for (const pos of coords.values()) {
      pos.x += routeShiftX
      pos.y += routeShiftY
      pos.cx += routeShiftX
      pos.cy += routeShiftY
    }
    for (const box of compositeBoxes.values()) {
      box.x += routeShiftX
      box.y += routeShiftY
    }
    for (const note of notes) {
      note.x += routeShiftX
      note.y += routeShiftY
    }
    for (const rect of routeNodeRects.values()) {
      rect.x += routeShiftX
      rect.y += routeShiftY
      rect.cx += routeShiftX
      rect.cy += routeShiftY
    }
    contentMaxX += routeShiftX
    contentMaxY += routeShiftY
    routed = computeRoutedGraphEdges({
      nodes: routeNodeRects,
      edges: transitions.map((tr) => ({ from: tr.from, to: tr.to, label: tr.label })),
      wrappedEdgeLabels,
      layerById: routeLayerById,
      isHorizontal,
      gapPrimary,
      extraBounds: { maxX: contentMaxX, maxY: contentMaxY },
      obstacleIds: new Set(leafStateOrder)
    })
  }

  width = Math.max(width, Math.ceil(Math.max(contentMaxX, routed.maxX) + padX))
  height = Math.max(height, Math.ceil(Math.max(contentMaxY, routed.maxY) + padBottom))

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<defs><marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker></defs>`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padX}" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">${escapeXml(header.slice(0, 48))}</text>`
  ]

  // 1. Composite state frames behind transitions and states
  const orderedComposites = [...compositeBoxes.values()].sort((a, b) => a.comp.depth - b.comp.depth)
  for (const box of orderedComposites) {
    const maxTitleUnits = Math.max(8, Math.floor((box.w - 24) / 6.8))
    const wrappedTitle = wrapLabelLines(box.comp.title, maxTitleUnits, 1)
    if (wrappedTitle.truncated) hasTruncatedLabel = true
    parts.push(
      `<g data-state-composite="${escapeXml(box.comp.id)}"><title>${escapeXml(box.comp.title)}</title>`,
      `<rect x="${fmtCoord(box.x)}" y="${fmtCoord(box.y)}" width="${fmtCoord(box.w)}" height="${fmtCoord(box.h)}" rx="10" fill="${accent}" fill-opacity="0.05" stroke="${muted}" stroke-opacity="0.65" stroke-width="1.2" />`,
      `<line x1="${fmtCoord(box.x)}" y1="${fmtCoord(box.y + 24)}" x2="${fmtCoord(box.x + box.w)}" y2="${fmtCoord(box.y + 24)}" stroke="${muted}" stroke-opacity="0.35" stroke-width="1" />`,
      `<text x="${fmtCoord(box.x + 12)}" y="${fmtCoord(box.y + 16)}" font-family="sans-serif" font-size="11" font-weight="600" fill="${fg}">${escapeXml(wrappedTitle.lines[0] ?? box.comp.title)}</text>`,
      '</g>'
    )
  }

  // 2. Routed transitions
  for (const re of routed.edges) {
    const tr = transitions[re.edgeIndex]
    const wrappedEdge = wrappedEdgeLabels[re.edgeIndex]
    parts.push(
      `<g data-transition-from="${escapeXml(tr.from)}" data-transition-to="${escapeXml(tr.to)}" data-edge-routed="${re.routed}">`,
      `<path d="${re.d}" fill="none" stroke="${muted}" stroke-width="1.4" marker-end="url(#arr)" />`
    )
    if (tr.label && wrappedEdge && re.labelPos) {
      parts.push(
        `<title>${escapeXml(tr.label)}</title>`,
        `<rect x="${fmtCoord(re.labelPos.x - re.labelPos.w / 2)}" y="${fmtCoord(re.labelPos.y - re.labelPos.h / 2)}" width="${re.labelPos.w}" height="${re.labelPos.h}" rx="4" fill="${bg}" stroke="${stroke}" stroke-width="0.8" />`,
        renderSvgTextElement({
          x: re.labelPos.x,
          cy: re.labelPos.y,
          lines: wrappedEdge.lines,
          fontSize: 10,
          fill: muted
        })
      )
    }
    parts.push('</g>')
  }

  // 3. State notes & dashed connectors
  for (const note of notes) {
    const targetRect = routeNodeRects.get(note.target)
    if (!targetRect || note.w <= 0) continue
    let connX1 = targetRect.cx
    let connY1 = targetRect.cy
    let connX2 = note.x + note.w / 2
    let connY2 = note.y + note.h / 2
    if (note.x >= targetRect.x + targetRect.w) {
      connX1 = targetRect.x + targetRect.w
      connX2 = note.x
    } else if (note.x + note.w <= targetRect.x) {
      connX1 = targetRect.x
      connX2 = note.x + note.w
    } else if (note.y >= targetRect.y + targetRect.h) {
      connY1 = targetRect.y + targetRect.h
      connY2 = note.y
    } else {
      connY1 = targetRect.y
      connY2 = note.y + note.h
    }
    parts.push(
      `<g data-state-note="${escapeXml(note.target)}" data-note-placement="${note.placement}"><title>${escapeXml(note.text)}</title>`,
      `<line x1="${fmtCoord(connX1)}" y1="${fmtCoord(connY1)}" x2="${fmtCoord(connX2)}" y2="${fmtCoord(connY2)}" stroke="${noteStroke}" stroke-opacity="0.7" stroke-width="1.1" stroke-dasharray="3 3" />`,
      `<rect x="${fmtCoord(note.x)}" y="${fmtCoord(note.y)}" width="${fmtCoord(note.w)}" height="${fmtCoord(note.h)}" rx="5" fill="${noteFill}" stroke="${noteStroke}" stroke-width="1.2" />`,
      renderSvgTextElement({
        x: fmtCoord(note.x + note.w / 2),
        cy: note.y + note.h / 2,
        lines: note.wrapped.lines,
        fontSize: 11,
        fill: fg
      }),
      '</g>'
    )
  }

  // 4. Leaf states & start/end pseudo-states
  for (const id of leafStateOrder) {
    const st = states.get(id)!
    const pos = coords.get(id)
    if (!pos) continue

    if (st.kind === 'start') {
      parts.push(
        `<g data-state-id="${escapeXml(st.id)}" data-state-kind="start"><title>Start</title>`,
        `<circle cx="${fmtCoord(pos.cx)}" cy="${fmtCoord(pos.cy)}" r="10" fill="${fg}" stroke="${fg}" stroke-width="1.5" />`,
        '</g>'
      )
      continue
    }

    if (st.kind === 'end') {
      parts.push(
        `<g data-state-id="${escapeXml(st.id)}" data-state-kind="end"><title>End</title>`,
        `<circle cx="${fmtCoord(pos.cx)}" cy="${fmtCoord(pos.cy)}" r="11" fill="${bg}" stroke="${fg}" stroke-width="1.6" />`,
        `<circle cx="${fmtCoord(pos.cx)}" cy="${fmtCoord(pos.cy)}" r="6.5" fill="${fg}" />`,
        '</g>'
      )
      continue
    }

    if (st.kind === 'choice') {
      const pts = `${fmtCoord(pos.cx)},${fmtCoord(pos.y)} ${fmtCoord(pos.x + pos.w)},${fmtCoord(pos.cy)} ${fmtCoord(pos.cx)},${fmtCoord(pos.y + pos.h)} ${fmtCoord(pos.x)},${fmtCoord(pos.cy)}`
      parts.push(
        `<g data-state-id="${escapeXml(st.id)}" data-state-kind="choice"><title>${escapeXml(st.label)}</title>`,
        `<polygon points="${pts}" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`,
        '</g>'
      )
      continue
    }

    if (st.kind === 'fork' || st.kind === 'join') {
      parts.push(
        `<g data-state-id="${escapeXml(st.id)}" data-state-kind="${st.kind}"><title>${escapeXml(st.label)}</title>`,
        `<rect x="${fmtCoord(pos.x)}" y="${fmtCoord(pos.y)}" width="${fmtCoord(pos.w)}" height="${fmtCoord(pos.h)}" rx="3" fill="${fg}" />`,
        '</g>'
      )
      continue
    }

    const sz = sizeById.get(id) ?? { w: pos.w, h: pos.h, titleH: pos.h }
    const wrappedTitle = wrappedTitles.get(id) ?? {
      lines: [st.label],
      maxUnits: measureVisualUnits(st.label),
      truncated: false
    }
    const descWraps = wrappedDescs.get(id) ?? []

    parts.push(
      `<g data-state-id="${escapeXml(st.id)}" data-state-kind="state"><title>${escapeXml(st.label)}</title>`,
      `<rect x="${fmtCoord(pos.x)}" y="${fmtCoord(pos.y)}" width="${fmtCoord(pos.w)}" height="${fmtCoord(pos.h)}" rx="10" fill="${cardBg}" stroke="${accent}" stroke-width="1.4" />`,
      renderSvgTextElement({
        x: fmtCoord(pos.cx),
        cy: descWraps.length === 0 ? pos.cy : pos.y + sz.titleH / 2,
        lines: wrappedTitle.lines,
        fontSize: 12,
        fill: fg
      })
    )

    if (descWraps.length > 0) {
      const divY = fmtCoord(pos.y + sz.titleH)
      parts.push(
        `<line x1="${fmtCoord(pos.x)}" y1="${divY}" x2="${fmtCoord(pos.x + pos.w)}" y2="${divY}" stroke="${accent}" stroke-opacity="0.45" stroke-width="1" />`
      )
      let rowY = divY + 16
      for (const wd of descWraps) {
        for (const descLine of wd.lines) {
          parts.push(
            `<text x="${fmtCoord(pos.x + 12)}" y="${fmtCoord(rowY)}" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(descLine)}</text>`
          )
          rowY += 15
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
      'Some stateDiagram statements could not be rendered; switch to Source to inspect full syntax.'
  } else if (hasTruncatedLabel) {
    notice = 'Long labels were abbreviated with "…"; switch to Source to inspect full text.'
  }

  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: leafStateOrder.length,
    edgeCount: transitions.length,
    supported: true,
    notice
  }
}

function splitRawLinesPreservingIndent(code: string): string[] {
  return code.replace(/\r\n?/g, '\n').split('\n')
}

function renderErDiagramSvg(code: string, dark: boolean): MermaidRenderResult {
  interface ErAttr {
    attrType: string
    name: string
    key?: string
    comment?: string
  }
  interface ErRel {
    from: string
    to: string
    leftCard: string
    rightCard: string
    dashed: boolean
    label: string
  }

  const rawLines = code
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/%%.*$/, '').trim())
    .filter(Boolean)

  const entities = new Map<string, ErAttr[]>()
  const entityOrder: string[] = []
  const rels: ErRel[] = []

  const ensureEntity = (name: string) => {
    const clean = stripWrappingQuotes(name)
    if (!clean) return ''
    if (!entities.has(clean)) {
      entities.set(clean, [])
      entityOrder.push(clean)
    }
    return clean
  }

  const cardText = (token: string): string => {
    const t = token.trim()
    if (t === '||' || t === '1') return '1'
    if (t === '|o' || t === 'o|' || t === '0..1') return '0..1'
    if (t === '}|' || t === '|{' || t === '1+' || t === '1..*') return '1..*'
    if (t === '}o' || t === 'o{' || t === '0+' || t === '0..*') return '0..*'
    return t
  }

  const relRe =
    /^("[^"]+"|[A-Za-z0-9_.-]+)\s+(\|\||\|o|o\||\}\||\|\{|\}o|o\{|1|0\+|1\+)\s*(--|\.\.)\s*(\|\||\|o|o\||\}\||\|\{|\}o|o\{|1|0\+|1\+)\s+("[^"]+"|[A-Za-z0-9_.-]+)(?:\s*:\s*(.*))?$/
  const blockStartRe = /^("[^"]+"|[A-Za-z0-9_.-]+)\s*\{$/
  let currentEntity: string | null = null

  for (const line of rawLines.slice(1)) {
    if (currentEntity) {
      if (line === '}') {
        currentEntity = null
        continue
      }
      const commentMatch = line.match(/"([^"]*)"\s*$/)
      const withoutComment = commentMatch ? line.slice(0, commentMatch.index).trim() : line
      const tokens = withoutComment.split(/\s+/).filter(Boolean)
      if (tokens.length >= 2) {
        entities.get(currentEntity)?.push({
          attrType: tokens[0],
          name: tokens[1],
          key: tokens.slice(2).join(' ') || undefined,
          comment: commentMatch?.[1]
        })
      } else if (tokens.length === 1) {
        entities.get(currentEntity)?.push({ attrType: '', name: tokens[0] })
      }
      continue
    }

    const blockMatch = line.match(blockStartRe)
    if (blockMatch) {
      currentEntity = ensureEntity(blockMatch[1])
      continue
    }

    const relMatch = line.match(relRe)
    if (relMatch) {
      const from = ensureEntity(relMatch[1])
      const to = ensureEntity(relMatch[5])
      if (from && to) {
        rels.push({
          from,
          to,
          leftCard: cardText(relMatch[2]),
          rightCard: cardText(relMatch[4]),
          dashed: relMatch[3] === '..',
          label: stripWrappingQuotes(relMatch[6] ?? '')
        })
      }
      continue
    }

    if (/^[A-Za-z0-9_.-]+$/.test(line) && !/^(direction|classDef|style)\b/i.test(line)) {
      ensureEntity(line)
    }
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const cardBg = dark ? '#27272a' : '#f4f4f5'
  const headerBg = dark ? '#1e3a5f' : '#dbeafe'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const accent = '#2563eb'
  const bg = dark ? '#18181b' : '#ffffff'

  if (entityOrder.length === 0) {
    return buildUnsupportedResult('erDiagram', dark, 'No ER entities could be parsed.')
  }

  const parsedEdges: ParsedEdge[] = rels.map((r) => ({
    from: r.from,
    to: r.to,
    label: r.label || undefined,
    dashed: r.dashed,
    lineStyle: r.dashed ? 'dashed' : 'solid',
    startArrow: 'none',
    endArrow: 'none'
  }))
  const { layerById, maxLayer } = assignTopologicalLayers(entityOrder, parsedEdges)

  const boxDims = new Map<string, { w: number; h: number }>()
  for (const name of entityOrder) {
    const attrs = entities.get(name) ?? []
    let maxUnits = measureVisualUnits(name) + 4
    for (const a of attrs) {
      const row = [a.attrType, a.name, a.key].filter(Boolean).join(' ')
      maxUnits = Math.max(maxUnits, measureVisualUnits(row) + 2)
    }
    const w = Math.min(280, Math.max(150, Math.ceil(maxUnits * 7.2 + 24)))
    const h = 34 + Math.max(1, attrs.length) * 20 + 10
    boxDims.set(name, { w, h })
  }

  const layers = new Map<number, string[]>()
  for (const id of entityOrder) {
    const l = layerById.get(id) ?? 0
    const bucket = layers.get(l) ?? []
    bucket.push(id)
    layers.set(l, bucket)
  }

  const padX = 32
  const headerH = 42
  const gapX = 72
  const gapY = 44
  const coords = new Map<
    string,
    { x: number; y: number; w: number; h: number; cx: number; cy: number }
  >()

  let curX = padX
  let maxY = headerH + 140
  for (let l = 0; l <= maxLayer; l += 1) {
    const bucket = layers.get(l) ?? []
    const colW = bucket.reduce((acc, id) => Math.max(acc, boxDims.get(id)?.w ?? 160), 160)
    let curY = headerH
    for (const id of bucket) {
      const dim = boxDims.get(id) ?? { w: 160, h: 64 }
      const x = curX + (colW - dim.w) / 2
      coords.set(id, { x, y: curY, w: dim.w, h: dim.h, cx: x + dim.w / 2, cy: curY + dim.h / 2 })
      curY += dim.h + gapY
    }
    maxY = Math.max(maxY, curY)
    curX += colW + gapX
  }

  const width = Math.max(400, Math.ceil(curX - gapX + padX))
  const height = Math.max(180, Math.ceil(maxY))

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padX}" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">erDiagram</text>`
  ]

  // Relationships
  for (const rel of rels) {
    const a = coords.get(rel.from)
    const b = coords.get(rel.to)
    if (!a || !b) continue
    const dx = b.cx - a.cx
    const dy = b.cy - a.cy
    const x1 = Math.abs(dx) >= Math.abs(dy) ? (dx >= 0 ? a.x + a.w : a.x) : a.cx
    const y1 = Math.abs(dx) >= Math.abs(dy) ? a.cy : dy >= 0 ? a.y + a.h : a.y
    const x2 = Math.abs(dx) >= Math.abs(dy) ? (dx >= 0 ? b.x : b.x + b.w) : b.cx
    const y2 = Math.abs(dx) >= Math.abs(dy) ? b.cy : dy >= 0 ? b.y : b.y + b.h
    const mx = (x1 + x2) / 2
    const my = (y1 + y2) / 2
    const dash = rel.dashed ? ' stroke-dasharray="5 3"' : ''
    parts.push(
      `<path data-er-from="${escapeXml(rel.from)}" data-er-to="${escapeXml(rel.to)}" d="M ${fmtCoord(x1)} ${fmtCoord(y1)} C ${fmtCoord(mx)} ${fmtCoord(y1)}, ${fmtCoord(mx)} ${fmtCoord(y2)}, ${fmtCoord(x2)} ${fmtCoord(y2)}" fill="none" stroke="${muted}" stroke-width="1.4"${dash} />`
    )
    const lx1 = x1 + (x2 - x1) * 0.14
    const ly1 = y1 + (y2 - y1) * 0.14 - 6
    const lx2 = x2 + (x1 - x2) * 0.14
    const ly2 = y2 + (y1 - y2) * 0.14 - 6
    parts.push(
      `<text x="${fmtCoord(lx1)}" y="${fmtCoord(ly1)}" text-anchor="middle" font-family="sans-serif" font-size="9.5" font-weight="600" fill="${accent}">${escapeXml(rel.leftCard)}</text>`,
      `<text x="${fmtCoord(lx2)}" y="${fmtCoord(ly2)}" text-anchor="middle" font-family="sans-serif" font-size="9.5" font-weight="600" fill="${accent}">${escapeXml(rel.rightCard)}</text>`
    )
    if (rel.label) {
      const lw = Math.max(36, Math.ceil(measureVisualUnits(rel.label) * 6.5 + 14))
      parts.push(
        `<rect x="${fmtCoord(mx - lw / 2)}" y="${fmtCoord(my - 10)}" width="${lw}" height="18" rx="4" fill="${bg}" stroke="${stroke}" stroke-width="0.8" />`,
        `<text x="${fmtCoord(mx)}" y="${fmtCoord(my + 3)}" text-anchor="middle" font-family="sans-serif" font-size="10" fill="${muted}">${escapeXml(rel.label)}</text>`
      )
    }
  }

  // Entity cards
  for (const name of entityOrder) {
    const box = coords.get(name)
    if (!box) continue
    const attrs = entities.get(name) ?? []
    parts.push(
      `<g data-er-entity="${escapeXml(name)}"><title>${escapeXml(name)}</title>`,
      `<rect x="${fmtCoord(box.x)}" y="${fmtCoord(box.y)}" width="${box.w}" height="${box.h}" rx="8" fill="${cardBg}" stroke="${accent}" stroke-width="1.3" />`,
      `<rect x="${fmtCoord(box.x)}" y="${fmtCoord(box.y)}" width="${box.w}" height="30" rx="8" fill="${headerBg}" />`,
      `<line x1="${fmtCoord(box.x)}" y1="${fmtCoord(box.y + 30)}" x2="${fmtCoord(box.x + box.w)}" y2="${fmtCoord(box.y + 30)}" stroke="${stroke}" stroke-width="1" />`,
      `<text x="${fmtCoord(box.cx)}" y="${fmtCoord(box.y + 19)}" text-anchor="middle" font-family="sans-serif" font-size="12" font-weight="700" fill="${fg}">${escapeXml(name)}</text>`
    )
    if (attrs.length === 0) {
      parts.push(
        `<text x="${fmtCoord(box.x + 10)}" y="${fmtCoord(box.y + 48)}" font-family="sans-serif" font-size="10.5" fill="${muted}">(entity)</text>`
      )
    } else {
      attrs.forEach((a, idx) => {
        const ry = box.y + 48 + idx * 20
        const left = [a.attrType, a.name].filter(Boolean).join(' ')
        parts.push(
          `<text x="${fmtCoord(box.x + 10)}" y="${fmtCoord(ry)}" font-family="monospace,sans-serif" font-size="10.5" fill="${fg}">${escapeXml(left)}</text>`
        )
        if (a.key) {
          parts.push(
            `<text x="${fmtCoord(box.x + box.w - 10)}" y="${fmtCoord(ry)}" text-anchor="end" font-family="sans-serif" font-size="9.5" font-weight="700" fill="${accent}">${escapeXml(a.key)}</text>`
          )
        }
      })
    }
    parts.push('</g>')
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: entityOrder.length,
    edgeCount: rels.length,
    supported: true
  }
}

function renderPieChartSvg(code: string, dark: boolean): MermaidRenderResult {
  const lines = code
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/%%.*$/, '').trim())
    .filter(Boolean)

  const header = lines[0] ?? 'pie'
  const showData = /\bshowData\b/i.test(header)
  let title = header
    .replace(/^pie\b/i, '')
    .replace(/\bshowData\b/i, '')
    .replace(/^\s*title\s+/i, '')
    .trim()
  const slices: Array<{ label: string; value: number }> = []

  for (const line of lines.slice(1)) {
    const titleMatch = line.match(/^title\s+(.+)$/i)
    if (titleMatch) {
      title = stripWrappingQuotes(titleMatch[1])
      continue
    }
    const sliceMatch = line.match(/^"([^"]+)"\s*:\s*(-?\d+(?:\.\d+)?)$/)
    if (sliceMatch) {
      const val = Number(sliceMatch[2])
      if (Number.isFinite(val) && val > 0) {
        slices.push({ label: sliceMatch[1].trim(), value: val })
      }
    }
  }

  if (slices.length === 0) {
    return buildUnsupportedResult('pie', dark, 'No pie chart slices could be parsed.')
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const palette = dark
    ? ['#38bdf8', '#a78bfa', '#34d399', '#fbbf24', '#fb7185', '#f97316', '#2dd4bf', '#818cf8']
    : ['#2563eb', '#7c3aed', '#059669', '#d97706', '#e11d48', '#ea580c', '#0d9488', '#4f46e5']

  const total = slices.reduce((sum, s) => sum + s.value, 0)
  const radius = 92
  const cx = 136
  const cy = 148
  const legendX = 264
  const maxLabelUnits = slices.reduce(
    (acc, s) => Math.max(acc, measureVisualUnits(s.label) + 10),
    16
  )
  const width = Math.max(460, Math.ceil(legendX + maxLabelUnits * 6.8 + 44))
  const height = Math.max(276, 62 + slices.length * 24 + 24)

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="24" y="28" font-family="sans-serif" font-size="13" font-weight="600" fill="${fg}">${escapeXml(title || 'Pie Chart')}</text>`
  ]

  let startAngle = -Math.PI / 2
  slices.forEach((slice, idx) => {
    const color = palette[idx % palette.length]
    const frac = slice.value / total
    const pct = `${(frac * 100).toFixed(1)}%`
    if (slices.length === 1) {
      parts.push(
        `<circle cx="${cx}" cy="${cy}" r="${radius}" fill="${color}" stroke="${bg}" stroke-width="2"><title>${escapeXml(slice.label)}: ${pct}</title></circle>`
      )
    } else {
      const endAngle = startAngle + frac * Math.PI * 2
      const x1 = cx + radius * Math.cos(startAngle)
      const y1 = cy + radius * Math.sin(startAngle)
      const x2 = cx + radius * Math.cos(endAngle)
      const y2 = cy + radius * Math.sin(endAngle)
      const largeArc = frac > 0.5 ? 1 : 0
      parts.push(
        `<path d="M ${cx} ${cy} L ${fmtCoord(x1)} ${fmtCoord(y1)} A ${radius} ${radius} 0 ${largeArc} 1 ${fmtCoord(x2)} ${fmtCoord(y2)} Z" fill="${color}" stroke="${bg}" stroke-width="1.8"><title>${escapeXml(slice.label)}: ${slice.value} (${pct})</title></path>`
      )
      if (frac >= 0.08) {
        const mid = (startAngle + endAngle) / 2
        const tx = cx + radius * 0.62 * Math.cos(mid)
        const ty = cy + radius * 0.62 * Math.sin(mid)
        parts.push(
          `<text x="${fmtCoord(tx)}" y="${fmtCoord(ty + 4)}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="600" fill="#ffffff">${escapeXml(pct)}</text>`
        )
      }
      startAngle = endAngle
    }

    const ly = 64 + idx * 24
    const suffix = showData ? `${slice.value} (${pct})` : pct
    parts.push(
      `<rect x="${legendX}" y="${ly - 10}" width="12" height="12" rx="3" fill="${color}" />`,
      `<text x="${legendX + 18}" y="${ly}" font-family="sans-serif" font-size="11.5" fill="${fg}">${escapeXml(slice.label)}</text>`,
      `<text x="${width - 20}" y="${ly}" text-anchor="end" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(suffix)}</text>`
    )
  })

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: slices.length,
    edgeCount: 0,
    supported: true
  }
}

function renderGanttSvg(code: string, dark: boolean): MermaidRenderResult {
  interface GanttTask {
    name: string
    section: string
    id?: string
    startDay: number
    durationDays: number
    status: 'normal' | 'done' | 'active' | 'crit' | 'milestone'
  }

  const lines = code
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/%%.*$/, '').trim())
    .filter(Boolean)

  let title = 'Gantt Chart'
  let currentSection = ''
  const tasks: GanttTask[] = []
  const taskEndById = new Map<string, number>()
  let baseDayMs: number | null = null
  let prevEndDay = 0
  let depCount = 0

  const parseDateToDay = (token: string): number | null => {
    const m = token.match(/^(\d{4})-(\d{1,2})-(\d{1,2})$/)
    if (!m) return null
    const ms = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]))
    if (!Number.isFinite(ms)) return null
    if (baseDayMs === null) baseDayMs = ms
    return (ms - baseDayMs) / 86_400_000
  }

  const parseDurationDays = (token: string): number | null => {
    const m = token.match(/^(\d+(?:\.\d+)?)\s*(d|w|h|m)$/i)
    if (!m) return null
    const val = Number(m[1])
    switch (m[2].toLowerCase()) {
      case 'w':
        return val * 7
      case 'h':
        return Math.max(0.25, val / 24)
      case 'm':
        return Math.max(0.1, val / 1440)
      default:
        return val
    }
  }

  for (const line of lines.slice(1)) {
    const titleMatch = line.match(/^title\s+(.+)$/i)
    if (titleMatch) {
      title = stripWrappingQuotes(titleMatch[1])
      continue
    }
    const secMatch = line.match(/^section\s+(.+)$/i)
    if (secMatch) {
      currentSection = stripWrappingQuotes(secMatch[1])
      continue
    }
    if (
      /^(dateFormat|axisFormat|excludes|includes|todayMarker|tickInterval|weekday)\b/i.test(line)
    ) {
      continue
    }
    const colonIdx = line.indexOf(':')
    if (colonIdx <= 0) continue
    const name = line.slice(0, colonIdx).trim()
    const metaTokens = line
      .slice(colonIdx + 1)
      .split(',')
      .map((t) => t.trim())
      .filter(Boolean)
    if (!name) continue

    let status: GanttTask['status'] = 'normal'
    let id: string | undefined
    let startDay: number | null = null
    let endDay: number | null = null
    let durationDays: number | null = null

    for (const tok of metaTokens) {
      const lower = tok.toLowerCase()
      if (lower === 'milestone') {
        status = 'milestone'
        continue
      }
      if (lower === 'crit') {
        status = 'crit'
        continue
      }
      if (lower === 'done' && status === 'normal') {
        status = 'done'
        continue
      }
      if (lower === 'active' && status === 'normal') {
        status = 'active'
        continue
      }
      const afterMatch = tok.match(/^after\s+([A-Za-z0-9_.-]+)$/i)
      if (afterMatch) {
        const refEnd = taskEndById.get(afterMatch[1])
        startDay = refEnd !== undefined ? refEnd : prevEndDay
        depCount += 1
        continue
      }
      const d = parseDateToDay(tok)
      if (d !== null) {
        if (startDay === null) startDay = d
        else endDay = d
        continue
      }
      const dur = parseDurationDays(tok)
      if (dur !== null) {
        durationDays = dur
        continue
      }
      if (!id && /^[A-Za-z0-9_.-]+$/.test(tok)) {
        id = tok
      }
    }

    const resolvedStart = startDay ?? prevEndDay
    const resolvedDur =
      status === 'milestone'
        ? 0.4
        : durationDays !== null
          ? Math.max(0.5, durationDays)
          : endDay !== null && endDay > resolvedStart
            ? endDay - resolvedStart
            : 3
    const resolvedEnd = resolvedStart + resolvedDur
    if (id) taskEndById.set(id, resolvedEnd)
    prevEndDay = resolvedEnd
    tasks.push({
      name,
      section: currentSection,
      id,
      startDay: resolvedStart,
      durationDays: resolvedDur,
      status
    })
  }

  if (tasks.length === 0) {
    return buildUnsupportedResult('gantt', dark, 'No Gantt tasks could be parsed.')
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const bandBg = dark ? '#27272a' : '#f4f4f5'

  const minDay = Math.min(...tasks.map((t) => t.startDay))
  const maxDay = Math.max(...tasks.map((t) => t.startDay + t.durationDays), minDay + 1)
  const span = Math.max(1, maxDay - minDay)

  const labelColW = Math.min(
    220,
    Math.max(130, Math.ceil(Math.max(...tasks.map((t) => measureVisualUnits(t.name))) * 6.8 + 24))
  )
  const chartW = 420
  const padRight = 24
  const headerH = 54
  const rowH = 30
  const width = labelColW + chartW + padRight
  const height = headerH + tasks.length * rowH + 24

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="20" y="26" font-family="sans-serif" font-size="13" font-weight="600" fill="${fg}">${escapeXml(title)}</text>`
  ]

  // Grid ticks
  const tickCount = 5
  for (let i = 0; i <= tickCount; i += 1) {
    const x = labelColW + (chartW * i) / tickCount
    const dayVal = Math.round(minDay + (span * i) / tickCount)
    const tickLabel =
      baseDayMs !== null
        ? new Date(baseDayMs + dayVal * 86_400_000).toISOString().slice(5, 10)
        : `D${dayVal}`
    parts.push(
      `<line x1="${fmtCoord(x)}" y1="${headerH - 8}" x2="${fmtCoord(x)}" y2="${height - 14}" stroke="${stroke}" stroke-width="0.8" stroke-dasharray="3 3" />`,
      `<text x="${fmtCoord(x)}" y="${headerH - 12}" text-anchor="middle" font-family="sans-serif" font-size="9.5" fill="${muted}">${escapeXml(tickLabel)}</text>`
    )
  }

  let prevSection = ''
  tasks.forEach((task, idx) => {
    const y = headerH + idx * rowH
    if (idx % 2 === 1) {
      parts.push(
        `<rect x="12" y="${y}" width="${width - 24}" height="${rowH}" fill="${bandBg}" fill-opacity="0.45" />`
      )
    }
    const labelText =
      task.section && task.section !== prevSection ? `${task.section}: ${task.name}` : task.name
    prevSection = task.section
    const wrapped = wrapLabelLines(labelText, Math.floor((labelColW - 24) / 6.8), 1)
    parts.push(
      `<text x="20" y="${y + 19}" font-family="sans-serif" font-size="11" fill="${fg}">${escapeXml(wrapped.lines[0] ?? task.name)}</text>`
    )
    const barX = labelColW + ((task.startDay - minDay) / span) * chartW
    const barW = Math.max(10, (task.durationDays / span) * chartW)
    const barFill =
      task.status === 'crit'
        ? '#dc2626'
        : task.status === 'done'
          ? '#16a34a'
          : task.status === 'active'
            ? '#2563eb'
            : '#3b82f6'
    if (task.status === 'milestone') {
      const cy = y + rowH / 2
      parts.push(
        `<polygon points="${fmtCoord(barX)},${cy - 7} ${fmtCoord(barX + 7)},${cy} ${fmtCoord(barX)},${cy + 7} ${fmtCoord(barX - 7)},${cy}" fill="#d97706"><title>${escapeXml(task.name)}</title></polygon>`
      )
    } else {
      parts.push(
        `<rect x="${fmtCoord(barX)}" y="${y + 6}" width="${fmtCoord(barW)}" height="18" rx="4" fill="${barFill}"><title>${escapeXml(task.name)}</title></rect>`
      )
    }
  })

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: tasks.length,
    edgeCount: depCount,
    supported: true
  }
}

function renderMindmapSvg(code: string, dark: boolean): MermaidRenderResult {
  interface MindNode {
    label: string
    indent: number
    depth: number
    children: MindNode[]
    x: number
    y: number
    w: number
    h: number
  }

  const rawLines = splitRawLinesPreservingIndent(code)
    .map((l) => l.replace(/%%.*$/, ''))
    .filter((l) => l.trim().length > 0)

  const stripMindmapShape = (raw: string): string => {
    let t = raw.trim().replace(/^root\b\s*/i, '')
    const wrappers: Array<[RegExp, number]> = [
      [/^\(\((.+)\)\)$/, 1],
      [/^\(\[(.+)\]\)$/, 1],
      [/^\{\{(.+)\}\}$/, 1],
      [/^\((.+)\)$/, 1],
      [/^\[(.+)\]$/, 1],
      [/^\)(.+)\($/, 1]
    ]
    for (const [re, group] of wrappers) {
      const m = t.match(re)
      if (m) {
        t = m[group].trim()
        break
      }
    }
    return stripWrappingQuotes(t)
  }

  const stack: MindNode[] = []
  let root: MindNode | null = null
  let nodeCount = 0

  for (const line of rawLines.slice(1)) {
    const trimmed = line.trim()
    if (!trimmed || trimmed.startsWith('::icon(') || trimmed.startsWith(':::')) continue
    const indent = line.replace(/\t/g, '  ').match(/^ */)?.[0].length ?? 0
    const label = stripMindmapShape(trimmed)
    if (!label) continue
    const node: MindNode = {
      label,
      indent,
      depth: 0,
      children: [],
      x: 0,
      y: 0,
      w: Math.min(220, Math.max(96, Math.ceil(measureVisualUnits(label) * 7.2 + 28))),
      h: 34
    }
    nodeCount += 1
    if (!root) {
      root = node
      stack.push(node)
      continue
    }
    while (stack.length > 1 && stack[stack.length - 1].indent >= indent) {
      stack.pop()
    }
    const parent = stack[stack.length - 1]
    node.depth = parent.depth + 1
    parent.children.push(node)
    stack.push(node)
  }

  if (!root) {
    return buildUnsupportedResult('mindmap', dark, 'No mindmap nodes could be parsed.')
  }

  const gapX = 48
  const gapY = 16
  let leafY = 48
  let maxX = 0
  let maxY = 140

  const layout = (node: MindNode, x: number): number => {
    node.x = x
    maxX = Math.max(maxX, x + node.w)
    if (node.children.length === 0) {
      node.y = leafY
      leafY += node.h + gapY
      maxY = Math.max(maxY, node.y + node.h)
      return node.y + node.h / 2
    }
    const childCenters = node.children.map((c) => layout(c, x + node.w + gapX))
    const midY = (childCenters[0] + childCenters[childCenters.length - 1]) / 2
    node.y = midY - node.h / 2
    maxY = Math.max(maxY, node.y + node.h)
    return midY
  }

  layout(root, 28)

  const width = Math.max(400, Math.ceil(maxX + 32))
  const height = Math.max(180, Math.ceil(maxY + 28))
  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const depthColors = dark
    ? ['#1d4ed8', '#0f766e', '#6d28d9', '#b45309', '#be123c']
    : ['#dbeafe', '#ccfbf1', '#ede9fe', '#fef3c7', '#ffe4e6']
  const depthStrokes = ['#2563eb', '#0d9488', '#7c3aed', '#d97706', '#e11d48']

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="24" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">mindmap</text>`
  ]

  const drawEdges = (node: MindNode) => {
    const x1 = node.x + node.w
    const y1 = node.y + node.h / 2
    for (const child of node.children) {
      const x2 = child.x
      const y2 = child.y + child.h / 2
      const mx = (x1 + x2) / 2
      const col = depthStrokes[child.depth % depthStrokes.length]
      parts.push(
        `<path d="M ${fmtCoord(x1)} ${fmtCoord(y1)} C ${fmtCoord(mx)} ${fmtCoord(y1)}, ${fmtCoord(mx)} ${fmtCoord(y2)}, ${fmtCoord(x2)} ${fmtCoord(y2)}" fill="none" stroke="${col}" stroke-width="1.6" stroke-opacity="0.75" />`
      )
      drawEdges(child)
    }
  }

  const drawNodes = (node: MindNode) => {
    const fill = depthColors[node.depth % depthColors.length]
    const border = depthStrokes[node.depth % depthStrokes.length]
    const textFill = node.depth === 0 && dark ? '#ffffff' : fg
    const rx = node.depth === 0 ? 17 : 8
    const wrapped = wrapLabelLines(node.label, Math.floor((node.w - 18) / 7), 1)
    parts.push(
      `<g data-mindmap-depth="${node.depth}"><title>${escapeXml(node.label)}</title>`,
      `<rect x="${fmtCoord(node.x)}" y="${fmtCoord(node.y)}" width="${node.w}" height="${node.h}" rx="${rx}" fill="${fill}" stroke="${border}" stroke-width="1.3" />`,
      `<text x="${fmtCoord(node.x + node.w / 2)}" y="${fmtCoord(node.y + node.h / 2 + 4)}" text-anchor="middle" font-family="sans-serif" font-size="11.5" font-weight="${node.depth === 0 ? '700' : '500'}" fill="${textFill}">${escapeXml(wrapped.lines[0] ?? node.label)}</text>`,
      '</g>'
    )
    for (const child of node.children) {
      drawNodes(child)
    }
  }

  drawEdges(root)
  drawNodes(root)
  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount,
    edgeCount: Math.max(0, nodeCount - 1),
    supported: true
  }
}

function renderGitGraphSvg(code: string, dark: boolean): MermaidRenderResult {
  interface GitCommit {
    idx: number
    id: string
    branch: string
    tag?: string
    parentIdx: number | null
    mergeParentIdx?: number | null
    kind: 'normal' | 'highlight' | 'reverse' | 'merge'
  }

  const lines = code
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/%%.*$/, '').trim())
    .filter(Boolean)

  const branchOrder: string[] = ['main']
  const branchHead = new Map<string, number | null>([['main', null]])
  let activeBranch = 'main'
  const commits: GitCommit[] = []

  const extractProp = (line: string, key: string): string | undefined => {
    const m = line.match(new RegExp(`\\b${key}\\s*:\\s*"([^"]+)"`, 'i'))
    return m?.[1]?.trim()
  }

  for (const line of lines.slice(1)) {
    const branchMatch = line.match(/^branch\s+([A-Za-z0-9_./-]+|"[^"]+")/i)
    if (branchMatch) {
      const b = stripWrappingQuotes(branchMatch[1])
      if (!branchHead.has(b)) {
        branchOrder.push(b)
        branchHead.set(b, branchHead.get(activeBranch) ?? null)
      }
      activeBranch = b
      continue
    }
    const coMatch = line.match(/^(?:checkout|switch)\s+([A-Za-z0-9_./-]+|"[^"]+")/i)
    if (coMatch) {
      const b = stripWrappingQuotes(coMatch[1])
      if (!branchHead.has(b)) {
        branchOrder.push(b)
        branchHead.set(b, null)
      }
      activeBranch = b
      continue
    }
    const mergeMatch = line.match(/^merge\s+([A-Za-z0-9_./-]+|"[^"]+")/i)
    if (mergeMatch) {
      const src = stripWrappingQuotes(mergeMatch[1])
      const idx = commits.length
      const id = extractProp(line, 'id') ?? `m${idx + 1}`
      const tag = extractProp(line, 'tag')
      commits.push({
        idx,
        id,
        branch: activeBranch,
        tag,
        parentIdx: branchHead.get(activeBranch) ?? null,
        mergeParentIdx: branchHead.get(src) ?? null,
        kind: 'merge'
      })
      branchHead.set(activeBranch, idx)
      continue
    }
    if (/^(?:commit|cherry-pick)\b/i.test(line)) {
      const idx = commits.length
      const id = extractProp(line, 'id') ?? `c${idx + 1}`
      const tag = extractProp(line, 'tag')
      const typeMatch = line.match(/\btype\s*:\s*(NORMAL|REVERSE|HIGHLIGHT)/i)
      const kind =
        typeMatch?.[1]?.toUpperCase() === 'HIGHLIGHT'
          ? 'highlight'
          : typeMatch?.[1]?.toUpperCase() === 'REVERSE'
            ? 'reverse'
            : 'normal'
      commits.push({
        idx,
        id,
        branch: activeBranch,
        tag,
        parentIdx: branchHead.get(activeBranch) ?? null,
        kind
      })
      branchHead.set(activeBranch, idx)
    }
  }

  if (commits.length === 0) {
    return buildUnsupportedResult('gitGraph', dark, 'No gitGraph commits could be parsed.')
  }

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const branchPalette = dark
    ? ['#38bdf8', '#34d399', '#a78bfa', '#fbbf24', '#fb7185']
    : ['#2563eb', '#059669', '#7c3aed', '#d97706', '#e11d48']

  const leftPad = 112
  const stepX = 64
  const laneH = 54
  const topPad = 56
  const width = Math.max(400, leftPad + commits.length * stepX + 48)
  const height = Math.max(170, topPad + branchOrder.length * laneH + 28)

  const branchY = new Map<string, number>()
  const branchColor = new Map<string, string>()
  branchOrder.forEach((b, i) => {
    branchY.set(b, topPad + i * laneH)
    branchColor.set(b, branchPalette[i % branchPalette.length])
  })

  const posOf = (c: GitCommit) => ({
    x: leftPad + c.idx * stepX + 20,
    y: branchY.get(c.branch) ?? topPad
  })

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="20" y="25" font-family="sans-serif" font-size="11" font-weight="600" fill="${muted}">gitGraph</text>`
  ]

  // Branch lanes and labels
  for (const b of branchOrder) {
    const y = branchY.get(b) ?? topPad
    const col = branchColor.get(b) ?? '#2563eb'
    parts.push(
      `<line x1="${leftPad}" y1="${y}" x2="${width - 24}" y2="${y}" stroke="${col}" stroke-opacity="0.22" stroke-width="2" stroke-dasharray="4 4" />`,
      `<rect x="14" y="${y - 11}" width="84" height="22" rx="6" fill="${col}" fill-opacity="0.16" stroke="${col}" stroke-width="1" />`,
      `<text x="56" y="${y + 4}" text-anchor="middle" font-family="sans-serif" font-size="10.5" font-weight="600" fill="${fg}">${escapeXml(b.slice(0, 12))}</text>`
    )
  }

  // Edges between commits
  let edgeCount = 0
  for (const c of commits) {
    const p = posOf(c)
    const col = branchColor.get(c.branch) ?? '#2563eb'
    if (c.parentIdx !== null && commits[c.parentIdx]) {
      const prev = posOf(commits[c.parentIdx])
      const mx = (prev.x + p.x) / 2
      parts.push(
        `<path d="M ${prev.x} ${prev.y} C ${mx} ${prev.y}, ${mx} ${p.y}, ${p.x} ${p.y}" fill="none" stroke="${col}" stroke-width="2.2" />`
      )
      edgeCount += 1
    }
    if (c.mergeParentIdx !== null && c.mergeParentIdx !== undefined && commits[c.mergeParentIdx]) {
      const mp = posOf(commits[c.mergeParentIdx])
      const mCol = branchColor.get(commits[c.mergeParentIdx].branch) ?? col
      const mx = (mp.x + p.x) / 2
      parts.push(
        `<path d="M ${mp.x} ${mp.y} C ${mx} ${mp.y}, ${mx} ${p.y}, ${p.x} ${p.y}" fill="none" stroke="${mCol}" stroke-width="2" stroke-dasharray="5 3" />`
      )
      edgeCount += 1
    }
  }

  // Commit nodes
  for (const c of commits) {
    const p = posOf(c)
    const col = branchColor.get(c.branch) ?? '#2563eb'
    if (c.kind === 'highlight') {
      parts.push(
        `<rect x="${p.x - 8}" y="${p.y - 8}" width="16" height="16" rx="3" fill="${col}" stroke="${bg}" stroke-width="2"><title>${escapeXml(c.id)}</title></rect>`
      )
    } else if (c.kind === 'merge') {
      parts.push(
        `<circle cx="${p.x}" cy="${p.y}" r="9" fill="${bg}" stroke="${col}" stroke-width="2.4"><title>${escapeXml(c.id)}</title></circle>`,
        `<circle cx="${p.x}" cy="${p.y}" r="4.5" fill="${col}" />`
      )
    } else {
      parts.push(
        `<circle cx="${p.x}" cy="${p.y}" r="8" fill="${col}" stroke="${bg}" stroke-width="2"><title>${escapeXml(c.id)}</title></circle>`
      )
    }
    parts.push(
      `<text x="${p.x}" y="${p.y + 22}" text-anchor="middle" font-family="monospace,sans-serif" font-size="9.5" fill="${muted}">${escapeXml(c.id.slice(0, 10))}</text>`
    )
    if (c.tag) {
      const tw = Math.max(32, Math.ceil(measureVisualUnits(c.tag) * 6.2 + 12))
      parts.push(
        `<rect x="${fmtCoord(p.x - tw / 2)}" y="${p.y - 28}" width="${tw}" height="16" rx="4" fill="${bg}" stroke="${col}" stroke-width="1" />`,
        `<text x="${p.x}" y="${p.y - 17}" text-anchor="middle" font-family="sans-serif" font-size="9" font-weight="600" fill="${col}">${escapeXml(c.tag)}</text>`
      )
    }
  }

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: commits.length,
    edgeCount,
    supported: true
  }
}

function renderXyChartSvg(code: string, dark: boolean): MermaidRenderResult {
  const lines = code
    .replace(/\r\n?/g, '\n')
    .split('\n')
    .map((l) => l.replace(/%%.*$/, '').trim())
    .filter(Boolean)

  let title = 'XY Chart'
  let xLabels: string[] = []
  let yTitle = ''
  let yMinOverride: number | null = null
  let yMaxOverride: number | null = null
  const bars: number[][] = []
  const lineSeries: number[][] = []

  const parseNumberArray = (raw: string): number[] =>
    raw
      .split(',')
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isFinite(n))

  for (const line of lines.slice(1)) {
    const titleMatch = line.match(/^title\s+(.+)$/i)
    if (titleMatch) {
      title = stripWrappingQuotes(titleMatch[1])
      continue
    }
    const xCatMatch = line.match(/^x-axis\b.*?\[([^\]]+)\]/i)
    if (xCatMatch) {
      xLabels = xCatMatch[1]
        .split(',')
        .map((s) => stripWrappingQuotes(s.trim()))
        .filter(Boolean)
      continue
    }
    const yMatch = line.match(
      /^y-axis\s+(?:"([^"]+)"\s*)?(?:(-?\d+(?:\.\d+)?)\s*-->\s*(-?\d+(?:\.\d+)?))?/i
    )
    if (yMatch) {
      if (yMatch[1]) yTitle = yMatch[1].trim()
      if (yMatch[2] !== undefined && yMatch[3] !== undefined) {
        yMinOverride = Number(yMatch[2])
        yMaxOverride = Number(yMatch[3])
      }
      continue
    }
    const barMatch = line.match(/^bar\s*\[([^\]]+)\]/i)
    if (barMatch) {
      const nums = parseNumberArray(barMatch[1])
      if (nums.length > 0) bars.push(nums)
      continue
    }
    const lineMatch = line.match(/^line\s*\[([^\]]+)\]/i)
    if (lineMatch) {
      const nums = parseNumberArray(lineMatch[1])
      if (nums.length > 0) lineSeries.push(nums)
    }
  }

  const allNums = [...bars.flat(), ...lineSeries.flat()]
  if (allNums.length === 0) {
    return buildUnsupportedResult('xychart-beta', dark, 'No chart data series could be parsed.')
  }

  const pointCount = Math.max(
    xLabels.length,
    ...bars.map((b) => b.length),
    ...lineSeries.map((l) => l.length)
  )
  if (xLabels.length < pointCount) {
    for (let i = xLabels.length; i < pointCount; i += 1) {
      xLabels.push(String(i + 1))
    }
  }

  const dataMin = Math.min(0, ...allNums)
  const dataMax = Math.max(...allNums)
  const yMin = yMinOverride !== null && Number.isFinite(yMinOverride) ? yMinOverride : dataMin
  const yMax =
    yMaxOverride !== null && Number.isFinite(yMaxOverride) && yMaxOverride > yMin
      ? yMaxOverride
      : Math.max(yMin + 1, dataMax * 1.1)
  const ySpan = Math.max(1e-6, yMax - yMin)

  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const barPalette = dark ? ['#38bdf8', '#a78bfa', '#34d399'] : ['#2563eb', '#7c3aed', '#059669']
  const linePalette = dark ? ['#fbbf24', '#fb7185', '#2dd4bf'] : ['#d97706', '#e11d48', '#0d9488']

  const padLeft = 64
  const padRight = 28
  const padTop = 48
  const padBottom = 46
  const plotW = Math.max(360, pointCount * 56)
  const plotH = 210
  const width = padLeft + plotW + padRight
  const height = padTop + plotH + padBottom

  const yToPx = (v: number) => padTop + plotH - ((v - yMin) / ySpan) * plotH
  const slotW = plotW / Math.max(1, pointCount)
  const xCenter = (i: number) => padLeft + slotW * (i + 0.5)

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="${padLeft}" y="26" font-family="sans-serif" font-size="13" font-weight="600" fill="${fg}">${escapeXml(title)}</text>`
  ]

  // Horizontal grid + Y ticks
  for (let i = 0; i <= 4; i += 1) {
    const val = yMin + (ySpan * i) / 4
    const py = yToPx(val)
    parts.push(
      `<line x1="${padLeft}" y1="${fmtCoord(py)}" x2="${padLeft + plotW}" y2="${fmtCoord(py)}" stroke="${stroke}" stroke-width="0.8" stroke-dasharray="3 3" />`,
      `<text x="${padLeft - 8}" y="${fmtCoord(py + 3.5)}" text-anchor="end" font-family="sans-serif" font-size="10" fill="${muted}">${escapeXml(Number(val.toFixed(1)).toString())}</text>`
    )
  }

  // Axes
  parts.push(
    `<line x1="${padLeft}" y1="${padTop}" x2="${padLeft}" y2="${padTop + plotH}" stroke="${muted}" stroke-width="1.2" />`,
    `<line x1="${padLeft}" y1="${padTop + plotH}" x2="${padLeft + plotW}" y2="${padTop + plotH}" stroke="${muted}" stroke-width="1.2" />`
  )
  if (yTitle) {
    parts.push(
      `<text x="16" y="${padTop + plotH / 2}" transform="rotate(-90 16 ${padTop + plotH / 2})" text-anchor="middle" font-family="sans-serif" font-size="10.5" fill="${muted}">${escapeXml(yTitle)}</text>`
    )
  }

  // Bars
  if (bars.length > 0) {
    const groupW = slotW * 0.68
    const singleBarW = Math.max(8, groupW / bars.length - 3)
    const zeroY = yToPx(Math.max(yMin, Math.min(yMax, 0)))
    bars.forEach((series, sIdx) => {
      const fill = barPalette[sIdx % barPalette.length]
      series.forEach((val, idx) => {
        const bx = xCenter(idx) - groupW / 2 + sIdx * (groupW / bars.length)
        const vy = yToPx(val)
        const top = Math.min(vy, zeroY)
        const h = Math.max(2, Math.abs(zeroY - vy))
        parts.push(
          `<rect x="${fmtCoord(bx)}" y="${fmtCoord(top)}" width="${fmtCoord(singleBarW)}" height="${fmtCoord(h)}" rx="3" fill="${fill}" fill-opacity="0.88"><title>${escapeXml(xLabels[idx] ?? String(idx + 1))}: ${val}</title></rect>`
        )
      })
    })
  }

  // Lines
  let lineSegments = 0
  lineSeries.forEach((series, sIdx) => {
    const col = linePalette[sIdx % linePalette.length]
    const pts = series
      .map((val, idx) => `${fmtCoord(xCenter(idx))},${fmtCoord(yToPx(val))}`)
      .join(' ')
    if (series.length > 1) {
      parts.push(
        `<polyline points="${pts}" fill="none" stroke="${col}" stroke-width="2.2" stroke-linejoin="round" stroke-linecap="round" />`
      )
      lineSegments += series.length - 1
    }
    series.forEach((val, idx) => {
      parts.push(
        `<circle cx="${fmtCoord(xCenter(idx))}" cy="${fmtCoord(yToPx(val))}" r="4" fill="${col}" stroke="${bg}" stroke-width="1.5"><title>${escapeXml(xLabels[idx] ?? String(idx + 1))}: ${val}</title></circle>`
      )
    })
  })

  // X-axis labels
  xLabels.forEach((lbl, idx) => {
    parts.push(
      `<text x="${fmtCoord(xCenter(idx))}" y="${padTop + plotH + 18}" text-anchor="middle" font-family="sans-serif" font-size="10.5" fill="${muted}">${escapeXml(lbl.slice(0, 12))}</text>`
    )
  })

  parts.push('</svg>')
  const svgMarkup = parts.join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: allNums.length,
    edgeCount: lineSegments,
    supported: true
  }
}

function buildUnsupportedResult(
  titleText: string,
  dark: boolean,
  notice: string
): MermaidRenderResult {
  const width = 460
  const height = 110
  const fg = dark ? '#e4e4e7' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const stroke = dark ? '#3f3f46' : '#d4d4d8'
  const bg = dark ? '#18181b' : '#ffffff'
  const svgMarkup = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    `<rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="10" fill="${bg}" stroke="${stroke}" />`,
    `<text x="20" y="34" font-family="sans-serif" font-size="12" font-weight="600" fill="${fg}">${escapeXml(titleText.slice(0, 48))}</text>`,
    `<text x="20" y="64" font-family="sans-serif" font-size="11" fill="${muted}">${escapeXml(notice)}</text>`,
    '</svg>'
  ].join('')
  return {
    dataUri: `data:image/svg+xml;utf8,${encodeURIComponent(svgMarkup)}`,
    width,
    height,
    nodeCount: 0,
    edgeCount: 0,
    supported: false,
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
    const seqRes = renderSequenceSvg(code, dark)
    cacheResult(key, seqRes)
    return seqRes
  }

  if (lowerHeader.startsWith('classdiagram')) {
    const classRes = renderClassDiagramSvg(code, dark)
    cacheResult(key, classRes)
    return classRes
  }

  if (lowerHeader.startsWith('statediagram')) {
    const stateRes = renderStateDiagramSvg(code, dark)
    cacheResult(key, stateRes)
    return stateRes
  }

  if (lowerHeader.startsWith('erdiagram')) {
    const erRes = renderErDiagramSvg(code, dark)
    cacheResult(key, erRes)
    return erRes
  }

  if (lowerHeader.startsWith('pie')) {
    const pieRes = renderPieChartSvg(code, dark)
    cacheResult(key, pieRes)
    return pieRes
  }

  if (lowerHeader.startsWith('gantt')) {
    const ganttRes = renderGanttSvg(code, dark)
    cacheResult(key, ganttRes)
    return ganttRes
  }

  if (lowerHeader.startsWith('mindmap')) {
    const mindRes = renderMindmapSvg(code, dark)
    cacheResult(key, mindRes)
    return mindRes
  }

  if (lowerHeader.startsWith('gitgraph')) {
    const gitRes = renderGitGraphSvg(code, dark)
    cacheResult(key, gitRes)
    return gitRes
  }

  if (lowerHeader.startsWith('xychart')) {
    const xyRes = renderXyChartSvg(code, dark)
    cacheResult(key, xyRes)
    return xyRes
  }

  const supportedHeader = lowerHeader.startsWith('flowchart') || lowerHeader.startsWith('graph')

  const isHorizontal = /\b(LR|RL)\b/i.test(header)
  const isReversed = /\b(RL|BT)\b/i.test(header)

  const nodeMap = new Map<string, ParsedNode>()
  const nodeOrder: string[] = []
  const edges: ParsedEdge[] = []
  const subgraphs: ParsedSubgraph[] = []
  const subgraphStack: ParsedSubgraph[] = []
  const nodeSubgraphPath = new Map<string, string[]>()
  const classDefs = new Map<string, SafeNodeStyle>()
  const nodeClasses = new Map<string, string[]>()
  const inlineStyles = new Map<string, SafeNodeStyle>()

  const addNodeClass = (nodeId: string, clsName: string) => {
    const list = nodeClasses.get(nodeId) ?? []
    if (!list.includes(clsName)) {
      list.push(clsName)
      nodeClasses.set(nodeId, list)
    }
  }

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
    if (parsed.className) {
      addNodeClass(parsed.id, parsed.className)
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

    const styleMatch = line.match(/^style\s+([A-Za-z0-9_.,-]+)\s+(.+)$/i)
    if (styleMatch) {
      const parsedStyle = parseSafeNodeStyle(styleMatch[2])
      for (const targetId of styleMatch[1].split(',').map((id) => id.trim())) {
        if (!targetId) continue
        inlineStyles.set(targetId, { ...inlineStyles.get(targetId), ...parsedStyle })
      }
      continue
    }

    const classDefMatch = line.match(/^classDef\s+([A-Za-z0-9_-]+)\s+(.+)$/i)
    if (classDefMatch) {
      const clsName = classDefMatch[1].trim()
      const parsedStyle = parseSafeNodeStyle(classDefMatch[2])
      classDefs.set(clsName, { ...classDefs.get(clsName), ...parsedStyle })
      continue
    }

    const classAssignMatch = line.match(/^class\s+([A-Za-z0-9_.,\s-]+?)\s+([A-Za-z0-9_-]+)$/i)
    if (classAssignMatch) {
      const clsName = classAssignMatch[2].trim()
      for (const targetId of classAssignMatch[1].split(',').map((id) => id.trim())) {
        if (targetId) addNodeClass(targetId, clsName)
      }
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
          edges.push({
            from: fromId,
            to: toId,
            label: pair.label,
            dashed: pair.dashed,
            lineStyle: pair.lineStyle,
            startArrow: pair.startArrow,
            endArrow: pair.endArrow
          })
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

  // Compute routed edges (including parallel edge fanning and outside-gutter routing for back-edges
  // and occluded skip edges) before emitting <svg> so width/height expand cleanly without clipping.
  const buildNodeRectsAndBounds = () => {
    const rects = new Map<string, NodeRect>()
    for (const [id, pos] of coords.entries()) {
      rects.set(id, { x: pos.x, y: pos.y, w: boxWidth, h: boxHeight, cx: pos.cx, cy: pos.cy })
    }
    let bMaxX = 0
    let bMaxY = 0
    for (const box of subgraphBoxes.values()) {
      bMaxX = Math.max(bMaxX, box.x + box.w)
      bMaxY = Math.max(bMaxY, box.y + box.h)
    }
    return { rects, bMaxX, bMaxY }
  }

  let { rects: nodeRects, bMaxX: sgMaxX, bMaxY: sgMaxY } = buildNodeRectsAndBounds()
  let routed = computeRoutedGraphEdges({
    nodes: nodeRects,
    edges,
    wrappedEdgeLabels,
    layerById,
    isHorizontal,
    gapPrimary,
    extraBounds: { maxX: sgMaxX, maxY: sgMaxY }
  })
  const routeShiftX = routed.minX < 20 ? Math.ceil(24 - routed.minX) : 0
  const routeShiftY = routed.minY < 38 ? Math.ceil(40 - routed.minY) : 0
  if (routeShiftX > 0 || routeShiftY > 0) {
    for (const pos of coords.values()) {
      pos.x += routeShiftX
      pos.y += routeShiftY
      pos.cx += routeShiftX
      pos.cy += routeShiftY
    }
    for (const box of subgraphBoxes.values()) {
      box.x += routeShiftX
      box.y += routeShiftY
    }
    ;({ rects: nodeRects, bMaxX: sgMaxX, bMaxY: sgMaxY } = buildNodeRectsAndBounds())
    routed = computeRoutedGraphEdges({
      nodes: nodeRects,
      edges,
      wrappedEdgeLabels,
      layerById,
      isHorizontal,
      gapPrimary,
      extraBounds: { maxX: sgMaxX, maxY: sgMaxY }
    })
  }
  width = Math.max(width, Math.ceil(routed.maxX + padX))
  height = Math.max(height, Math.ceil(routed.maxY + padBottom))

  const parts: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">`,
    '<defs>',
    `<marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><path d="M 0 1 L 10 5 L 0 9 z" fill="${muted}" /></marker>`,
    `<marker id="arr-start" viewBox="0 0 10 10" refX="1" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><path d="M 10 1 L 0 5 L 10 9 z" fill="${muted}" /></marker>`,
    `<marker id="flow-circle-end" viewBox="0 0 10 10" refX="8.5" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><circle cx="5" cy="5" r="3.2" fill="${bg}" stroke="${muted}" stroke-width="1.5" /></marker>`,
    `<marker id="flow-circle-start" viewBox="0 0 10 10" refX="1.5" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><circle cx="5" cy="5" r="3.2" fill="${bg}" stroke="${muted}" stroke-width="1.5" /></marker>`,
    `<marker id="flow-cross-end" viewBox="0 0 10 10" refX="8.5" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><path d="M 2 2 L 8 8 M 8 2 L 2 8" fill="none" stroke="${muted}" stroke-width="1.6" stroke-linecap="round" /></marker>`,
    `<marker id="flow-cross-start" viewBox="0 0 10 10" refX="1.5" refY="5" markerUnits="userSpaceOnUse" markerWidth="9" markerHeight="9" orient="auto"><path d="M 2 2 L 8 8 M 8 2 L 2 8" fill="none" stroke="${muted}" stroke-width="1.6" stroke-linecap="round" /></marker>`,
    '</defs>',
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
  for (const re of routed.edges) {
    const edge = edges[re.edgeIndex]
    const strokeWidth = edge.lineStyle === 'thick' ? '2.6' : '1.4'
    const dashAttr = edge.lineStyle === 'dashed' ? ' stroke-dasharray="5 3"' : ''
    const startMarker = flowMarkerRef(edge.startArrow, 'start')
    const endMarker = flowMarkerRef(edge.endArrow, 'end')
    const startMarkerAttr = startMarker ? ` marker-start="${startMarker}"` : ''
    const endMarkerAttr = endMarker ? ` marker-end="${endMarker}"` : ''
    parts.push(
      `<path data-edge-from="${escapeXml(re.from)}" data-edge-to="${escapeXml(re.to)}" data-edge-routed="${re.routed}" d="${re.d}" fill="none" stroke="${muted}" stroke-width="${strokeWidth}"${dashAttr} data-line-style="${edge.lineStyle}" data-arrow-start="${edge.startArrow}" data-arrow-end="${edge.endArrow}"${startMarkerAttr}${endMarkerAttr} />`
    )
    const wrappedEdge = wrappedEdgeLabels[re.edgeIndex]
    if (edge.label && wrappedEdge && re.labelPos) {
      parts.push(
        `<g data-edge-label-from="${escapeXml(re.from)}" data-edge-label-to="${escapeXml(re.to)}"><title>${escapeXml(edge.label)}</title>`,
        `<rect x="${fmtCoord(re.labelPos.x - re.labelPos.w / 2)}" y="${fmtCoord(re.labelPos.y - re.labelPos.h / 2)}" width="${re.labelPos.w}" height="${re.labelPos.h}" rx="4" fill="${bg}" stroke="${stroke}" stroke-width="0.8" />`,
        renderSvgTextElement({
          x: re.labelPos.x,
          cy: re.labelPos.y,
          lines: wrappedEdge.lines,
          fontSize: 10,
          fill: muted
        }),
        '</g>'
      )
    }
  }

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
    const resolvedStyle: SafeNodeStyle = {}
    const defaultClassStyle = classDefs.get('default')
    if (defaultClassStyle) Object.assign(resolvedStyle, defaultClassStyle)
    for (const clsName of nodeClasses.get(id) ?? []) {
      const clsStyle = classDefs.get(clsName)
      if (clsStyle) Object.assign(resolvedStyle, clsStyle)
    }
    const directStyle = inlineStyles.get(id)
    if (directStyle) Object.assign(resolvedStyle, directStyle)

    const nodeFill = resolvedStyle.fill ?? cardBg
    const nodeStroke = resolvedStyle.stroke ?? (resolvedStyle.fill ? muted : accent)
    const nodeStrokeWidth = resolvedStyle.strokeWidth ?? '1.4'
    const nodeDashAttr =
      resolvedStyle.strokeDasharray && resolvedStyle.strokeDasharray !== 'none'
        ? ` stroke-dasharray="${resolvedStyle.strokeDasharray}"`
        : ''
    const nodeTextFill =
      resolvedStyle.color ??
      (resolvedStyle.fill ? pickContrastingTextColor(resolvedStyle.fill, dark, fg) : fg)

    const rx = node.shape === 'round' ? 18 : node.shape === 'circle' ? 19 : 8
    parts.push(`<g data-node-id="${escapeXml(node.id)}"><title>${escapeXml(node.label)}</title>`)
    if (node.shape === 'diamond') {
      const pts = `${pos.cx},${pos.y} ${pos.x + boxWidth},${pos.cy} ${pos.cx},${pos.y + boxHeight} ${pos.x},${pos.cy}`
      parts.push(
        `<polygon points="${pts}" fill="${nodeFill}" stroke="${nodeStroke}" stroke-width="${nodeStrokeWidth}"${nodeDashAttr} />`
      )
    } else {
      parts.push(
        `<rect x="${pos.x}" y="${pos.y}" width="${boxWidth}" height="${boxHeight}" rx="${rx}" fill="${nodeFill}" stroke="${nodeStroke}" stroke-width="${nodeStrokeWidth}"${nodeDashAttr} />`
      )
    }
    parts.push(
      renderSvgTextElement({
        x: pos.cx,
        cy: pos.cy,
        lines: wrapped.lines,
        fontSize: 12,
        fill: nodeTextFill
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

export interface InteractiveMermaidLabels {
  preview?: string
  source?: string
  copy?: string
  exportPng?: string
  zoomIn?: string
  zoomOut?: string
  resetZoom?: string
}

export function decodeMermaidSvgMarkup(dataUri: string): string {
  const prefix = 'data:image/svg+xml;utf8,'
  if (!dataUri.startsWith(prefix)) return ''
  try {
    return decodeURIComponent(dataUri.slice(prefix.length))
  } catch {
    return ''
  }
}

export function buildInteractiveMermaidHtml(
  code: string,
  dark = false,
  labels?: InteractiveMermaidLabels
): string {
  const safeCode = escapeXml(code)
  const bg = dark ? '#09090b' : '#ffffff'
  const surface = dark ? '#18181b' : '#f4f4f5'
  const border = dark ? '#27272a' : '#e4e4e7'
  const fg = dark ? '#fafafa' : '#18181b'
  const muted = dark ? '#a1a1aa' : '#52525b'
  const rendered = renderMermaidDiagram(code, dark)
  const rawSvg = decodeMermaidSvgMarkup(rendered.dataUri)
  const ui = {
    preview: escapeXml(labels?.preview || 'Preview'),
    source: escapeXml(labels?.source || 'Source'),
    copy: escapeXml(labels?.copy || 'Copy'),
    exportPng: escapeXml(labels?.exportPng || 'Export'),
    zoomIn: escapeXml(labels?.zoomIn || 'Zoom in'),
    zoomOut: escapeXml(labels?.zoomOut || 'Zoom out'),
    resetZoom: escapeXml(labels?.resetZoom || 'Reset zoom')
  }
  const initialMode = rendered.supported ? 'preview' : 'source'
  const jsonCode = JSON.stringify(code).replace(/</g, '\\u003c')
  const jsonSvg = JSON.stringify(rawSvg).replace(/</g, '\\u003c')

  return [
    '<!doctype html><html><head><meta charset="utf-8">',
    `<style>`,
    `*{box-sizing:border-box}html,body{margin:0;padding:0;width:100%;height:100%;background:${bg};color:${fg};font-family:system-ui,-apple-system,sans-serif;display:flex;flex-direction:column;overflow:hidden}`,
    `.bar{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:8px 12px;border-bottom:1px solid ${border};background:${surface};flex-shrink:0}`,
    `.grp{display:flex;align-items:center;gap:6px}`,
    `button{appearance:none;border:1px solid ${border};background:${bg};color:${fg};border-radius:6px;padding:4px 10px;font-size:12px;cursor:pointer;line-height:1.4}`,
    `button:hover{opacity:0.86}button.active{background:#2563eb;border-color:#2563eb;color:#ffffff}`,
    `.zoom-readout{font-size:12px;color:${muted};min-width:44px;text-align:center;font-variant-numeric:tabular-nums}`,
    `.stage{flex:1;position:relative;overflow:hidden;cursor:grab;display:flex;align-items:center;justify-content:center}`,
    `.stage.dragging{cursor:grabbing}.viewport{transform-origin:center center;transition:transform 0.06s linear;padding:24px}`,
    `.viewport svg{display:block;max-width:none;height:auto}`,
    `.src{flex:1;margin:0;padding:16px;overflow:auto;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12.5px;line-height:1.55;white-space:pre;background:${bg};color:${fg}}`,
    `.hidden{display:none!important}`,
    `</style></head><body>`,
    `<div class="bar">`,
    `<div class="grp">`,
    `<button id="btn-preview" class="${initialMode === 'preview' ? 'active' : ''}">${ui.preview}</button>`,
    `<button id="btn-source" class="${initialMode === 'source' ? 'active' : ''}">${ui.source}</button>`,
    `</div>`,
    `<div class="grp" id="zoom-controls">`,
    `<button id="btn-out" title="${ui.zoomOut}">−</button>`,
    `<span class="zoom-readout" id="zoom-val">100%</span>`,
    `<button id="btn-in" title="${ui.zoomIn}">+</button>`,
    `<button id="btn-reset">${ui.resetZoom}</button>`,
    `</div>`,
    `<div class="grp">`,
    `<button id="btn-copy">${ui.copy}</button>`,
    `<button id="btn-export">${ui.exportPng} PNG</button>`,
    `</div>`,
    `</div>`,
    `<div id="stage" class="stage${initialMode === 'source' ? ' hidden' : ''}"><div id="viewport" class="viewport">${rawSvg}</div></div>`,
    `<pre id="src" class="src${initialMode === 'preview' ? ' hidden' : ''}"><code>${safeCode}</code></pre>`,
    `<script>(function(){`,
    `var rawCode=${jsonCode};var currentSvg=${jsonSvg};var mode=${JSON.stringify(initialMode)};`,
    `var scale=1,tx=0,ty=0,dragging=false,sx=0,sy=0;`,
    `var stage=document.getElementById('stage'),vp=document.getElementById('viewport'),src=document.getElementById('src');`,
    `var zVal=document.getElementById('zoom-val'),btnPre=document.getElementById('btn-preview'),btnSrc=document.getElementById('btn-source'),zCtrl=document.getElementById('zoom-controls');`,
    `function postHost(obj){try{if(window.nsh&&typeof window.nsh.postMessage==='function'){window.nsh.postMessage(JSON.stringify(obj));return true;}}catch(e){}return false;}`,
    `function applyTransform(){vp.style.transform='translate('+tx+'px,'+ty+'px) scale('+scale+')';zVal.textContent=Math.round(scale*100)+'%';}`,
    `function setMode(next){mode=next;btnPre.classList.toggle('active',next==='preview');btnSrc.classList.toggle('active',next==='source');stage.classList.toggle('hidden',next!=='preview');zCtrl.classList.toggle('hidden',next!=='preview');src.classList.toggle('hidden',next!=='source');}`,
    `btnPre.onclick=function(){setMode('preview');};btnSrc.onclick=function(){setMode('source');};`,
    `document.getElementById('btn-in').onclick=function(){scale=Math.min(4,+(scale+0.2).toFixed(2));applyTransform();};`,
    `document.getElementById('btn-out').onclick=function(){scale=Math.max(0.25,+(scale-0.2).toFixed(2));applyTransform();};`,
    `document.getElementById('btn-reset').onclick=function(){scale=1;tx=0;ty=0;applyTransform();};`,
    `stage.addEventListener('wheel',function(ev){ev.preventDefault();var delta=ev.deltaY<0?0.12:-0.12;scale=Math.max(0.25,Math.min(4,+(scale+delta).toFixed(2)));applyTransform();},{passive:false});`,
    `stage.addEventListener('mousedown',function(ev){dragging=true;sx=ev.clientX-tx;sy=ev.clientY-ty;stage.classList.add('dragging');});`,
    `window.addEventListener('mousemove',function(ev){if(!dragging)return;tx=ev.clientX-sx;ty=ev.clientY-sy;applyTransform();});`,
    `window.addEventListener('mouseup',function(){dragging=false;stage.classList.remove('dragging');});`,
    `document.getElementById('btn-copy').onclick=function(){var payload=mode==='source'?rawCode:(currentSvg||rawCode);if(!postHost({type:mode==='source'?'copy-text':'copy-svg',text:payload,svg:payload})){if(navigator.clipboard&&navigator.clipboard.writeText){navigator.clipboard.writeText(payload).catch(function(){});}}};`,
    `document.getElementById('btn-export').onclick=function(){var svgEl=vp.querySelector('svg');if(!svgEl)return;var xml=new XMLSerializer().serializeToString(svgEl);var w=Number(svgEl.getAttribute('width'))||${rendered.width};var h=Number(svgEl.getAttribute('height'))||${rendered.height};var img=new Image();img.onload=function(){try{var c=document.createElement('canvas');var dpr=2;c.width=Math.max(1,Math.round(w*dpr));c.height=Math.max(1,Math.round(h*dpr));var ctx=c.getContext('2d');if(!ctx)return;ctx.scale(dpr,dpr);ctx.fillStyle=${JSON.stringify(bg)};ctx.fillRect(0,0,w,h);ctx.drawImage(img,0,0,w,h);var url=c.toDataURL('image/png');if(!postHost({type:'export-png',dataUrl:url})){var a=document.createElement('a');a.href=url;a.download='mermaid-diagram.png';a.click();}}catch(e){}};img.src='data:image/svg+xml;charset=utf-8,'+encodeURIComponent(xml);};`,
    `applyTransform();`,
    `})();</script>`,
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
