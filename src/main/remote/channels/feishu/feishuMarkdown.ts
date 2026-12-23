// Inline code is matched first so that image syntax inside it is left alone
const INLINE_CODE_OR_IMAGE_RE = /(?<!`)(`+)(?!`)[^\n]*?[^`\n]\1(?!`)|!\[[^\]]*\]\(([^)\s]+)\)/g

function stripInvalidImageKeys(text: string): string {
  if (!text.includes('![')) return text
  return text.replace(INLINE_CODE_OR_IMAGE_RE, (fullMatch, _ticks, imageKey: string | undefined) =>
    imageKey === undefined || imageKey.startsWith('img_') ? fullMatch : ''
  )
}

function optimizeMarkdownStyleCore(text: string, cardVersion = 2): string {
  const MARK = '___CB_'
  const codeBlocks: string[] = []

  let r = text.replace(
    /(^|\n)([ \t]*)(`{3,})[^\n]*\n[\s\S]*?\n\2\3`*[ \t]*(?=\n|$)/g,
    (m, prefix = '') => {
      const block = m.slice(String(prefix).length)
      return `${prefix}${MARK}${codeBlocks.push(block) - 1}___`
    }
  )

  // Runs while the code blocks are held back, so their content stays as written
  r = stripInvalidImageKeys(r)

  const hasH1toH3 = /^#{1,3} /m.test(text)
  if (hasH1toH3) {
    r = r.replace(/^#{2,6} (.+)$/gm, '##### $1')
    r = r.replace(/^# (.+)$/gm, '#### $1')
  }

  if (cardVersion >= 2) {
    r = r.replace(/^(#{4,5} .+)\n{1,2}(#{4,5} )/gm, '$1\n\n$2')

    r = r.replace(/^([^|\n].*)\n(\|.+\|)/gm, '$1\n\n$2')
    r = r.replace(/\n\n((?:\|.+\|[^\S\n]*\n?)+)/g, '\n\n\n$1')
    r = r.replace(/((?:^\|.+\|[^\S\n]*\n?)+)/gm, (m, _table: string, offset: number) => {
      const after = r.slice(offset + m.length).replace(/^\n+/, '')
      if (!after || /^(---|#{4,5} |\*\*)/.test(after)) return m
      return m + '\n\n'
    })
    r = r.replace(/^((?!#{4,5} )(?!\*\*).+)\n\n\n(\|)/gm, '$1\n\n$2')
    r = r.replace(/^(\*\*.+)\n\n\n(\|)/gm, '$1\n\n$2')
    r = r.replace(/(\|[^\n]*\n)\n\n((?!#{4,5} )(?!\*\*))/gm, '$1\n$2')

    codeBlocks.forEach((block, i) => {
      r = r.replace(`${MARK}${i}___`, () => `\n\n${block}\n\n`)
    })
  } else {
    codeBlocks.forEach((block, i) => {
      r = r.replace(`${MARK}${i}___`, () => block)
    })
  }

  r = r.replace(/\n{3,}/g, '\n\n')

  return r
}

export function optimizeMarkdownForFeishu(text: string, cardVersion = 2): string {
  try {
    return optimizeMarkdownStyleCore(text, cardVersion)
  } catch {
    return text
  }
}
