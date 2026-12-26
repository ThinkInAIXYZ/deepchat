import { expect, it, vi } from 'vitest'
import { DimScopes, type DimScopeDescription } from '@/agent/dim/scopes'
import type { DimPluginClient } from '@/agent/dim/pluginClient'
import { dimDatabase } from './fixtures/database'

const description = (sessionId: string, parentSessionId: string | null): DimScopeDescription => ({
  sessionId,
  origin: parentSessionId ? 'internal' : 'client',
  parentSessionId,
  cwd: '/workspace',
  model: { providerId: 'provider', modelId: 'model' },
  role: parentSessionId ? 'member' : 'leader',
  tools: null,
  title: null,
  titleRevision: '0'
})
const request = {
  sessionId: 'child',
  turnId: 'turn',
  requestId: 'request',
  through: '18446744073709551614',
  providerId: 'provider',
  modelId: 'model',
  query: 'task'
}

it('authorizes native descendants from stored parentage and the actual request branch', async () => {
  const { data, sqlite } = dimDatabase()
  try {
    const root = data.dimSessionBindingsTable.bind('desktop', 'root')
    const call = vi.fn(async (method: string, params: { sessionId: string }) => {
      if (method === 'deepchat.storage.scope')
        return description(params.sessionId, params.sessionId === 'child' ? 'root' : null)
      return {
        branchId: 'work',
        through: '18446744073709551615',
        sequence: '18446744073709551615',
        inputQuery: 'accepted task',
        hookPrompt: 'accepted task',
        hookPromptTooLarge: false,
        promptInputId: 'accepted-input',
        promptFreshInStep: true
      }
    })
    const scopes = new DimScopes({
      database: data,
      host: { start: async () => ({ call }) as unknown as DimPluginClient }
    })
    const authorized = await scopes.context(request, new AbortController().signal)
    expect(authorized.binding).toEqual(root)
    expect(authorized.ref).toEqual({ sessionId: 'child', branchId: 'work' })
    expect(authorized.acceptedInput).toEqual({
      query: 'accepted task',
      hookPrompt: 'accepted task',
      hookPromptTooLarge: false,
      promptInputId: 'accepted-input',
      promptFreshInStep: true
    })
    expect(call).toHaveBeenLastCalledWith('session.deepchat_scope.frame', {
      sessionId: 'child',
      turnId: 'turn',
      requestId: 'request',
      ownedScopes: [{ sessionId: 'root', branchId: 'main', generation: 1 }]
    })
    data.dimSessionBindingsTable.delete('desktop')
    expect(() => authorized.assertCurrent()).toThrow('replaced desktop scope')
  } finally {
    sqlite.close()
  }
})
