import { describe, expect, it } from 'vitest'
import {
  getSettingsNavigationItems,
  getSettingsRouteItems,
  resolveSettingsNavigationPath
} from '@shared/settingsNavigation'

describe('settings navigation helpers', () => {
  it('keeps plugin settings route available but hidden from settings sidebar', () => {
    expect(
      getSettingsRouteItems('darwin', 'arm64').some((item) => item.routeName === 'settings-plugins')
    ).toBe(true)
    expect(
      getSettingsNavigationItems('darwin', 'arm64').some(
        (item) => item.routeName === 'settings-plugins'
      )
    ).toBe(false)
    expect(
      getSettingsNavigationItems('win32', 'x64').some(
        (item) => item.routeName === 'settings-plugins'
      )
    ).toBe(false)
    expect(
      getSettingsNavigationItems('win32', 'arm64').some(
        (item) => item.routeName === 'settings-plugins'
      )
    ).toBe(false)
    expect(
      getSettingsNavigationItems('linux', 'x64').some(
        (item) => item.routeName === 'settings-plugins'
      )
    ).toBe(false)
    expect(resolveSettingsNavigationPath('settings-plugins', undefined, 'darwin', 'arm64')).toBe(
      '/plugins'
    )
  })
})
