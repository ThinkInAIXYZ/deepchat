import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { app, nativeTheme } from 'electron'
import { startMainProcess } from '@/app/mainProcess'
import { SplashWindow } from '@/app/splashWindow'
import { StartupWorkloadCoordinator } from '@/app/startupWorkloadCoordinator'
import { SyncImportRecovery } from '@/sync/importRecovery'

vi.unmock('fs')
vi.unmock('node:fs')
vi.mock('electron', async (importOriginal) => {
  const electron = await importOriginal<typeof import('electron')>()
  const app = { ...electron.app, quit: vi.fn() }
  return {
    ...electron,
    app,
    nativeTheme: { themeSource: 'system' },
    default: { ...electron.default, app }
  }
})
vi.mock('@electron-toolkit/utils', () => ({
  is: { dev: false },
  electronApp: { setAppUserModelId: vi.fn() }
}))
vi.mock('@/app/composition', () => ({ createMainProcessControl: vi.fn() }))
vi.mock('@/logging', () => ({ setMainLoggingEnabled: vi.fn() }))

let profile: string
const onSplashCreate = vi.fn()
const onUnlock = vi.fn()

beforeEach(async () => {
  profile = await mkdtemp(path.join(os.tmpdir(), 'deepchat-startup-theme-'))
  vi.spyOn(app, 'getPath').mockReturnValue(profile)
  await writeFile(
    path.join(profile, 'database-security.json'),
    JSON.stringify({ metadata: { enabled: true, passwordStorage: 'manual' } })
  )
  nativeTheme.themeSource = 'system'
  vi.spyOn(SplashWindow.prototype, 'create').mockImplementation(async () => {
    onSplashCreate(nativeTheme.themeSource)
  })
  vi.spyOn(SplashWindow.prototype, 'showDatabaseUnlockProgress').mockImplementation(() => {})
  vi.spyOn(SplashWindow.prototype, 'requestDatabaseUnlock').mockImplementation(async () => {
    onUnlock(nativeTheme.themeSource)
    return null
  })
})

afterEach(async () => {
  vi.restoreAllMocks()
  onSplashCreate.mockClear()
  onUnlock.mockClear()
  await rm(profile, { recursive: true, force: true })
})

function startUntilUnlockCanceled() {
  return expect(
    startMainProcess(new StartupWorkloadCoordinator(), 'startup-theme', vi.fn())
  ).rejects.toThrow('Database unlock canceled')
}

it.each([
  ['dark', 'dark'],
  ['light', 'light'],
  ['system', 'system'],
  [undefined, 'system'],
  ['unknown', 'system']
])('applies %s at splash creation and manual unlock', async (stored, expected) => {
  await writeFile(path.join(profile, 'app-settings.json'), JSON.stringify({ appTheme: stored }))
  await startUntilUnlockCanceled()
  expect(onSplashCreate).toHaveBeenCalledExactlyOnceWith(expected)
  expect(onUnlock).toHaveBeenCalledExactlyOnceWith(expected)
})

it.each([false, true])(
  'recovers the import before unlock when early splash creation failure is %s',
  async (splashFails) => {
    await mkdir(path.join(profile, 'app_db'))
    const settings = path.join(profile, 'app-settings.json')
    await writeFile(settings, JSON.stringify({ appTheme: 'dark' }))
    await SyncImportRecovery.begin(profile)
    await writeFile(settings, JSON.stringify({ appTheme: 'light' }))
    if (splashFails) {
      vi.mocked(SplashWindow.prototype.create).mockRejectedValueOnce(
        new Error('Window unavailable')
      )
    }
    await startUntilUnlockCanceled()
    expect(onSplashCreate.mock.calls[0]).toEqual([splashFails ? 'dark' : 'system'])
    expect(onUnlock).toHaveBeenCalledExactlyOnceWith('dark')
    await expect(SyncImportRecovery.hasPending(profile)).resolves.toBe(false)
  }
)
