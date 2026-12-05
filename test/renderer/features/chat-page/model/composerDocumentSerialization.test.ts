import { describe, expect, it } from 'vitest'
import { serializeComposerDocument } from '@/features/chat-page/model/composerDocumentSerialization'
import { createComposerTextDocument } from '@/features/chat-page/model/composerDraftState'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'

describe('composer document serialization', () => {
  it('round-trips asymmetric non-ASCII file and session offsets', () => {
    const text = '甲🙂@src/组件.vue后\n尾声'
    const inlineItems: UserMessageInlineItem[] = [
      {
        type: 'file-reference',
        offset: 3,
        filePath: '/repo/src/组件.vue',
        relativePath: 'src/组件.vue'
      },
      {
        type: 'session',
        offset: 17,
        sessionId: 'source',
        title: '来源',
        projectDir: '/repo',
        tapeIncarnationId: 'inc-source'
      }
    ]

    const serialized = serializeComposerDocument(createComposerTextDocument(text, inlineItems))

    expect(serialized).toEqual({ text, inlineItems })
  })
})
