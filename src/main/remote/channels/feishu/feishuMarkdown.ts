const IMAGE_RE = /!\[([^\]]*)\]\(([^)\s]+)\)/g

function stripInvalidImageKeys(text: string): string {
  if (!text.includes('![')) return text
  return text.replace(IMAGE_RE, (fullMatch, _alt: string, value: string) => {
    if (value.startsWith('img_')) return fullMatch
    return ''
  })
}

function optimizeMarkdownStyleCore(text: string, cardVersion = 2): string {
  const MARK = '___CB_'
  const codeBlocks: string[] = []

  let r = text.replace(/(^|\n)(`{3,})([^\n]*)\n[\s\S]*?\n\2(?=\n|$)/g, (m, prefix = '') => {
    const block = m.slice(String(prefix).length)
    return `${prefix}${MARK}${codeBlocks.push(block) - 1}___`
  })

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
    let r = optimizeMarkdownStyleCore(text, cardVersion)
    r = stripInvalidImageKeys(r)
    return r
  } catch {
    return text
  }
}
