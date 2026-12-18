import { TextFileAdapter } from './TextFileAdapter'

export class RtfFileAdapter extends TextFileAdapter {
  protected getFileDescription(): string | undefined {
    return 'Rich Text Format File'
  }

  async getContent(): Promise<string | undefined> {
    const content = await super.getContent()
    if (!content) {
      return content
    }

    return stripRtfToText(content)
  }
}

// Control word at the scan position: any length of name and parameter (sticky, no slicing)
const CONTROL_WORD = /\\([a-zA-Z]+)(-?\d+)? ?/y

// Destination groups whose text is formatting metadata, not document content
const SKIPPED_DESTINATIONS = new Set(['fonttbl', 'colortbl', 'stylesheet', 'info', 'pict'])

function stripRtfToText(content: string): string {
  let out = ''
  let depth = 0
  // Depth of the group being skipped; 0 while emitting text
  let skipDepth = 0
  // \ucN (fallback length after \uN) is scoped to its group; the default is 1
  let uc = 1
  const ucStack: number[] = []
  let i = 0

  while (i < content.length) {
    const ch = content[i]

    if (ch === '{') {
      depth++
      ucStack.push(uc)
      if (skipDepth === 0) {
        // "{\*" marks an optional destination, "{\fonttbl" etc. are metadata
        const dest = /^\\(?:(\*)|([a-zA-Z]+))/.exec(content.slice(i + 1, i + 24))
        if (dest && (dest[1] || SKIPPED_DESTINATIONS.has(dest[2]))) skipDepth = depth
      }
      i++
    } else if (ch === '}') {
      uc = ucStack.pop() ?? 1
      if (skipDepth === depth) skipDepth = 0
      depth = Math.max(0, depth - 1)
      i++
    } else if (ch === '\\') {
      const next = content[i + 1]
      if (next !== undefined && /[a-zA-Z]/.test(next)) {
        // Control word: letters, optional signed number, one optional space delimiter
        CONTROL_WORD.lastIndex = i
        const word = CONTROL_WORD.exec(content)!
        i += word[0].length
        if (word[1] === 'uc' && word[2] !== undefined) uc = Number.parseInt(word[2], 10)
        // \binN is followed by N raw bytes that may contain braces; they are never text
        if (word[1] === 'bin' && word[2] !== undefined)
          i += Math.max(0, Number.parseInt(word[2], 10))
        if (skipDepth !== 0) continue
        if (word[1] === 'par' || word[1] === 'line') {
          out += '\n'
        } else if (word[1] === 'tab') {
          out += '\t'
        } else if (word[1] === 'u' && word[2] !== undefined) {
          const value = Number.parseInt(word[2], 10)
          out += String.fromCharCode(value < 0 ? value + 65536 : value)
          // Skip the ANSI fallback: \ucN units, each one char, one \'hh or one escaped symbol
          for (let n = 0; n < uc && i < content.length; n++) {
            if (content.startsWith("\\'", i)) i += 4
            else if (content[i] === '\\' && '\\{}'.includes(content[i + 1] ?? '')) i += 2
            else if (content[i] === '\\' && /[a-zA-Z]/.test(content[i + 1] ?? '')) {
              // A control word is one fallback unit
              CONTROL_WORD.lastIndex = i
              i += CONTROL_WORD.exec(content)![0].length
            } else if (content[i] === '\\' && content[i + 1] !== undefined) i += 2
            else if (content[i] === '\\' || content[i] === '{' || content[i] === '}') break
            else i++
          }
        }
      } else if (next === "'") {
        const hex = content.slice(i + 2, i + 4)
        if (skipDepth === 0 && /^[0-9a-fA-F]{2}$/.test(hex)) {
          out += String.fromCharCode(Number.parseInt(hex, 16))
        }
        i += 4
      } else if (next === '\r' || next === '\n') {
        // "\" + newline is a paragraph break
        if (skipDepth === 0) out += '\n'
        i += next === '\r' && content[i + 2] === '\n' ? 3 : 2
      } else {
        // Escaped symbol: \\ \{ \} are literal, other symbols are formatting
        if (skipDepth === 0 && next !== undefined && '\\{}'.includes(next)) out += next
        i += 2
      }
    } else {
      // Raw line breaks in the file are not content; \par marks paragraphs
      if (skipDepth === 0 && ch !== '\r' && ch !== '\n') out += ch
      i++
    }
  }

  return out
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n[ \t]+/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
}
