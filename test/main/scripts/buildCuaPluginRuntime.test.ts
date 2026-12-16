import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')
vi.unmock('path')
vi.unmock('node:path')

describe('build-cua-plugin-runtime', () => {
  let tempRoot: string

  beforeEach(async () => {
    vi.resetModules()
    tempRoot = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cua-build-test-'))
  })

  afterEach(async () => {
    await rm(tempRoot, { recursive: true, force: true })
  })

  it('stages only the unsigned main Windows driver', async () => {
    const { stageWindowsRuntime } = await import('../../../scripts/build-cua-plugin-runtime.mjs')
    const extractDir = path.join(tempRoot, 'extract')
    const runtimeDir = path.join(tempRoot, 'runtime')

    await mkdir(path.join(extractDir, 'nested'), { recursive: true })
    await mkdir(runtimeDir, { recursive: true })
    await writeFile(path.join(extractDir, 'nested', 'cua-driver.exe'), 'driver')
    await writeFile(path.join(extractDir, 'nested', 'cua-driver-uia.exe'), 'uia')
    await writeFile(path.join(runtimeDir, 'cua-driver-uia.exe'), 'stale-uia')

    await stageWindowsRuntime(extractDir, runtimeDir)

    await expect(readFile(path.join(runtimeDir, 'cua-driver.exe'), 'utf8')).resolves.toBe('driver')
    await expect(
      readFile(path.join(runtimeDir, 'cua-driver-uia.exe'), 'utf8')
    ).rejects.toThrow()
  })

  it('rejects malformed safety annotations instead of emitting a partial catalog', async () => {
    const { generateComputerUseToolCatalog } = await import(
      '../../../scripts/computer-use-runtime-build.mjs'
    )
    const outputPath = path.join(tempRoot, 'tool-catalog.json')

    await expect(
      generateComputerUseToolCatalog('/runtime/cua-driver', outputPath, '0.19.2', {
        readCommand: () =>
          JSON.stringify({
            version: '0.19.2',
            tools: [
              {
                name: 'click',
                description: 'Click.',
                input_schema: { type: 'object', properties: {} },
                read_only: false,
                destructive: 'yes',
                idempotent: false
              }
            ]
          })
      })
    ).rejects.toThrow(/destructive must be a boolean/)
    await expect(readFile(outputPath, 'utf8')).rejects.toThrow()
  })
})
