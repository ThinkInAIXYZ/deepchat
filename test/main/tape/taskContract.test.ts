import path from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  MAX_TASK_CONTRACT_REQUIREMENTS,
  type DeepChatHandoffFormatRequirement
} from '@shared/types/task-contract'
import {
  TaskContractError,
  buildTaskContract,
  isDeepChatTaskContract,
  restoreTaskContract,
  restoreTaskContractRef,
  serializeTaskContractRef,
  type BuildTaskContractInput
} from '@/tape/domain/taskContract'

const TEST_WORKSPACE_PATH = path.resolve('project scope ')

function buildInput(overrides: Partial<BuildTaskContractInput> = {}): BuildTaskContractInput {
  return {
    delegationId: 'delegation-1',
    turnId: 'turn-1',
    turnSeq: 1,
    turnKind: 'initial',
    parentSessionId: 'parent-1',
    slotId: 'reviewer',
    targetAgentId: 'agent-1',
    title: 'Review boundaries',
    prompt: 'Inspect the contract boundary.',
    workspace: { kind: 'path', path: TEST_WORKSPACE_PATH },
    handoffFormat: [
      {
        id: 'sections',
        kind: 'required_sections',
        level: 2,
        sections: ['Validation', 'Handoff']
      },
      {
        id: 'details',
        kind: 'required_sections',
        level: 2,
        sections: ['Evidence', 'Result']
      }
    ],
    predecessorEvaluationRef: null,
    maxToolEffect: 'write',
    maxSubagentDepth: 0,
    ...overrides
  }
}

describe('TaskContract domain', () => {
  it('detects content and hash tampering during recovery', () => {
    const contract = buildTaskContract(buildInput())
    const tampered = {
      ...contract,
      taskDescription: { ...contract.taskDescription, title: 'Different task' }
    }

    expect(isDeepChatTaskContract(tampered)).toBe(false)
    expect(restoreTaskContract(tampered)).toBeNull()
    expect(restoreTaskContract(JSON.parse(JSON.stringify(contract)))).toEqual(contract)
    expect(() =>
      buildTaskContract(buildInput({ creationReason: 'unknown' as 'delegation_created' }))
    ).toThrow(/creationReason is invalid/u)
  })

  it('rejects duplicate sections and bounded-input overflow', () => {
    expect(() =>
      buildTaskContract(
        buildInput({
          handoffFormat: [
            {
              id: 'sections',
              kind: 'required_sections',
              level: 2,
              sections: ['Handoff', 'handoff']
            }
          ]
        })
      )
    ).toThrow(TaskContractError)
    expect(() =>
      buildTaskContract(
        buildInput({
          handoffFormat: Array.from(
            { length: MAX_TASK_CONTRACT_REQUIREMENTS + 1 },
            (_, index): DeepChatHandoffFormatRequirement => ({
              id: `section-${index}`,
              kind: 'required_sections',
              level: 2,
              sections: [`Section ${index}`]
            })
          )
        })
      )
    ).toThrow(/exceeds 64 requirements/u)
  })

  it('serializes only complete, normalized physical references', () => {
    expect(
      JSON.parse(
        serializeTaskContractRef({
          schemaVersion: 1,
          sessionId: 'parent-1',
          tapeIdentity: 'a'.repeat(64),
          entryId: 3,
          contractHash: 'b'.repeat(64)
        })
      )
    ).toEqual({
      schemaVersion: 1,
      sessionId: 'parent-1',
      tapeIdentity: 'a'.repeat(64),
      entryId: 3,
      contractHash: 'b'.repeat(64)
    })
    expect(() =>
      serializeTaskContractRef({
        schemaVersion: 1,
        sessionId: ' parent-1',
        tapeIdentity: 'a'.repeat(64),
        entryId: 3,
        contractHash: 'b'.repeat(64)
      })
    ).toThrow(/invalid/u)
    expect(
      restoreTaskContractRef({
        schemaVersion: 1,
        sessionId: ' parent-1',
        tapeIdentity: 'a'.repeat(64),
        entryId: 3,
        contractHash: 'b'.repeat(64)
      })
    ).toBeNull()
    expect(
      restoreTaskContractRef({
        schemaVersion: 1,
        sessionId: 'parent-1',
        tapeIdentity: 'a'.repeat(64),
        entryId: 3,
        contractHash: 'b'.repeat(64),
        unexpected: true
      })
    ).toBeNull()
  })
})
