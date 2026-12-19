import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createAppSettingsRoutes } from '@/app/settingsRoutes'
import { createDimShellSettings } from '@/agent/dim/execShell'
import { CommandShellService } from '@/agent/shared/process/commandShellService'
import { createRendererRouteContext } from '@/routes/routeRegistry'
import type { AgentCommandShellConfig } from '@shared/commandShell'

vi.unmock('node:fs')
vi.unmock('fs')

const shells = [
  { name: 'cmd', executablePath: 'C:\\Windows\\System32\\cmd.exe' },
  { name: 'pwsh', executablePath: 'C:\\PowerShell\\7\\pwsh.exe' },
  { name: 'windows-powershell', executablePath: 'C:\\Windows\\PowerShell\\powershell.exe' },
  { name: 'git-bash', executablePath: 'C:\\Git\\bin\\bash.exe' },
  { name: 'git-bash', executablePath: 'D:\\Tools\\Git\\bin\\bash.exe' },
  { name: 'wsl', executablePath: 'D:\\Windows\\System32\\wsl.exe' }
]

let root: string
function setup(identity = 'deepchat-bash:5.2:msys') {
  const file = path.join(root, 'dim', 'exec-shell.json')
  fs.mkdirSync(path.dirname(file))
  fs.writeFileSync(file, JSON.stringify({ version: 1, executablePath: shells[0].executablePath }))
  const call = vi.fn(async (method, params) => {
    if (method === 'host.exec_shell.update') {
      const { expectedRevision: _, ...selection } = params
      fs.writeFileSync(file, JSON.stringify({ version: 1, ...selection }))
    }
    return { revision: fs.existsSync(file) ? 'rev' : 'absent', shells }
  })
  const start = vi.fn(async () => ({ call }))
  const publishEvent = vi.fn()
  const recordActivity = vi.fn()
  const get = vi.fn()
  const set = vi.fn()
  const runCommand = vi.fn(async (_file: string, args: readonly string[]) => ({
    stdout: args[0] === '--version' ? 'GNU bash' : identity,
    stderr: ''
  }))
  const commandShell = new CommandShellService({
    settings: { get, set },
    windowsShell: createDimShellSettings({ start } as never, root),
    getEnvironment: () => ({}),
    statFile: (file) => (file.includes('missing') ? null : ({} as fs.Stats)),
    runCommand
  })
  const routes = createAppSettingsRoutes({
    commandShell,
    recordActivity,
    publishEvent
  } as never)
  const context = createRendererRouteContext(1, 1)
  const save = (config: AgentCommandShellConfig) =>
    routes.get('settings.commandShell.update')!({ config }, context)
  const read = () => routes.get('settings.commandShell.get')!({}, context)
  return {
    file,
    commandShell,
    start,
    call,
    get,
    set,
    read,
    save,
    publishEvent,
    recordActivity,
    runCommand
  }
}

