import { describe, expect, it } from 'vitest'
import { disambiguateWorkspaceLabels } from '@shared/utils/workspaceLabels'

describe('disambiguateWorkspaceLabels', () => {
  it('appends the immediate parent for duplicate labels only', () => {
    const overrides = disambiguateWorkspaceLabels([
      { id: '/work/team-a/app', label: 'app' },
      { id: '/work/archive/app', label: 'app' },
      { id: '/work/design', label: 'design' }
    ])

    expect(overrides.get('/work/team-a/app')).toBe('app · team-a')
    expect(overrides.get('/work/archive/app')).toBe('app · archive')
    expect(overrides.has('/work/design')).toBe(false)
  })

  it('keeps a parentless duplicate on its compact label', () => {
    const overrides = disambiguateWorkspaceLabels([
      { id: '/app', label: 'app' },
      { id: '/work/app', label: 'app' }
    ])

    expect(overrides.has('/app')).toBe(false)
    expect(overrides.get('/work/app')).toBe('app · work')
  })
})
