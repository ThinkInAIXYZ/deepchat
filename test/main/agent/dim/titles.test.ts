import { EventEmitter } from 'node:events'
import { expect, it, vi } from 'vitest'
import { DimTitles } from '@/agent/dim/titles'
import type { DimRuntimeSupervisor } from '@/agent/dim/runtimeSupervisor'
import { dimDatabase } from './fixtures/database'

function fixture() {
  const database = dimDatabase()
  database.data.newSessionsTable.create('product', 'agent', 'Placeholder', null)
  const binding = database.data.dimSessionBindingsTable.bind('product', 'native')
  let title = 'Native auto title'
  const call = vi.fn(async () => ({
    sessionId: 'native',
    title: { text: title, source: 'auto' },
    titleRevision: '9007199254740993'
  }))
  const observer = Object.assign(new EventEmitter(), {
    call: vi.fn(async () => ({})),
    close: vi.fn()
  })
  const host = {
    start: async () => ({ call }),
    openConnection: async () => observer
  } as unknown as DimRuntimeSupervisor
  const project = vi.fn((id: string, title: string) =>
    database.data.newSessionsTable.update(id, { title })
  )
  const titles = new DimTitles({ database: database.data, host, project })
  return {
    ...database,
    binding,
    call,
    observer,
    project,
    titles,
    host,
    setTitle: (value: string) => {
      title = value
    }
  }
}

it('subscribes before reading metadata and refreshes only its owner notices, with disposal', async () => {
  const { data, sqlite, binding, call, observer, titles, setTitle } = fixture()
  try {
    await titles.open(binding)
    expect(observer.call).toHaveBeenCalledWith('session.attach', { sessionId: 'native' })
    expect(data.newSessionsTable.get('product')?.title).toBe('Native auto title')
    setTitle('Native changed title')
    observer.emit('notification', {
      method: 'session.notice',
      params: { sessionId: 'other', source: 'SessionStore', kind: 'title' }
    })
    expect(call).toHaveBeenCalledTimes(1)
    observer.emit('notification', {
      method: 'session.notice',
      params: { sessionId: 'native', source: 'SessionStore', kind: 'title' }
    })
    await vi.waitFor(() =>
      expect(data.newSessionsTable.get('product')?.title).toBe('Native changed title')
    )
    await titles.close('product')
    expect(observer.close).toHaveBeenCalledOnce()
    observer.emit('notification', {
      method: 'session.notice',
      params: { sessionId: 'native', source: 'SessionStore', kind: 'title' }
    })
    expect(call).toHaveBeenCalledTimes(2)
  } finally {
    await titles.close('product')
    sqlite.close()
  }
})
