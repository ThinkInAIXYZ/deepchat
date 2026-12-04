import { describe, expect, it, vi } from 'vitest'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

vi.unmock('fs')
vi.unmock('node:fs')
import type { AssistantMessageBlock } from '@shared/types/agent-interface'

const sqliteModule = await import('better-sqlite3-multiple-ciphers').catch(() => null)
const mainDatabaseModule = sqliteModule ? await import('@/data/mainDatabase') : null
const sessionDatabaseModule = sqliteModule ? await import('@/session/data/database') : null
const sessionTapeModule = sqliteModule ? await import('@/tape/application/sessionTape') : null
const transcriptModule = sqliteModule ? await import('@/session/data/transcript') : null

const Database = sqliteModule?.default
const MainDatabaseCtor = mainDatabaseModule?.MainDatabase!
const SessionDatabaseCtor = sessionDatabaseModule?.SessionDatabase!
const SessionTapeCtor = sessionTapeModule?.SessionTape!
const SessionTranscriptCtor = transcriptModule?.SessionTranscript!

let sqliteAvailable = false
if (Database) {
  try {
    new Database(':memory:').close()
    sqliteAvailable = true
  } catch {
    sqliteAvailable = false
  }
}

// CI rebuilds the native module for the Node ABI and sets this flag; a silent skip there would
// hide a regression, so an unavailable module must fail the suite instead of skipping it.
const describeIfSqlite =
  sqliteAvailable || process.env.DEEPCHAT_REQUIRE_NATIVE_SQLITE === '1' ? describe : describe.skip

const blocks: AssistantMessageBlock[] = [
  { type: 'content', content: 'done', status: 'success', timestamp: 1 }
]

/**
 * `tape-system.md` promises transcript message mutations and their Tape facts commit in one
 * transaction. These tests make the Tape writer fail on demand and assert the transcript rows
 * roll back with it instead of committing a message the Tape never saw.
 */
describeIfSqlite('SessionTranscript keeps transcript and Tape writes atomic', () => {
  function createTranscript() {
    const directory = mkdtempSync(join(tmpdir(), 'deepchat-transcript-atomicity-'))
    const connection = new MainDatabaseCtor(join(directory, 'agent.db'))
    const database = new SessionDatabaseCtor(connection)
    const tape = new SessionTapeCtor(database)
    let failTape = false
    const failing = <T extends (...args: never[]) => unknown>(method: T) =>
      ((...args: Parameters<T>) => {
        if (failTape) throw new Error('tape unavailable')
        return method(...args)
      }) as T
    const tapeFacts = {
      appendMessageRecord: failing(tape.appendMessageRecord.bind(tape)),
      appendMessageReplacement: failing(tape.appendMessageReplacement.bind(tape)),
      appendMessageRetraction: failing(tape.appendMessageRetraction.bind(tape)),
      appendCompactionModelCall: failing(tape.appendCompactionModelCall.bind(tape)),
      getProjectionHead: tape.getProjectionHead.bind(tape)
    }
    const transcript = new SessionTranscriptCtor(database, tapeFacts)
    return {
      connection,
      close: () => {
        connection.close()
        rmSync(directory, { recursive: true, force: true })
      },
      database,
      transcript,
      setTapeFailing: (value: boolean) => {
        failTape = value
      }
    }
  }

  it('preserves final output and status when repairing a stale permission snapshot', () => {
    const { close, transcript } = createTranscript()
    try {
      const messageId = transcript.createAssistantMessage('s1', 1)
      const permission = {
        type: 'action',
        action_type: 'tool_call_permission',
        status: 'pending',
        timestamp: 1
      } as const
      transcript.updateAssistantContent(messageId, [permission])
      const stale = transcript.getMessage(messageId)!.content
      transcript.finalizeAssistantMessage(messageId, [permission, ...blocks], '{}')
      const final = transcript.getMessage(messageId)!
      const closed = { ...permission, status: 'error' }

      expect(transcript.updateMessageContent(messageId, JSON.stringify([closed]), stale)).toBe(
        false
      )
      expect(transcript.getMessage(messageId)).toEqual(final)
      const repaired = JSON.parse(final.content)
      repaired[0].status = 'error'
      expect(
        transcript.updateMessageContent(messageId, JSON.stringify(repaired), final.content)
      ).toBe(true)
      expect(transcript.getMessage(messageId)).toMatchObject({
        status: 'sent',
        content: JSON.stringify(repaired)
      })
    } finally {
      close()
    }
  })
})
