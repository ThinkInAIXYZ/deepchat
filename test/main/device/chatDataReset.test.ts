import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import fs, {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync
} from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { app } from 'electron'
import { DeviceService } from '@/device'
import { createDimShellSettings } from '@/agent/dim/execShell'
import { CommandShellService } from '@/agent/shared/process/commandShellService'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')

const state = vi.hoisted(() => ({ userData: '' }))
vi.mock('electron', () => ({
  app: { getPath: () => state.userData, relaunch: vi.fn(), exit: vi.fn() },
  dialog: { showMessageBoxSync: vi.fn(), showOpenDialog: vi.fn() }
}))
vi.mock('@/lib/svgSanitizer', () => ({ svgSanitizer: { sanitize: vi.fn() } }))

beforeEach(() => {
  vi.useFakeTimers()
  state.userData = mkdtempSync(path.join(tmpdir(), 'deepchat-reset-'))
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.clearAllMocks()
  vi.useRealTimers()
  rmSync(state.userData, { recursive: true, force: true })
})

it('removes native conversations and legacy copies with chat data', async () => {
  for (const file of [
    'app_db/agent.db',
    'app_db/agent.db.legacy-encrypted.1.id.bak',
    'app_db/chat.db',
    'app_db/KnowledgeBase/catalog.db',
    'dim/rust/dimcode.sqlite',
    '.dim-restore-abc/dim/rust/dimcode.sqlite',
    '.sync-import-abc/agent.db',
    '.dim-replica-import.json',
    'sync-import-recovery.json',
    'database-security.json',
    'app-settings.json'
  ]) {
    mkdirSync(path.dirname(path.join(state.userData, file)), { recursive: true })
    writeFileSync(path.join(state.userData, file), 'data')
  }
  const reset = new DeviceService().resetDataByType('chat')
  await vi.advanceTimersByTimeAsync(1000)
  await reset
  expect(readdirSync(path.join(state.userData, 'app_db'))).toEqual(['KnowledgeBase'])
  expect(readdirSync(state.userData).sort()).toEqual(['app-settings.json', 'app_db'])
})

it('rejects a config reset without restarting if the shell file cannot be removed', async () => {
  const shell = path.join(state.userData, 'dim', 'exec-shell.json')
  mkdirSync(path.dirname(shell))
  const current = JSON.stringify({ version: 1, executablePath: 'C:\\Windows\\System32\\cmd.exe' })
  writeFileSync(shell, current)
  const failure = new Error('shell file is locked')
  vi.spyOn(fs, 'unlinkSync').mockImplementationOnce(() => {
    throw failure
  })

  const reset = new DeviceService().resetDataByType('config')
  vi.advanceTimersByTime(1000)
  await expect(reset).rejects.toBe(failure)
  expect(readFileSync(shell, 'utf8')).toBe(current)
  expect(app.relaunch).not.toHaveBeenCalled()
  expect(app.exit).not.toHaveBeenCalled()
})

it('continues a config reset when another config file cannot be removed', async () => {
  mkdirSync(path.join(state.userData, 'dim'))
  const blocked = path.join(state.userData, 'mcp-settings.json')
  const model = path.join(state.userData, 'model-config.json')
  mkdirSync(blocked)
  writeFileSync(model, '{}')

  const reset = new DeviceService().resetDataByType('config')
  await vi.advanceTimersByTimeAsync(1000)
  await reset
  expect(existsSync(blocked)).toBe(true)
  expect(existsSync(model)).toBe(false)
  expect(app.relaunch).toHaveBeenCalledOnce()
})

it.each(['config', 'chat'] as const)(
  'restores the expected Windows shell after %s reset',
  async (type) => {
    const desktop = path.join(state.userData, 'app-settings.json')
    const dim = path.join(state.userData, 'dim')
    const shell = path.join(dim, 'exec-shell.json')
    const current = JSON.stringify({ version: 1, executablePath: 'C:\\Windows\\System32\\cmd.exe' })
    mkdirSync(path.join(dim, 'rust'), { recursive: true })
    writeFileSync(path.join(dim, 'rust', 'dimcode.sqlite'), 'chat')
    writeFileSync(desktop, JSON.stringify({ agentCommandShell: { preference: 'powershell-core' } }))
    writeFileSync(shell, current)

    const reset = new DeviceService().resetDataByType(type)
    await vi.advanceTimersByTimeAsync(1000)
    await reset

    const legacy = existsSync(desktop)
      ? JSON.parse(readFileSync(desktop, 'utf8')).agentCommandShell
      : undefined
    const start = vi.fn()
    const service = new CommandShellService({
      settings: { get: vi.fn().mockReturnValue(legacy), set: vi.fn() },
      getPlatform: () => 'win32',
      windowsShell: createDimShellSettings({ start }, state.userData)
    })
    if (type === 'config') {
      expect(legacy).toBeUndefined()
      expect(existsSync(shell)).toBe(false)
      expect(readFileSync(path.join(dim, 'rust', 'dimcode.sqlite'), 'utf8')).toBe('chat')
    } else {
      expect(legacy).toEqual({ preference: 'powershell-core' })
      expect(readdirSync(dim)).toEqual(['exec-shell.json'])
      expect(readFileSync(shell, 'utf8')).toBe(current)
    }
    await service.migrateWindowsShell()
    expect(start).not.toHaveBeenCalled()
    expect(service.getConfig()).toEqual({ preference: type === 'chat' ? 'cmd' : 'auto' })
  }
)
