import { expect, it, vi } from 'vitest'
import { DimSkillContext } from '@/agent/dim/skillContext'

const catalog = () => ({
  publish: vi.fn(async () => ({ path: '/native/skills.json', catalogHash: 'hash', fileId: 'file' }))
})

it('offers only the authorized private catalog for native on-demand loading without reading bodies', async () => {
  const metadata = vi.fn(async () => [
    {
      name: 'private',
      description: 'Private instructions',
      path: '/private/SKILL.md',
      skillRoot: '/private'
    }
  ])
  const view = vi.fn()
  const context = new DimSkillContext({
    catalog: catalog(),
    session: () => ({ agentId: 'private', projectDir: '/project' }),
    skills: { getActiveSkills: async () => [], getMetadataList: metadata, viewSkillForAgent: view }
  })
  const result = await context.contribute(
    { sessionId: 'session' } as never,
    new AbortController().signal
  )
  expect(result.messages).toEqual([
    { role: 'user', content: expect.stringContaining('/native/skills.json') }
  ])
  expect(result.messages[0].content).toContain('dim read')
  expect(metadata).toHaveBeenCalledWith('private', { conversationId: 'session' })
  expect(result.receipts).toEqual([
    expect.objectContaining({ source: 'deepchat/skills', selected: [] })
  ])
  expect(view).not.toHaveBeenCalled()
})