describe('Windows command shell settings', () => {
  const platform = Object.getOwnPropertyDescriptor(process, 'platform')!
  beforeEach(() => {
    root = fs.mkdtempSync(path.join(os.tmpdir(), 'dim-shell-'))
    Object.defineProperty(process, 'platform', { configurable: true, value: 'win32' })
  })
  afterEach(() => {
    Object.defineProperty(process, 'platform', platform)
    fs.rmSync(root, { recursive: true, force: true })
  })

  it.each([
    [{ preference: 'powershell-core' }, shells[1].executablePath, 'pwsh.exe'],
    [
      { preference: 'git-bash', gitBashExecutableOverride: 'D:/Portable Git/bin/bash.exe' },
      'D:\\Portable Git\\bin\\bash.exe',
      'D:\\Portable Git\\bin\\bash.exe'
    ]
  ] as const)(
    'migrates %j once for Settings, ACP and the native host',
    async (config, executablePath, executable) => {
      const { file, commandShell, get, set, call, read, save, runCommand } = setup()
      fs.unlinkSync(file)
      get.mockReturnValue(config)
      if (config.preference === 'powershell-core') {
        runCommand.mockResolvedValue({ stdout: 'deepchat-pwsh:7.4.0', stderr: '' })
      }

      await commandShell.migrateWindowsShell()
      await expect(read()).resolves.toEqual({ config })
      await expect(commandShell.resolveForTurn('acp')).resolves.toMatchObject({
        profile: config.preference,
        executable
      })
      expect(call).toHaveBeenLastCalledWith(
        'host.exec_shell.update',
        expect.objectContaining({
          expectedRevision: 'absent',
          executablePath
        })
      )
      expect(JSON.parse(fs.readFileSync(file, 'utf8')).executablePath).toBe(executablePath)
      expect(set).not.toHaveBeenCalled()

      await save({ preference: 'auto' })
      await commandShell.migrateWindowsShell()
      await expect(read()).resolves.toEqual({ config: { preference: 'auto' } })
      expect(call).toHaveBeenCalledTimes(4)
    }
  )

  it('keeps a newer host selection made during migration', async () => {
    const { file, commandShell, get, start, call, read } = setup()
    fs.unlinkSync(file)
    get.mockReturnValue({ preference: 'powershell-core' })
    start.mockImplementationOnce(async () => {
      fs.writeFileSync(
        file,
        JSON.stringify({ version: 1, executablePath: shells[0].executablePath })
      )
      return { call }
    })
    await commandShell.migrateWindowsShell()
    expect(call).toHaveBeenCalledOnce()
    await expect(read()).resolves.toEqual({ config: { preference: 'cmd' } })
  })

  it.each(['{', JSON.stringify({ version: 1, executablePath: 'unknown.exe' })])(
    'keeps ACP usable when Settings cannot read %s',
    async (contents) => {
      const { file, commandShell, read } = setup()
      fs.writeFileSync(file, contents)
      await expect(read()).rejects.toThrow()
      await expect(commandShell.resolveForTurn('acp')).resolves.toMatchObject({ profile: 'cmd' })
      expect(fs.readFileSync(file, 'utf8')).toBe(contents)
    }
  )

  it('starts WSL on refresh only while it is selected', async () => {
    const runCommand = vi.fn(async (file: string) => ({
      stdout: file.endsWith('wsl.exe') ? 'DEEPCHAT_WSL:Ubuntu' : '',
      stderr: ''
    }))
    const settings = { get: vi.fn(), set: vi.fn() }
    const commandShell = new CommandShellService({
      settings,
      getEnvironment: () => ({ SystemRoot: 'C:\\Windows' }),
      statFile: (file) => (file.endsWith('wsl.exe') ? ({} as fs.Stats) : null),
      runCommand
    })
    const routes = createAppSettingsRoutes({ commandShell } as never)
    const context = createRendererRouteContext(1, 1)
    const refresh = () =>
      routes.get('settings.commandShell.check')!({ forceRefresh: true }, context)
    for (const preference of ['git-bash', 'auto', 'cmd']) {
      settings.get.mockReturnValue({ preference })
      await expect(refresh()).resolves.toMatchObject({ wsl: { available: false } })
    }
    const probes = () => runCommand.mock.calls.filter(([file]) => file.endsWith('wsl.exe'))
    expect(probes()).toHaveLength(0)
    settings.get.mockReturnValue({ preference: 'wsl' })
    await expect(refresh()).resolves.toMatchObject({
      wsl: { available: true, distribution: 'Ubuntu' }
    })
    expect(probes()).toHaveLength(1)
  })

  it.each([
    [{ preference: 'wsl' }, shells[5]],
    [{ preference: 'wsl', gitBashExecutableOverride: 'D:\\Git\\bin\\bash.exe' }, shells[5]],
    [{ preference: 'powershell-core' }, shells[1]],
    [{ preference: 'windows-powershell' }, shells[2]],
    [{ preference: 'cmd' }, shells[0]],
    [{ preference: 'git-bash' }, shells[3]],
    [{ preference: 'git-bash', gitBashExecutableOverride: 'd:/tools/Git/bin/bash.exe' }, shells[4]],
    [{ preference: 'auto' }, undefined]
  ] as const)('saves %j in a single revision-checked dim write', async (config, choice) => {
    const { start, call, set, save, read } = setup()
    await expect(read()).resolves.toEqual({ config: { preference: 'cmd' } })
    expect(start).not.toHaveBeenCalled()
    await expect(save(config)).resolves.toEqual({ config })
    expect(start).toHaveBeenCalledOnce()
    expect(call.mock.calls).toStrictEqual([
      ['host.exec_shell.get'],
      [
        'host.exec_shell.update',
        {
          expectedRevision: 'rev',
          ...('gitBashExecutableOverride' in config
            ? { gitBashExecutableOverride: config.gitBashExecutableOverride }
            : {}),
          ...(choice ? { executablePath: choice.executablePath } : {})
        }
      ]
    ])
    expect(set).not.toHaveBeenCalled()
    await expect(read()).resolves.toEqual({ config })
  })

  it.each([
    ['powershell-core', 'Execution shell preference changed'],
    ['wsl', 'The default distribution is unavailable']
  ] as const)(
    'does not publish or save a pending or rejected %s update',
    async (preference, reason) => {
      const { call, set, save, read, publishEvent, recordActivity } = setup()
      const update = Promise.withResolvers<never>()
      call.mockResolvedValueOnce({ revision: 'rev', shells }).mockReturnValueOnce(update.promise)
      const result = save({ preference }).catch((error: Error) => error)
      await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(2))
      expect(set).not.toHaveBeenCalled()
      update.reject(new Error(reason))
      await expect(result).resolves.toMatchObject({ message: reason })
      await expect(read()).resolves.toEqual({ config: { preference: 'cmd' } })
      expect(publishEvent).not.toHaveBeenCalled()
      expect(recordActivity).not.toHaveBeenCalled()
    }
  )

  it('rejects a missing WSL candidate without replacing the preference', async () => {
    const { call, save, set } = setup()
    call.mockResolvedValue({ revision: 'rev', shells: shells.slice(0, -1) })
    await expect(save({ preference: 'wsl' })).rejects.toThrow(/unavailable/i)
    expect(call).toHaveBeenCalledOnce()
    expect(set).not.toHaveBeenCalled()
  })

  it('validates and saves a Git Bash override outside the discovered shells', async () => {
    const { call, save, set, runCommand } = setup()
    const config = {
      preference: 'git-bash',
      gitBashExecutableOverride: 'D:/Portable Git/bin/bash.exe'
    } as const
    const executablePath = 'D:\\Portable Git\\bin\\bash.exe'
    call.mockResolvedValue({ revision: 'rev', shells: [] })
    await expect(save(config)).resolves.toEqual({ config })
    expect(runCommand.mock.calls.map(([file, args]) => [file, args[0]])).toEqual([
      [executablePath, '--version'],
      [executablePath, '-c']
    ])
    expect(call).toHaveBeenLastCalledWith('host.exec_shell.update', {
      expectedRevision: 'rev',
      gitBashExecutableOverride: config.gitBashExecutableOverride,
      executablePath
    })
    expect(set).not.toHaveBeenCalled()
  })

  it.each([
    ['C:\\missing\\bash.exe', 'deepchat-bash:5.2:msys'],
    ['relative\\bash.exe', 'deepchat-bash:5.2:msys'],
    ['C:\\Git\\bin\\sh.exe', 'deepchat-bash:5.2:msys'],
    ['C:\\Git\\bin\\bash.exe', 'deepchat-bash:5.2:linux-gnu'],
    ['C:\\Git\\bin\\bash.exe', 'deepchat-bash:5.2:cygwin:Cygwin']
  ])(
    'rejects invalid overrides (%s, %s) even with a discovered Git Bash',
    async (path, identity) => {
      const { call, save, set, publishEvent, recordActivity } = setup(identity)
      await expect(
        save({ preference: 'git-bash', gitBashExecutableOverride: path })
      ).rejects.toThrow(/unavailable/i)
      expect(call).not.toHaveBeenCalledWith('host.exec_shell.update', expect.anything())
      expect(set).not.toHaveBeenCalled()
      expect(publishEvent).not.toHaveBeenCalled()
      expect(recordActivity).not.toHaveBeenCalled()
    }
  )
})
