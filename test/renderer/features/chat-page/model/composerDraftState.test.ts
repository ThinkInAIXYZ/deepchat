import { describe, expect, it } from 'vitest'
import type { MessageFile } from '@shared/types/agent-interface'
import {
  applyAcceptedComposerSubmission,
  createComposerTextDocument,
  type ComposerSessionDraft,
  type ComposerSubmissionSnapshot
} from '@/features/chat-page/model/composerDraftState'

const image = (name = 'scan.png'): MessageFile => ({
  name,
  path: `/tmp/${name}`,
  mimeType: 'image/png',
  requestedRepresentation: 'auto'
})

const documentWithFiles = (text: string, files: MessageFile[]) => ({
  type: 'doc',
  content: [
    {
      type: 'paragraph',
      content: [
        { type: 'text', text },
        ...files.map((file) => ({
          type: 'fileAttachment',
          attrs: {
            fileName: file.name,
            filePath: file.path,
            mimeType: file.mimeType,
            requestedRepresentation: file.requestedRepresentation
          }
        }))
      ]
    }
  ]
})

describe('composerDraftState', () => {
  it('subtracts submitted duplicate attachments without deleting newer files', () => {
    const duplicate = image()
    const newer = image('new.png')
    const document = documentWithFiles('new draft', [duplicate, newer, duplicate])
    const current: ComposerSessionDraft = {
      revision: 7,
      rawMessage: 'new draft',
      files: [duplicate, newer, duplicate],
      activeSkills: ['review'],
      document
    }
    const submitted: ComposerSubmissionSnapshot = {
      revision: 3,
      rawMessage: 'old draft',
      files: [duplicate, duplicate],
      activeSkills: [],
      document: documentWithFiles('old draft', [duplicate, duplicate]),
      inlineItems: [],
      clearText: true
    }

    const next = applyAcceptedComposerSubmission(current, submitted)

    expect(next.rawMessage).toBe('new draft')
    expect(next.files).toEqual([newer])
    expect(JSON.stringify(next.document)).not.toContain('scan.png')
    expect(JSON.stringify(next.document)).toContain('new.png')
    expect(next.activeSkills).toEqual(['review'])
  })

  it('preserves reinserted references after an in-flight edit but clears an unchanged submission', () => {
    const reference = {
      type: 'session' as const,
      offset: 0,
      sessionId: 'source',
      title: 'Source',
      projectDir: null,
      tapeIncarnationId: 'inc-source'
    }
    const current: ComposerSessionDraft = {
      revision: 2,
      rawMessage: '',
      files: [],
      activeSkills: [],
      document: {
        type: 'doc',
        content: [{ type: 'paragraph', content: [{ type: 'sessionReference', attrs: reference }] }]
      }
    }
    const submitted: ComposerSubmissionSnapshot = {
      ...current,
      revision: 1,
      inlineItems: [reference],
      clearText: true
    }

    // Deleting and pasting the same reference restores identical content, but not the revision.
    expect(applyAcceptedComposerSubmission(current, submitted).document).toEqual(current.document)
    expect(
      applyAcceptedComposerSubmission(current, { ...submitted, revision: 2 }).document
    ).toEqual(createComposerTextDocument(''))
  })
})
