import { describe, expect, it } from 'vitest'
import {
  appendPromptAssemblySection,
  assemblePromptSections,
  createOpaquePromptAssembly,
  createPromptAssemblySection,
  reconcilePromptAssembly,
  recordPromptAssemblyObservation
} from '@/agent/shared/resources/promptAssembly'
import type { DeepChatPromptDegradationCode } from '@shared/types/prompt-assembly'

describe('promptAssembly', () => {
  it('snapshots caller-owned sections at every assembly boundary', () => {
    const degradationCodes: DeepChatPromptDegradationCode[] = ['tooling_build_failed']
    const section = {
      ...createPromptAssemblySection({
        kind: 'tooling',
        sourceRef: 'tooling',
        content: 'Tools'
      }),
      degradationCodes
    }
    section.content = 'Snapshot'
    const assembled = assemblePromptSections([section])
    const appended = appendPromptAssemblySection(assemblePromptSections([]), section)
    const observed = recordPromptAssemblyObservation(assemblePromptSections([]), section)
    const expected = createPromptAssemblySection({
      kind: 'tooling',
      sourceRef: 'tooling',
      content: 'Snapshot',
      degradationCodes
    })

    section.content = 'Changed'
    degradationCodes.push('environment_build_failed')

    expect(assembled.prompt).toBe('Snapshot')
    expect(appended.prompt).toBe('Snapshot')
    for (const assembly of [assembled, appended, observed]) {
      expect(assembly.sections[0]).toMatchObject({
        content: 'Snapshot',
        contentHash: expected.contentHash,
        inclusion: 'degraded',
        degradationCodes: ['tooling_build_failed']
      })
      expect(assembly.sections[0]).not.toBe(section)
      expect(Object.isFrozen(assembly.sections[0])).toBe(true)
      expect(Object.isFrozen(assembly.sections[0]?.degradationCodes)).toBe(true)
    }

    const duplicateSource = { ...expected }
    const duplicateAssembly = appendPromptAssemblySection(
      { prompt: 'Snapshot', sections: [duplicateSource] },
      duplicateSource
    )
    duplicateSource.content = 'Changed duplicate'

    expect(duplicateAssembly.sections[0]?.content).toBe('Snapshot')
    expect(Object.isFrozen(duplicateAssembly)).toBe(true)
    expect(Object.isFrozen(duplicateAssembly.sections[0])).toBe(true)

    const frozenStaleSection = Object.freeze({ ...expected, content: 'Frozen snapshot' })
    const frozenStaleAssembly = assemblePromptSections([frozenStaleSection])
    const frozenExpected = createPromptAssemblySection({
      kind: 'tooling',
      sourceRef: 'tooling',
      content: 'Frozen snapshot',
      degradationCodes
    })

    expect(frozenStaleAssembly.sections[0]?.contentHash).toBe(frozenExpected.contentHash)
  })

  it('preserves opaque and reconciled provider prompt bytes', () => {
    const opaquePrompt = '  Legacy prompt\n\n'
    const opaque = createOpaquePromptAssembly(opaquePrompt)

    expect(opaque.prompt).toBe(opaquePrompt)
    expect(opaque.sections[0]).toMatchObject({
      content: opaquePrompt,
      contentHash: expect.stringMatching(/^[a-f0-9]{64}$/),
      degradationCodes: ['legacy_prompt_provenance']
    })

    const effectivePrompt = '\n Effective prompt  '
    const reconciled = reconcilePromptAssembly(opaque, effectivePrompt)
    expect(reconciled.prompt).toBe(effectivePrompt)
    expect(reconciled.sections[0]).toMatchObject({
      content: effectivePrompt,
      degradationCodes: ['prompt_projection_mismatch']
    })
  })
})
