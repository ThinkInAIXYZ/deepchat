import fs from 'fs/promises'
import { TextFileAdapter } from './TextFileAdapter'
import { tableCellText } from './tableCell'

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

// Characters that have their own control word
const SPECIAL_CHARACTERS: Record<string, string> = {
  lquote: '\u2018',
  rquote: '\u2019',
  ldblquote: '\u201c',
  rdblquote: '\u201d',
  bullet: '\u2022',
  endash: '\u2013',
  emdash: '\u2014'
}

// Windows code page of each \fcharsetN; other values use the code page of the document. Symbol
// fonts (2) have no code page, but their bytes must not be read as halves of a two-byte character
const FONT_CHARSET_CODE_PAGES: Record<number, number> = {
  0: 1252,
  2: 1252,
  77: 10000,
  128: 932,
  129: 949,
  134: 936,
  136: 950,
  161: 1253,
  162: 1254,
  163: 1258,
  177: 1255,
  178: 1256,
  186: 1257,
  204: 1251,
  222: 874,
  238: 1250
}

const CODE_PAGE_ENCODINGS: Record<number, string> = {
  874: 'windows-874',
  932: 'shift_jis',
  936: 'gbk',
  949: 'euc-kr',
  950: 'big5',
  10000: 'macintosh',
  65001: 'utf-8'
}

function codePageEncoding(codePage: number): string {
  if (codePage >= 1250 && codePage <= 1258) return `windows-${codePage}`
  return CODE_PAGE_ENCODINGS[codePage] ?? 'windows-1252'
}

// Drops the spaces and tabs around line breaks. A match can only begin where a run of them
// begins, so long padding without a line break is scanned once
function trimLines(text: string): string {
  return text.replace(/(?<![ \t])[ \t]*\n[ \t\n]*/g, (run) => run.replace(/[ \t]+/g, ''))
}

