import { expect, it } from 'vitest'
import { AcpSessionPersistence } from '@/agent/acp/runtime/acpSessionPersistence'
import { AgentDatabase } from '@/agent/data/database'
import { ProjectDatabase } from '@/project/data/database'
import { dimDatabase } from '../dim/fixtures/database'

it('keeps ACP turns on disconnect and removes them when deleting a conversation', async () => {
  const { data, sqlite } = dimDatabase()
  const database = new AgentDatabase(data)
  const sessions = new AcpSessionPersistence(database, data, new ProjectDatabase(data))
  try {
    sqlite.exec(database.acpSessionsTable.getCreateTableSQL())
    sqlite.exec(database.acpTurnsTable.getCreateTableSQL())
    for (const conversationId of ['a', 'b']) {
      await database.upsertAcpSession(conversationId, 'agent', {
        sessionId: conversationId,
        status: 'active'
      })
      await database.startAcpTurn({
        id: conversationId,
        acpSessionId: conversationId,
        conversationId,
        startedAt: 1
      })
    }

    await sessions.clearSession('a', 'agent')
    expect(database.acpTurnsTable.get('a')).not.toBeNull()
    await sessions.deleteSessions('a')

    expect(await database.getAcpSession('a', 'agent')).toBeNull()
    expect(database.acpTurnsTable.get('a')).toBeNull()
    expect(database.acpTurnsTable.get('b')).not.toBeNull()
  } finally {
    sqlite.close()
  }
})
