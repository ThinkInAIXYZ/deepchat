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

// Destination groups whose text is formatting metadata, not document content
const SKIPPED_DESTINATIONS = new Set(['fonttbl', 'colortbl', 'stylesheet', 'info', 'pict'])

function stripRtfToText(content: string): string {
  let out = ''
  let depth = 0
  // Depth of the group being skipped; 0 while emitting text
  let skipDepth = 0
  let i = 0

  while (i < content.length) {
    const ch = content[i]

    if (ch === '{') {
      depth++
      if (skipDepth === 0) {
        // "{\*" marks an optional destination, "{\fonttbl" etc. are metadata
        const dest = /^\\(?:(\*)|([a-zA-Z]+))/.exec(content.slice(i + 1, i + 24))
        if (dest && (dest[1] || SKIPPED_DESTINATIONS.has(dest[2]))) skipDepth = depth
      }
      i++
    } else if (ch === '}') {
      if (skipDepth === depth) skipDepth = 0
      depth = Math.max(0, depth - 1)
      i++
    } else if (ch === '\\') {
      const next = content[i + 1]
      if (next !== undefined && /[a-zA-Z]/.test(next)) {
        // Control word: letters, optional signed number, one optional space delimiter
        const word = /^\\([a-zA-Z]+)(-?\d+)? ?/.exec(content.slice(i, i + 40))!
        i += word[0].length
        if (skipDepth !== 0) continue
        if (word[1] === 'par' || word[1] === 'line') {
          out += '\n'
        } else if (word[1] === 'tab') {
          out += '\t'
        } else if (word[1] === 'u' && word[2] !== undefined) {
          const value = Number.parseInt(word[2], 10)
          out += String.fromCharCode(value < 0 ? value + 65536 : value)
          // Skip the ANSI fallback that follows (\uc1: one char or one \'hh)
          if (content.startsWith("\\'", i)) i += 4
          else if (i < content.length && !'\\{}'.includes(content[i])) i++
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
