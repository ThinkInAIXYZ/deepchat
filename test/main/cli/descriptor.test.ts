import { createServer, type Server } from 'node:net'
import { lstat, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  cleanupLocalControlLayout,
  createLocalControlLayout,
  prepareLocalControlLayout
} from '@/cli/descriptor'

const temporaryDirectories: string[] = []

async function createTemporaryDirectory(): Promise<string> {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'deepchat-cli-descriptor-'))
  temporaryDirectories.push(directory)
  return directory
}

async function listenOnUnixSocket(socketPath: string): Promise<Server> {
  const server = createServer()
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject)
    server.listen(socketPath, resolve)
  })
  return server
}

async function closeServer(server: Server): Promise<void> {
  await new Promise<void>((resolve) => server.close(() => resolve()))
}

afterEach(async () => {
  await Promise.all(
    temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true }))
  )
})

describe.skipIf(process.platform === 'win32')('CLI discovery descriptor', () => {
  it('cleans its socket when the descriptor is malformed', async () => {
    const userDataPath = await createTemporaryDirectory()
    const layout = createLocalControlLayout(userDataPath, 'darwin')
    if (layout.endpoint.kind !== 'unix') throw new Error('Expected a Unix endpoint')
    await prepareLocalControlLayout(layout, 'darwin')
    const server = await listenOnUnixSocket(layout.endpoint.path)
    await writeFile(layout.descriptorPath, '{broken-json')

    try {
      await cleanupLocalControlLayout(layout, 'a'.repeat(43))
      await expect(lstat(layout.endpoint.path)).rejects.toMatchObject({ code: 'ENOENT' })
      expect(await readFile(layout.descriptorPath, 'utf8')).toBe('{broken-json')
    } finally {
      await closeServer(server)
    }
  })
})
