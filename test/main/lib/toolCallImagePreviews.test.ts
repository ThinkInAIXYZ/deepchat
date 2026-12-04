import { describe, expect, it, vi } from 'vitest'
import {
  cacheToolCallImagePreviews,
  extractToolCallImagePreviews,
  prepareToolCallImageContent
} from '@/lib/toolCallImagePreviews'

describe('extractToolCallImagePreviews', () => {
  it('caches and normalizes an image URL embedded in MCP text content', async () => {
    const sourceUrl = 'https://example.com/output.jpeg?Expires=123&Signature=abc'
    const cacheImage = vi.fn(async () => 'imgcache://output.jpg')

    const prepared = await prepareToolCallImageContent({
      content: [
        { type: 'text', text: `Success. Image URL(s): ${sourceUrl}` },
        { type: 'text', text: `Reference: ${sourceUrl}` }
      ],
      cacheImage
    })

    expect(cacheImage).toHaveBeenCalledOnce()
    expect(cacheImage).toHaveBeenCalledWith(sourceUrl, { signal: undefined })
    expect(prepared.content).toEqual([
      { type: 'text', text: 'Success. Image URL(s): imgcache://output.jpg' },
      { type: 'text', text: 'Reference: imgcache://output.jpg' }
    ])
    expect(prepared.imagePreviews).toEqual([
      {
        id: 'tool_output-1',
        data: 'imgcache://output.jpg',
        mimeType: 'image/jpeg',
        source: 'tool_output'
      }
    ])
  })

  it('caches at most four distinct images from one tool result', async () => {
    const sourceUrls = Array.from(
      { length: 5 },
      (_, index) => `https://example.com/output-${index + 1}.png`
    )
    const cacheImage = vi.fn(async (source: string) =>
      source.replace('https://example.com/', 'imgcache://')
    )

    const prepared = await prepareToolCallImageContent({
      content: sourceUrls.join('\n'),
      cacheImage
    })

    expect(cacheImage).toHaveBeenCalledTimes(4)
    expect(prepared.imagePreviews).toHaveLength(4)
    expect(prepared.content).toContain('imgcache://output-4.png')
    expect(prepared.content).toContain(sourceUrls[4])
  })

  it('extracts explicit image references from JSON output', async () => {
    const cacheImage = vi.fn(async () => 'imgcache://output.webp')

    const previews = await extractToolCallImagePreviews({
      content: JSON.stringify({
        result: {
          imageUrl: 'https://example.com/output.webp'
        }
      }),
      cacheImage
    })

    expect(cacheImage).toHaveBeenCalledWith('https://example.com/output.webp', {
      signal: undefined
    })
    expect(previews).toEqual([
      {
        id: 'tool_output-1',
        data: 'imgcache://output.webp',
        mimeType: 'image/webp',
        source: 'tool_output'
      }
    ])
  })
})

describe('cacheToolCallImagePreviews', () => {
  it.each([true, false])(
    'dedupes and caps inline previews when caching succeeds: %s',
    async (succeeds) => {
      const cacheImage = vi.fn(async (data: string) =>
        succeeds ? `imgcache://cached-${data.length}.png` : data
      )
      const duplicate = {
        id: 'tool_output-1',
        data: 'data:image/png;base64,QUFBQQ==',
        mimeType: 'image/png',
        source: 'tool_output' as const
      }
      const input = [
        duplicate,
        { ...duplicate, id: 'tool_output-dup' },
        ...Array.from({ length: 6 }, (_, index) => ({
          id: `tool_output-${index + 2}`,
          data: `data:image/png;base64,${'A'.repeat(index + 1)}`,
          mimeType: 'image/png',
          source: 'tool_output' as const
        }))
      ]

      const previews = await cacheToolCallImagePreviews({ imagePreviews: input, cacheImage })

      expect(cacheImage).toHaveBeenCalledTimes(4)
      expect(previews).toHaveLength(4)
      expect(previews.find((preview) => preview.id === 'tool_output-dup')).toBeUndefined()
      expect(
        previews.every((preview) =>
          preview.data?.startsWith(succeeds ? 'imgcache://' : 'data:image/')
        )
      ).toBe(true)
    }
  )
})
