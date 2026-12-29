import { execFile } from 'node:child_process'
import { existsSync } from 'node:fs'
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { promisify } from 'node:util'
import { describe, expect, it } from 'vitest'
import {
  POSIX_LAUNCHER,
  WINDOWS_LAUNCHER,
  buildCli
} from '../../../scripts/build-cli.mjs'

const execFileAsync = promisify(execFile)
const CLI_BUILD_TEST_TIMEOUT_MS = 30_000

async function runGeneratedLauncher(outputDirectory: string) {
  if (process.platform === 'win32') {
    return await execFileAsync(
      process.env.ComSpec ?? 'cmd.exe',
      ['/d', '/s', '/c', '.\\deepchat.cmd', 'help'],
      { cwd: outputDirectory, env: { ...process.env, PATH: '' } }
    )
  }
  return await execFileAsync(path.join(outputDirectory, 'deepchat'), ['help'], {
    env: { ...process.env, PATH: '' }
  })
}

async function provisionBundledNode(outputDirectory: string): Promise<void> {
  const coreRoot = path.resolve(outputDirectory, '..')
  const nodeBin =
    process.platform === 'win32'
      ? path.join(coreRoot, 'runtime', 'node', 'node.exe')
      : path.join(coreRoot, 'runtime', 'node', 'bin', 'node')
  await mkdir(path.dirname(nodeBin), { recursive: true })
  await copyFile(process.execPath, nodeBin)
  if (process.platform !== 'win32') {
    await chmod(nodeBin, 0o755)
  }
}

