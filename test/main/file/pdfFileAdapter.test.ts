import { afterEach, describe, expect, it, vi } from 'vitest'

import { PdfFileAdapter, buildPdfEmbeddedTextCoverage } from '@/file/adapters/PdfFileAdapter'

describe('PdfFileAdapter embedded-text coverage', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('counts substantive pages by Unicode code points and keeps bounded low-text samples', () => {
    const pages = [`${'字'.repeat(63)}😀`, 'short note', ...Array.from({ length: 24 }, () => '')]

    expect(buildPdfEmbeddedTextCoverage(26, pages)).toEqual({
      routingRevision: 'pdf-text-coverage-v1',
      pageCount: 26,
      substantivePageCount: 1,
      lowTextPageCount: 25,
      lowTextPageSamples: Array.from({ length: 20 }, (_, index) => index + 2),
      hasEmbeddedText: true
    })
  })

  it('treats missing parser pages as low text and rejects implausible page counts', () => {
    expect(buildPdfEmbeddedTextCoverage(3, ['text'])).toEqual({
      routingRevision: 'pdf-text-coverage-v1',
      pageCount: 3,
      substantivePageCount: 0,
      lowTextPageCount: 3,
      lowTextPageSamples: [1, 2, 3],
      hasEmbeddedText: true
    })
    expect(buildPdfEmbeddedTextCoverage(0, [])).toBeUndefined()
    expect(buildPdfEmbeddedTextCoverage(1_000_001, [])).toBeUndefined()
  })

  it('degrades filesystem read failures without retaining a rejected load promise', async () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const adapter = new PdfFileAdapter('/missing/deepchat-pdf-adapter-test.pdf', 1024)

    await expect(adapter.getTextCoverage()).resolves.toBeUndefined()
    await expect(adapter.getTextCoverage()).resolves.toBeUndefined()

    expect(error).toHaveBeenCalledTimes(1)
  })

  describe('code fence wrapping of preformatted paragraphs', () => {
    const fence = (length: number) => '`'.repeat(length)
    const convert = (text: string) =>
      (
        new PdfFileAdapter('/missing/deepchat-pdf-adapter-test.pdf', 1024) as unknown as {
          convertTextToMarkdown(text: string): string
        }
      ).convertTextToMarkdown(text)

    it('keeps the three-backtick fence for paragraphs without triple backticks', () => {
      expect(convert('name    value')).toBe('```\nname    value\n```')
    })

    it('wraps a paragraph that contains triple backticks in a longer fence', () => {
      const paragraph = 'code    ' + fence(3) + ' here'

      expect(convert(paragraph)).toBe(fence(4) + '\n' + paragraph + '\n' + fence(4))
    })

    it('wraps a paragraph that contains longer backtick runs in an even longer fence', () => {
      const paragraph = 'code\t' + fence(4) + ' here'

      expect(convert(paragraph)).toBe(fence(5) + '\n' + paragraph + '\n' + fence(5))
    })
  })
})
