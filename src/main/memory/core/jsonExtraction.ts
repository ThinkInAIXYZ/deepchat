function isJson(text: string): boolean {
  try {
    JSON.parse(text)
    return true
  } catch {
    return false
  }
}

/** Index right after the container opened at `start`, or the end of the text if it never closes. */
function findContainerEnd(text: string, start: number, open: string, close: string): number {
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

/** Lists the top-level bracketed parts of a model reply, including malformed and unclosed ones. */
export function listContainers(text: string, open: '[' | '{', close: ']' | '}'): string[] {
  const containers: string[] = []
  let start = text.indexOf(open)
  while (start >= 0) {
    const end = findContainerEnd(text, start, open, close)
    containers.push(text.slice(start, end))
    start = text.indexOf(open, end)
  }
  return containers
}

/**
 * Extracts the JSON container from a model reply. When other brackets around it break the JSON,
 * the only container that matches `expected` is used, so ambiguous replies stay invalid.
 */
export function extractJsonContainer(
  raw: string,
  shape: 'array' | 'object' | 'either',
  expected: RegExp
): string | null {
  if (!raw) return null
  const fenceMatch = raw.match(/```(?:json)?\s*([\s\S]*?)```/i)
  const body = fenceMatch ? fenceMatch[1] : raw
  const find = (open: '[' | '{', close: ']' | '}'): string | null => {
    const start = body.indexOf(open)
    const end = body.lastIndexOf(close)
    if (start < 0 || end <= start) return null
    const widest = body.slice(start, end + 1)
    if (isJson(widest)) return widest
    const matches = listContainers(raw, open, close).filter((text) => expected.test(text))
    return matches.length === 1 ? matches[0] : widest
  }
  if (shape === 'array') return find('[', ']')
  if (shape === 'object') return find('{', '}')
  const array = find('[', ']')
  if (array !== null && expected.test(array)) return array
  const object = find('{', '}')
  return object !== null && expected.test(object) ? object : (array ?? object)
}