describe('CLI bundle', () => {
  it('builds a standalone Node entry and NSH Node-backed launchers', async () => {
    const temporaryDirectory = await mkdtemp(path.join(os.tmpdir(), 'deepchat cli build '))
    const outputDirectory = path.join(temporaryDirectory, 'core', 'cli')
    try {
      await buildCli({ outDir: outputDirectory, logLevel: 'silent' })
      await provisionBundledNode(outputDirectory)
      const entryPath = path.join(outputDirectory, 'deepchat.mjs')
      const source = await readFile(entryPath, 'utf8')
      const result = await execFileAsync(process.execPath, [entryPath, 'help'])
      const launcherResult = await runGeneratedLauncher(outputDirectory)

      expect(source.startsWith('#!/usr/bin/env node')).toBe(true)
      expect(source).not.toMatch(/from\s+["']zod["']/)
      expect(result.stdout).toContain('deepchat <domain> <verb>')
      expect(launcherResult.stdout).toContain('deepchat <domain> <verb>')
      if (process.platform !== 'win32') {
        expect((await stat(path.join(outputDirectory, 'deepchat'))).mode & 0o111).toBe(0o111)
      }
      expect(await readFile(path.join(outputDirectory, 'deepchat'), 'utf8')).toBe(POSIX_LAUNCHER)
      expect(await readFile(path.join(outputDirectory, 'deepchat.cmd'), 'utf8')).toBe(
        WINDOWS_LAUNCHER
      )
      expect(POSIX_LAUNCHER).not.toContain('ELECTRON_RUN_AS_NODE')
      expect(POSIX_LAUNCHER).toContain('../runtime/node/bin/node')
      expect(POSIX_LAUNCHER).toContain('command -v node')
      expect(POSIX_LAUNCHER).toContain('/opt/homebrew/bin/node')
      expect(POSIX_LAUNCHER).toContain('Toolchains -> Node.js')
      expect(POSIX_LAUNCHER).toContain('Node.js >=20')
      expect(WINDOWS_LAUNCHER).toContain('setlocal')
      expect(WINDOWS_LAUNCHER).not.toContain('ELECTRON_RUN_AS_NODE')
      expect(WINDOWS_LAUNCHER).toContain('..\\runtime\\node\\node.exe')
      expect(WINDOWS_LAUNCHER).toContain('where node')
      expect(WINDOWS_LAUNCHER).toContain('toolchains\\node')
      expect(WINDOWS_LAUNCHER).toContain('Node.js ^>=20')
    } finally {
      // Windows can briefly hold the bundled node.exe open after the launcher exits.
      await rm(temporaryDirectory, { recursive: true, maxRetries: 5 })
    }
  }, CLI_BUILD_TEST_TIMEOUT_MS)

  it.skipIf(process.platform === 'win32')(
    'prefers bundled runtime/node over PATH when present',
    async () => {
      const temporaryDirectory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-node-'))
      const outputDirectory = path.join(temporaryDirectory, 'core', 'cli')
      const bundledNode = path.join(temporaryDirectory, 'core', 'runtime', 'node', 'bin', 'node')
      try {
        await mkdir(outputDirectory, { recursive: true })
        await mkdir(path.dirname(bundledNode), { recursive: true })
        await symlink(process.execPath, bundledNode)
        await writeFile(path.join(outputDirectory, 'deepchat'), POSIX_LAUNCHER, { mode: 0o755 })
        await chmod(path.join(outputDirectory, 'deepchat'), 0o755)
        await writeFile(
          path.join(outputDirectory, 'deepchat.mjs'),
          "console.log(process.argv.slice(2).join(','))\n",
          'utf8'
        )

        const result = await execFileAsync(path.join(outputDirectory, 'deepchat'), ['status'], {
          env: { ...process.env, PATH: '' }
        })
        expect(result.stdout.trim()).toBe('status')
      } finally {
        await rm(temporaryDirectory, { recursive: true })
      }
    }
  )

  it.skipIf(process.platform === 'win32')(
    'falls back to DeepChat managed Node toolchain when PATH=/usr/bin:/bin and no bundled Node exists',
    async () => {
      const temporaryDirectory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-toolchain-'))
      const outputDirectory = path.join(temporaryDirectory, 'core', 'cli')
      const userDataDir = path.join(temporaryDirectory, 'userData')
      const managedNode = path.join(userDataDir, 'toolchains', 'node', 'v24.22.1', 'bin', 'node')
      try {
        await mkdir(outputDirectory, { recursive: true })
        await mkdir(path.dirname(managedNode), { recursive: true })
        await symlink(process.execPath, managedNode)
        await writeFile(path.join(outputDirectory, 'deepchat'), POSIX_LAUNCHER, { mode: 0o755 })
        await chmod(path.join(outputDirectory, 'deepchat'), 0o755)
        await writeFile(
          path.join(outputDirectory, 'deepchat.mjs'),
          "console.log('toolchain:' + process.argv.slice(2).join(','))\n",
          'utf8'
        )

        const result = await execFileAsync(path.join(outputDirectory, 'deepchat'), ['--help'], {
          env: {
            PATH: '/usr/bin:/bin',
            HOME: path.join(temporaryDirectory, 'empty-home'),
            DEEPCHAT_USER_DATA_DIR: userDataDir
          }
        })
        expect(result.stdout.trim()).toBe('toolchain:--help')
      } finally {
        await rm(temporaryDirectory, { recursive: true })
      }
    }
  )

  it.skipIf(process.platform === 'win32')(
    'prints an actionable Node.js >=20 diagnostic when no Node runtime can be located',
    async () => {
      const hasFixedSystemNode = [
        '/usr/bin/node',
        '/bin/node',
        '/opt/homebrew/bin/node',
        '/usr/local/bin/node',
        '/usr/local/opt/node/bin/node',
        '/opt/local/bin/node'
      ].some((candidate) => existsSync(candidate))
      if (hasFixedSystemNode) return

      const temporaryDirectory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-missing-node-'))
      const outputDirectory = path.join(temporaryDirectory, 'core', 'cli')
      try {
        await mkdir(outputDirectory, { recursive: true })
        await writeFile(path.join(outputDirectory, 'deepchat'), POSIX_LAUNCHER, { mode: 0o755 })
        await chmod(path.join(outputDirectory, 'deepchat'), 0o755)
        await writeFile(path.join(outputDirectory, 'deepchat.mjs'), 'console.log("ok")\n', 'utf8')

        let failure: { code?: number; stderr?: string } | null = null
        try {
          await execFileAsync(path.join(outputDirectory, 'deepchat'), ['--help'], {
            env: {
              PATH: '/usr/bin:/bin',
              HOME: path.join(temporaryDirectory, 'empty-home')
            }
          })
        } catch (error) {
          failure = error as { code?: number; stderr?: string }
        }
        expect(failure?.code).toBe(127)
        expect(failure?.stderr).toContain('Node.js >=20')
        expect(failure?.stderr).toContain('Toolchains -> Node.js')
      } finally {
        await rm(temporaryDirectory, { recursive: true })
      }
    }
  )
})
