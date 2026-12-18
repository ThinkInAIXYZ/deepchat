import fs from 'fs/promises'
import { TextFileAdapter } from './TextFileAdapter'

export class RtfFileAdapter extends TextFileAdapter {
  private readonly rtfSizeLimit: number
  private rtfText: string | undefined

  constructor(filePath: string, maxFileSize: number) {
    super(filePath, maxFileSize)
    this.rtfSizeLimit = maxFileSize
  }

  protected getFileDescription(): string | undefined {
    return 'Rich Text Format File'
  }

  async getContent(): Promise<string | undefined> {
    if (this.rtfText === undefined) {
      const stats = await fs.stat(this.filePath)
      if (stats.size > this.rtfSizeLimit) return undefined
      // Latin-1 keeps one character per byte, so \binN lengths are exact; the scanner decodes
      // the raw text runs as UTF-8 itself
      const bytes = (await fs.readFile(this.filePath)).toString('latin1')
      this.rtfText = bytes ? stripRtfToText(bytes) : bytes
    }
    return this.rtfText
  }
}

// Control word at the scan position: any length of name and parameter (sticky, no slicing)
const CONTROL_WORD = /\\([a-zA-Z]+)(-?\d+)? ?/y

// Destination groups whose text is formatting metadata, not document content
const SKIPPED_DESTINATIONS = new Set(['fonttbl', 'colortbl', 'stylesheet', 'info', 'pict'])

function stripRtfToText(content: string): string {
  let out = ''
  // Raw bytes of the current text run; decoded as UTF-8 when the run ends
  const run: number[] = []
  const flush = () => {
    if (run.length) {
      out += Buffer.from(run).toString('utf-8')
      run.length = 0
    }
  }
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
          flush()
          out += '\n'
        } else if (word[1] === 'tab') {
          flush()
          out += '\t'
        } else if (word[1] === 'u' && word[2] !== undefined) {
          const value = Number.parseInt(word[2], 10)
          flush()
          out += String.fromCharCode(value < 0 ? value + 65536 : value)
          // Skip the ANSI fallback: \ucN units, each one character, one \'hh, one control symbol
          // or one control word (a \binN unit takes its payload with it); raw line breaks do not count
          for (let n = 0; n < uc && i < content.length; ) {
            const c = content[i]
            if (c === '\r' || c === '\n') {
              i++
            } else if (content.startsWith("\\'", i)) {
              // A malformed \' escape is only the two characters, so a following brace stays
              i += /^[0-9a-fA-F]{2}$/.test(content.slice(i + 2, i + 4)) ? 4 : 2
              n++
            } else if (c === '\\' && /[a-zA-Z]/.test(content[i + 1] ?? '')) {
              CONTROL_WORD.lastIndex = i
              const fallbackWord = CONTROL_WORD.exec(content)!
              i += fallbackWord[0].length
              if (fallbackWord[1] === 'bin' && fallbackWord[2] !== undefined)
                i += Math.max(0, Number.parseInt(fallbackWord[2], 10))
              n++
            } else if (c === '\\' && content[i + 1] !== undefined) {
              i += 2
              n++
            } else if (c === '\\' || c === '{' || c === '}') {
              break
            } else {
              i++
              n++
            }
          }
        }
      } else if (next === "'") {
        const hex = content.slice(i + 2, i + 4)
        const valid = /^[0-9a-fA-F]{2}$/.test(hex)
        if (skipDepth === 0 && valid) {
          flush()
          out += String.fromCharCode(Number.parseInt(hex, 16))
        }
        // Without two hex digits only the escape itself is consumed, so a brace after it is kept
        i += valid ? 4 : 2
      } else if (next === '\r' || next === '\n') {
        // "\" + newline is a paragraph break
        if (skipDepth === 0) {
          flush()
          out += '\n'
        }
        i += next === '\r' && content[i + 2] === '\n' ? 3 : 2
      } else {
        // Escaped symbol: \\ \{ \} are literal, other symbols are formatting
        if (skipDepth === 0 && next !== undefined && '\\{}'.includes(next)) {
          flush()
          out += next
        }
        i += 2
      }
    } else {
      // Raw line breaks in the file are not content; \par marks paragraphs
      if (skipDepth === 0 && ch !== '\r' && ch !== '\n') run.push(ch.charCodeAt(0))
      i++
    }
  }

  flush()
  return out
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n[ \t]+/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
}
