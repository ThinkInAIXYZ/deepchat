/** Keys at any depth of a JSON text, or null when it is not valid JSON. */
function readJsonKeys(text: string): string[] | null {
  const keys: string[] = []
  try {
    JSON.parse(text, (key, value) => {
      keys.push(key)
      return value
    })
    return keys
  } catch {
    return null
  }
}

/** Index right after the container opened at `start`, or the end of the text if it never closes. */
export function findContainerEnd(text: string, start: number): number {
  const open = text[start]
  const close = open === '{' ? '}' : ']'
  let depth = 0
  let inString = false
  for (let index = start; index < text.length; index += 1) {
    const char = text[index]
    if (inString) {
      if (char === '\\') index += 1
      else if (char === '"') inString = false
    } else if (char === '"') {
      inString = true
    } else if (char === open) {
      depth += 1
    } else if (char === close) {
      depth -= 1
      if (depth === 0) return index + 1
    }
  }
  return text.length
}

/** Matches a whole decoded key that is one of `names`. */
function keyPattern(names: readonly string[]): RegExp {
  return new RegExp(`^\\s*(?:${names.join('|')})\\s*$`, 'i')
}

/**
 * Matches one of `names` written as a field in text that is not valid JSON: first in an object,
 * after a comma, before a colon, an arrow or a quote, before a single word that ends the field or
 * the line, or at the end of the text, where the value may be cut off. The same word in a longer
 * sentence does not match, quoted or not, unless the text opens like JSON with a quoted key. An
 * escape matches too because it could hide a name.
 */
function malformedFieldPattern(names: readonly string[]): RegExp {
  const name = `(?:${names.join('|')})`
  const before = `(?:[<;]|[{,]\\s*["'\`“”‘’]?)${name}(?!\\w)`
  const value = `\\W*[:：=>→⇒]|["'\`”’]?\\s*["'\`“‘](?!s\\b)\\w|["'\`”’]?\\s+\\w+\\s*(?:[},]|$)`
  const cutOff = `[\\s"'\`“”‘’]*(?![^])`
  const after = `(?<!\\w)${name}(?:${value}|${cutOff})`
  const inside = `^[{[]\\s*["'“‘]\\w[^]*?(?<!\\w)${name}(?!\\w)`
  return new RegExp(`${before}|${after}|${inside}|\\\\[ux]\\{?[\\da-f]{2}`, 'im')
}

function hasUnclosedContainer(text: string): boolean {
  let position = 0
  while (position < text.length) {
    const offset = text.slice(position).search(/[[\]{}]/)
    if (offset < 0) return false
    const start = position + offset
    const open = text[start]
    if (open === '{' || open === '[') {
      const end = findContainerEnd(text, start)
      if (end === text.length && text[end - 1] !== (open === '{' ? '}' : ']')) return true
      position = end
    } else {
      position = start + 1
    }
  }
  return false
}

/** Ends a heading that introduces a code block, such as `My decision:`, so it is not a cut-off field. */
export function endHeading(intro: string): string {
  if (hasUnclosedContainer(intro)) return intro
  return intro.replace(/[\s:：=>→⇒*_]*$/, '\n.')
}

/**
 * Lists the top-level containers of a model reply that have a key in `names`. The end of a
 * malformed container is unknown, so the rest of the reply counts as part of it. That rest is
 * listed when it may have one of those fields.
 */
export function listContainersWithKey(
  text: string,
  brackets: RegExp,
  names: readonly string[]
): string[] {
  const key = keyPattern(names)
  const matches: string[] = []
  let position = 0
  while (position < text.length) {
    const offset = text.slice(position).search(brackets)
    if (offset < 0) break
    const start = position + offset
    const isOpening = text[start] === '{' || text[start] === '['
    const end = isOpening ? findContainerEnd(text, start) : start + 1
    const container = text.slice(start, end)
    const keys = readJsonKeys(container)
    if (!keys) {
      const rest = text.slice(isOpening ? start : position)
      if (malformedFieldPattern(names).test(rest)) matches.push(rest)
      break
    }
    if (keys.some((name) => key.test(name))) matches.push(container)
    position = end
  }
  return matches
}

/**
 * Extracts the JSON container from a model reply. When other brackets around it break the JSON,
 * the only container with a key in `names` is used, so ambiguous replies stay invalid. With
 * `exclusive`, a second container with such a key makes any reply invalid, in or out of a fence.
 */
export function extractJsonContainer(
  raw: string,
  shape: 'array' | 'object' | 'either',
  names: readonly string[],
  exclusive = false
): string | null {
  if (!raw) return null
  const fence = /(`{3,})(?:json)?\s*([\s\S]*?)\1/i.exec(raw)
  const body = fence ? fence[2] : raw
  // The fence is read apart so that a stray bracket before it does not swallow it.
  const parts = fence
    ? [endHeading(raw.slice(0, fence.index)), body, raw.slice(fence.index + fence[0].length)]
    : [raw]
  const matches = parts.flatMap((part) => listContainersWithKey(part, /[[\]{}]/, names))
  if (exclusive && matches.length > 1) return null

  const slice = (open: '[' | '{', close: ']' | '}'): string | null => {
    const start = body.indexOf(open)
    const end = body.lastIndexOf(close)
    return start >= 0 && end > start ? body.slice(start, end + 1) : null
  }
  const array = shape === 'object' ? null : slice('[', ']')
  const widest = shape === 'array' ? array : (array ?? slice('{', '}'))
  if (widest === null) return null
  const keys = readJsonKeys(widest)
  const key = keyPattern(names)
  const isAnswer = shape === 'either' ? keys?.some((name) => key.test(name)) : keys
  if (isAnswer || matches.length !== 1) return widest
  const isShape = shape === 'either' || matches[0].startsWith(shape === 'array' ? '[' : '{')
  return isShape ? matches[0] : widest
}
