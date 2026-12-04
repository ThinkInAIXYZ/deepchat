import {
  chmod,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readlink,
  rm,
  symlink,
  writeFile
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { CliLauncherService } from '@/cli/launcherService'

const temporaryDirectories: string[] = []
const supportsPosixFilesystemSemantics = process.platform !== 'win32'
const posixIt = it.skipIf(!supportsPosixFilesystemSemantics)

async function createFixture(platform: NodeJS.Platform = 'darwin') {
  const root = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-launcher-'))
  temporaryDirectories.push(root)
  const homeDirectory = path.join(root, 'home')
  const userDataDirectory = path.join(root, 'user-data')
  const localAppDataDirectory = path.join(root, 'local-app-data')
  const appRoot = platform === 'darwin' ? path.join(root, 'Contents') : root
  const cliDirectory = path.join(appRoot, 'resources', 'app.asar.unpacked', 'cli')
  await mkdir(homeDirectory, { recursive: true })
  await mkdir(userDataDirectory, { recursive: true })
  await mkdir(cliDirectory, { recursive: true })
  await writeFile(path.join(cliDirectory, 'deepchat'), '#!/bin/sh\n', { mode: 0o755 })
  await writeFile(path.join(cliDirectory, 'deepchat.cmd'), '@echo off\r\n')
  await writeFile(path.join(cliDirectory, 'deepchat.mjs'), 'console.log("deepchat")\n')
  const electronHost =
    platform === 'darwin'
      ? path.join(appRoot, 'MacOS', 'DeepChat')
      : platform === 'win32'
        ? path.join(appRoot, 'DeepChat.exe')
        : path.join(appRoot, 'deepchat')
  await mkdir(path.dirname(electronHost), { recursive: true })
  await writeFile(electronHost, 'fixture electron\n', { mode: 0o755 })
  let currentCliDirectory: string | null = cliDirectory
  const service = new CliLauncherService({
    platform,
    homeDirectory,
    userDataDirectory,
    localAppDataDirectory,
    environmentPath:
      platform === 'win32'
        ? `${path.join(localAppDataDirectory, 'Microsoft', 'WindowsApps')};C:\\Windows\\System32`
        : '/usr/bin:/bin',
    shell: '/bin/zsh',
    resolveCliDirectory: () => currentCliDirectory
  })
  return {
    root,
    homeDirectory,
    userDataDirectory,
    localAppDataDirectory,
    cliDirectory,
    electronHost,
    service,
    setCliDirectory: (directory: string | null) => {
      currentCliDirectory = directory
    }
  }
}

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe('CliLauncherService', () => {
  it('prefers the Linux deepchat.bin host over the --no-sandbox wrapper', async () => {
    const fixture = await createFixture('linux')
    const wrapper = path.join(path.dirname(fixture.electronHost), 'deepchat')
    const electronHost = path.join(path.dirname(fixture.electronHost), 'deepchat.bin')
    await writeFile(wrapper, '#!/bin/sh\nexec "$0.bin" --no-sandbox "$@"\n', { mode: 0o755 })
    await writeFile(electronHost, 'real electron\n', { mode: 0o755 })

    await expect(fixture.service.ensureInstalled()).resolves.toMatchObject({
      state: 'installed'
    })
    const command = await readFile(
      path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat'),
      'utf8'
    )
    expect(command).toContain(`electron_host='${electronHost}'`)
    expect(command).not.toContain(`electron_host='${wrapper}'`)
  })

  it('uses platform defaults when GUI startup has no shell environment', async () => {
    const macFixture = await createFixture()
    const macService = new CliLauncherService({
      platform: 'darwin',
      homeDirectory: macFixture.homeDirectory,
      userDataDirectory: macFixture.userDataDirectory,
      environmentPath: '/usr/bin:/bin',
      resolveCliDirectory: () => macFixture.cliDirectory
    })
    await expect(macService.ensureInstalled()).resolves.toMatchObject({
      shellConfigPath: path.join(macFixture.homeDirectory, '.zprofile')
    })

    const linuxFixture = await createFixture('linux')
    const linuxService = new CliLauncherService({
      platform: 'linux',
      homeDirectory: linuxFixture.homeDirectory,
      userDataDirectory: linuxFixture.userDataDirectory,
      environmentPath: '/usr/bin:/bin',
      resolveCliDirectory: () => linuxFixture.cliDirectory
    })
    await expect(linuxService.ensureInstalled()).resolves.toMatchObject({
      shellConfigPath: path.join(linuxFixture.homeDirectory, '.bashrc')
    })
  })

  it('restores a profile byte-for-byte and removes a profile it created', async () => {
    const fixture = await createFixture()
    const profilePath = path.join(fixture.homeDirectory, '.zprofile')
    await writeFile(profilePath, 'export EDITOR=vim')

    await fixture.service.ensureInstalled()
    await fixture.service.removeOwnedLauncher()
    expect(await readFile(profilePath, 'utf8')).toBe('export EDITOR=vim')

    await rm(profilePath)
    await fixture.service.ensureInstalled()
    expect((await lstat(profilePath)).isFile()).toBe(true)
    await fixture.service.removeOwnedLauncher()
    await expect(lstat(profilePath)).rejects.toMatchObject({ code: 'ENOENT' })
  })

  it('refuses to overwrite an unowned command or an orphaned managed block', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    await mkdir(path.dirname(commandPath), { recursive: true })
    await writeFile(commandPath, 'foreign')

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'conflict',
      reason: 'unowned-command'
    })
    await expect(fixture.service.ensureInstalled()).rejects.toThrow('without an ownership marker')
    expect(await readFile(commandPath, 'utf8')).toBe('foreign')

    await rm(commandPath)
    await writeFile(
      path.join(fixture.homeDirectory, '.zprofile'),
      '# >>> DeepChat CLI >>>\ncustom\n# <<< DeepChat CLI <<<\n'
    )
    await expect(fixture.service.ensureInstalled()).rejects.toThrow('without an ownership marker')
  })

  posixIt('fails closed when an owned command or shell block is modified', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    const profilePath = path.join(fixture.homeDirectory, '.zprofile')
    await fixture.service.ensureInstalled()
    const installedCommand = await readFile(commandPath, 'utf8')
    await rm(commandPath)
    await symlink('/tmp/not-deepchat', commandPath)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'conflict',
      reason: 'command-modified'
    })
    await expect(fixture.service.removeOwnedLauncher()).rejects.toThrow('unowned')
    expect(await readlink(commandPath)).toBe('/tmp/not-deepchat')

    await rm(commandPath)
    await writeFile(commandPath, installedCommand, { mode: 0o755 })
    await writeFile(
      profilePath,
      (await readFile(profilePath, 'utf8'))
        .replace('fish_add_path', 'changed')
        .replace('export PATH=', 'export CHANGED=')
    )
    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'conflict',
      reason: 'shell-config-modified'
    })
    await expect(fixture.service.removeOwnedLauncher()).rejects.toThrow('modified')
  })

  it('repairs missing owned files while ensuring launcher availability', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    await fixture.service.ensureInstalled()
    await rm(commandPath)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'needs-repair',
      reason: 'command-missing'
    })
    await expect(fixture.service.ensureInstalled()).resolves.toMatchObject({ state: 'installed' })
    const repairedCommand = await lstat(commandPath)
    expect(repairedCommand.isFile()).toBe(true)
    expect(repairedCommand.isSymbolicLink()).toBe(false)
    if (supportsPosixFilesystemSemantics) expect(repairedCommand.mode & 0o111).not.toBe(0)
  })

  posixIt('migrates an owned legacy POSIX symlink to the stable command shim', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    const markerPath = path.join(fixture.userDataDirectory, 'local-control', 'launcher.json')
    await fixture.service.ensureInstalled()

    const marker = JSON.parse(await readFile(markerPath, 'utf8')) as Record<string, unknown>
    delete marker.commandHash
    await writeFile(markerPath, `${JSON.stringify(marker)}\n`)
    await rm(commandPath)
    await symlink(path.join(fixture.cliDirectory, 'deepchat'), commandPath)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'stale',
      reason: 'upgrade-required'
    })
    await expect(fixture.service.ensureInstalled()).resolves.toMatchObject({ state: 'installed' })

    const migratedStats = await lstat(commandPath)
    const migratedMarker = JSON.parse(await readFile(markerPath, 'utf8')) as Record<string, unknown>
    expect(migratedStats.isFile()).toBe(true)
    expect(migratedStats.isSymbolicLink()).toBe(false)
    expect(migratedMarker.commandHash).toMatch(/^[0-9a-f]{64}$/)
  })

  posixIt('fails closed when an owned POSIX shim loses its executable mode', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    await fixture.service.ensureInstalled()
    await chmod(commandPath, 0o644)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'conflict',
      reason: 'command-modified'
    })
    await expect(fixture.service.ensureInstalled()).rejects.toThrow('unowned')
  })

  it('reports an oversized shell profile without classifying it as modified', async () => {
    const fixture = await createFixture()
    const profilePath = path.join(fixture.homeDirectory, '.zprofile')
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    const originalProfile = Buffer.alloc(1024 * 1024 + 1, 0x61)
    await writeFile(profilePath, originalProfile)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'unavailable',
      reason: 'shell-config-too-large',
      shellConfigPath: profilePath
    })
    await expect(fixture.service.ensureInstalled()).rejects.toThrow('exceeds the supported size')
    await expect(lstat(commandPath)).rejects.toMatchObject({ code: 'ENOENT' })
    expect(await readFile(profilePath)).toEqual(originalProfile)
  })

  it('uses an owned Windows command shim and refreshes it across app paths', async () => {
    const fixture = await createFixture('win32')
    const commandPath = path.join(
      fixture.localAppDataDirectory,
      'Microsoft',
      'WindowsApps',
      'deepchat.cmd'
    )

    await expect(fixture.service.ensureInstalled()).resolves.toMatchObject({
      state: 'installed',
      commandPath,
      shellConfigPath: null
    })
    expect(await readFile(commandPath, 'utf8')).toContain(
      `set "cli_module=${path.join(fixture.cliDirectory, 'deepchat.mjs')}"`
    )
    expect(await readFile(commandPath, 'utf8')).toContain(
      `set "electron_host=${fixture.electronHost}"`
    )
    expect(await readFile(commandPath, 'utf8')).toContain('ELECTRON_RUN_AS_NODE=1')
    expect(await readFile(commandPath, 'utf8')).not.toContain('where node')

    const nextAppRoot = path.join(fixture.root, 'app-v2')
    const nextCliDirectory = path.join(nextAppRoot, 'resources', 'app.asar.unpacked', 'cli')
    await mkdir(nextCliDirectory, { recursive: true })
    await writeFile(path.join(nextCliDirectory, 'deepchat.mjs'), 'console.log("v2")\n')
    await writeFile(path.join(nextAppRoot, 'DeepChat.exe'), 'fixture electron v2\n', {
      mode: 0o755
    })
    fixture.setCliDirectory(nextCliDirectory)
    await expect(fixture.service.getStatus()).resolves.toMatchObject({ state: 'stale' })
    await fixture.service.ensureInstalled()
    expect(await readFile(commandPath, 'utf8')).toContain(
      `set "cli_module=${path.join(nextCliDirectory, 'deepchat.mjs')}"`
    )

    await expect(fixture.service.removeOwnedLauncher()).resolves.toMatchObject({
      state: 'not-installed'
    })
    await expect(lstat(commandPath)).rejects.toMatchObject({ code: 'ENOENT' })
  })

  it('prioritizes a missing packaged source over missing owned files', async () => {
    const fixture = await createFixture()
    const commandPath = path.join(fixture.homeDirectory, '.local', 'bin', 'deepchat')
    await fixture.service.ensureInstalled()
    await rm(commandPath)
    fixture.setCliDirectory(null)

    await expect(fixture.service.getStatus()).resolves.toMatchObject({
      state: 'unavailable',
      reason: 'source-missing'
    })
  })
})