function stripRtfToText(content: string): string {
  // Finished paragraphs and table rows
  let text = ''
  // Finished cells of the current table row
  const cells: string[] = []
  // Text after them
  let out = ''
  // Raw bytes of the current text run; decoded as UTF-8 when the run ends
  const run: number[] = []
  // Decoder of the \'hh bytes. It holds back the first byte of a two-byte character
  let decoder = new TextDecoder('windows-1252')
  let halfCharacter = false
  const flush = () => {
    if (run.length) {
      out += Buffer.from(run).toString('utf-8')
      run.length = 0
    }
    if (halfCharacter) {
      out += decoder.decode()
      halfCharacter = false
    }
  }
  const endParagraphs = () => {
    flush()
    const lines = trimLines(`\n${out}`).slice(1)
    text += text ? lines : lines.trimStart()
    out = ''
  }
  const endCell = () => {
    flush()
    cells.push(tableCellText([trimLines(out.trim())]))
    out = ''
  }
  const endRow = () => {
    endCell()
    while (cells.at(-1) === '') cells.pop()
    text += `${cells.join('\t')}\n`
    cells.length = 0
  }
  let documentCodePage = 1252
  let defaultFont = 0
  let font: number | undefined
  const fontCharsets = new Map<number, number>()
  // \cpgN of the fonts, for those whose \fcharsetN gives no code page
  const fontCodePages = new Map<number, number>()
  // Font being defined while inside the font table
  let fontTableEntry: number | undefined
  let fontTableEntryDepth = 0
  let fontTableDepth = 0
  const pushEncodedByte = (byte: number) => {
    if (!halfCharacter) {
      flush()
      const charset = fontCharsets.get(font ?? defaultFont)
      const codePage =
        FONT_CHARSET_CODE_PAGES[charset ?? -1] ??
        fontCodePages.get(font ?? defaultFont) ??
        documentCodePage
      const encoding = codePageEncoding(codePage)
      if (decoder.encoding !== encoding) decoder = new TextDecoder(encoding)
    }
    const text = decoder.decode(Uint8Array.of(byte), { stream: true })
    out += text
    halfCharacter = text === ''
  }
  // A two-byte character does not go on in another font
  const setFont = (next: number | undefined) => {
    if (halfCharacter && (next ?? defaultFont) !== (font ?? defaultFont)) flush()
    font = next
  }
  let depth = 0
  // Depth of the group being skipped; 0 while emitting text
  let skipDepth = 0
  // \ucN (fallback length after \uN) and the font are scoped to their group; the default is 1
  let uc = 1
  const groupStack: Array<{ uc: number; font: number | undefined }> = []
  let i = 0

  while (i < content.length) {
    const ch = content[i]

    if (ch === '{') {
      depth++
      groupStack.push({ uc, font })
      if (skipDepth === 0) {
        // "{\*" marks an optional destination, "{\fonttbl" etc. are metadata
        const dest = /^\\(?:(\*)|([a-zA-Z]+))/.exec(content.slice(i + 1, i + 24))
        if (dest && (dest[1] || SKIPPED_DESTINATIONS.has(dest[2]))) skipDepth = depth
        if (dest?.[2] === 'fonttbl') fontTableDepth = depth
      }
      i++
    } else if (ch === '}') {
      const outer = groupStack.pop()
      uc = outer?.uc ?? 1
      setFont(outer?.font)
      if (fontTableDepth === depth) fontTableDepth = 0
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
        const parameter = word[2] === undefined ? undefined : Number.parseInt(word[2], 10)
        if (fontTableDepth !== 0 && parameter !== undefined) {
          if (word[1] === 'f') {
            fontTableEntry = parameter
            fontTableEntryDepth = depth
          } else if (word[1] === 'fcharset' && fontTableEntry !== undefined)
            fontCharsets.set(fontTableEntry, parameter)
          // In a group inside the entry, \cpgN is about the file name of an embedded font
          else if (
            word[1] === 'cpg' &&
            parameter > 0 &&
            fontTableEntry !== undefined &&
            depth === fontTableEntryDepth
          )
            fontCodePages.set(fontTableEntry, parameter)
        }
        if (skipDepth !== 0) continue
        if (word[1] === 'ansicpg' && parameter !== undefined) documentCodePage = parameter
        else if (word[1] === 'deff' && parameter !== undefined) defaultFont = parameter
        else if (word[1] === 'f' && parameter !== undefined) setFont(parameter)
        else if (word[1] === 'plain') setFont(undefined)
        else if (Object.hasOwn(SPECIAL_CHARACTERS, word[1])) {
          flush()
          out += SPECIAL_CHARACTERS[word[1]]
        }
        if (word[1] === 'par' || word[1] === 'line') {
          flush()
          out += '\n'
        } else if (word[1] === 'tab') {
          flush()
          out += '\t'
        } else if (word[1] === 'trowd') {
          // Word repeats the row definition after the cells
          if (cells.length === 0) endParagraphs()
        } else if (word[1] === 'cell') {
          endCell()
        } else if (word[1] === 'row') {
          endRow()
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
        if (skipDepth === 0 && valid) pushEncodedByte(Number.parseInt(hex, 16))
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
        // Escaped symbol: \\ \{ \} are literal, \~ and \_ are a non-breaking space and hyphen,
        // other symbols are formatting
        if (skipDepth === 0 && halfCharacter && next !== undefined && '\\{}'.includes(next)) {
          // These can be the second byte of a two-byte character, as in \'83\\ for "ソ"
          pushEncodedByte(next.charCodeAt(0))
        } else if (skipDepth === 0 && next !== undefined && '\\{}~_'.includes(next)) {
          flush()
          out += next === '~' ? '\u00a0' : next === '_' ? '\u2011' : next
        }
        i += 2
      }
    } else {
      // Raw line breaks in the file are not content; \par marks paragraphs
      if (skipDepth === 0 && ch !== '\r' && ch !== '\n') {
        // The second byte of a two-byte character may be written as a plain character
        if (halfCharacter) pushEncodedByte(ch.charCodeAt(0))
        else run.push(ch.charCodeAt(0))
      }
      i++
    }
  }

  if (cells.length > 0) endRow()
  else endParagraphs()
  // A tab at the start stands for an empty first cell
  return text
    .replace(/\n{3,}/g, '\n\n')
    .replace(/^\s*\n/, '')
    .trimEnd()
}
