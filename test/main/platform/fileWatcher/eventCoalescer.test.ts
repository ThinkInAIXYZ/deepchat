import path from 'node:path'
import { describe, expect, it } from 'vitest'
import { coalesceWatcherEvents } from '../../../../src/main/platform/fileWatcher/eventCoalescer'

describe('coalesceWatcherEvents', () => {
  it('keeps parent deletes and drops duplicate child deletes', () => {
    const root = path.join('/tmp', 'work')
    expect(
      coalesceWatcherEvents([
        { type: 'delete', path: path.join(root, 'dir', 'nested.ts') },
        { type: 'delete', path: path.join(root, 'dir') }
      ])
    ).toEqual([{ type: 'delete', path: path.join(root, 'dir') }])
  })
})
