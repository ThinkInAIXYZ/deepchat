import { describe, expect, it } from 'vitest'
import { loadComposerDraftFromStorage } from '@/features/chat-page/model/composerDraftPersistence'

function createDraft(rawMessage = 'hello') {
  return {
    revision: 3,
    rawMessage,
    files: [],
    activeSkills: [],
    document: {
      type: 'doc',
      content: [{ type: 'paragraph', content: [{ type: 'text', text: rawMessage }] }]
    }
  }
}

describe('composerDraftPersistence', () => {
  beforeEach(() => {
    localStorage.clear()
  })

  it('treats corrupted or malformed payloads as absent', () => {
    localStorage.setItem('deepchat.composerDraft.v1.s1', 'not-json{')
    expect(loadComposerDraftFromStorage('s1')).toBeNull()

    localStorage.setItem(
      'deepchat.composerDraft.v1.s2',
      JSON.stringify({ rawMessage: 'missing fields' })
    )
    expect(loadComposerDraftFromStorage('s2')).toBeNull()
  })

  it('rejects malformed nested draft fields', () => {
    const invalidPayloads = [
      { ...createDraft(), files: [null] },
      { ...createDraft(), files: [{ name: 'missing path' }] },
      { ...createDraft(), files: [{ name: 'a', path: 'a', pdfTextCoverage: {} }] },
      { ...createDraft(), activeSkills: ['valid', 123] },
      { ...createDraft(), activeSkills: [''] },
      { ...createDraft(), document: { type: 'doc', content: [null] } },
      { ...createDraft(), document: { type: 'doc', attrs: [] } }
    ]

    invalidPayloads.forEach((payload, index) => {
      localStorage.setItem(`deepchat.composerDraft.v1.invalid-${index}`, JSON.stringify(payload))
      expect(loadComposerDraftFromStorage(`invalid-${index}`)).toBeNull()
    })
  })
})
