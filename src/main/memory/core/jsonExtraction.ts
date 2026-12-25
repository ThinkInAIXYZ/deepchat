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
function findContainerEnd(text: string, start: number): number {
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

/**
 * Lists the top-level containers of a model reply that have a key matching `key`. The end of a
 * malformed container is unknown, so the rest of the reply counts as part of it. That rest is
 * listed when it mentions `key` or has a unicode escape that could hide it.
 */
export function listContainersWithKey(text: string, brackets: RegExp, key: RegExp): string[] {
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
      if (key.test(rest) || /\\u[\da-f]{4}/i.test(rest)) matches.push(rest)
      break
    }
    if (keys.some((name) => key.test(name))) matches.push(container)
    position = end
  }
  return matches
}

/**
 * Extracts the JSON container from a model reply. When other brackets around it break the JSON,
 * the only container with a key matching `key` is used, so ambiguous replies stay invalid.
 */
export function extractJsonContainer(
  raw: string,
  shape: 'array' | 'object' | 'either',
  key: RegExp
): string | null {
  if (!raw) return null
  const fenceMatch = raw.match(/```(?:json)?\s*([\s\S]*?)```/i)
  const body = fenceMatch ? fenceMatch[1] : raw
  const listMatches = (text: string) => listContainersWithKey(text, /[[\]{}]/, key)
  const slice = (open: '[' | '{', close: ']' | '}'): string | null => {
    const start = body.indexOf(open)
    const end = body.lastIndexOf(close)
    return start >= 0 && end > start ? body.slice(start, end + 1) : null
  }

  if (shape === 'either') {
    if (listMatches(body).length > 1) return null
    const widest = slice('[', ']') ?? slice('{', '}')
    if (widest === null || readJsonKeys(widest)?.some((name) => key.test(name))) return widest
    const matches = listMatches(raw)
    return matches.length === 1 ? matches[0] : widest
  }

  const open = shape === 'array' ? '[' : '{'
  const widest = shape === 'array' ? slice('[', ']') : slice('{', '}')
  if (widest === null || readJsonKeys(widest)) return widest
  const matches = listMatches(raw)
  return matches.length === 1 && matches[0].startsWith(open) ? matches[0] : widest
}
