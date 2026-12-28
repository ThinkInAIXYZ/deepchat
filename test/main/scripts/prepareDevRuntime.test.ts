import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, expect, it, vi } from 'vitest'
import { prepareDevRuntime } from '../../../scripts/prepare-dev-runtime.mjs'

vi.unmock('fs')
vi.unmock('node:fs')
const temporary: string[] = []
afterEach(async () => {
  await Promise.all(temporary.splice(0).map((root) => rm(root, { recursive: true, force: true })))
})

async function fixture() {
  const root = await mkdtemp(path.join(os.tmpdir(), 'dc-dim-dev-'))
  temporary.push(root)
  const files: Record<string, string> = {
    'resources/dim-runtime-lock.json': JSON.stringify({
      version: 'pinned',
      sourceCommit: 'source'
    }),
    'resources/dim-sdk/context-overflow.patch': 'patch',
    'resources/dim-sdk/summary-overflow.patch': 'patch',
    'resources/dim-native-host-lock.json': '{}',
    'resources/dim-sdk/context-usage.patch': 'usage patch',
    'resources/runtime-versions.json': JSON.stringify({
      schemaVersion: 3,
      tinyRuntimeInjector: '0.0.0',
      node: '24.22.1',
      uv: '0.0.0',
      cloudflared: '0.0.0',
      nodeArtifacts: {
        [`${process.platform}-${process.arch}`]: { executableSha256: 'a'.repeat(64) }
      }
    }),
    'resources/dim-plugin-runtime/package.json': '{}',
    'resources/dim-plugin-runtime/pnpm-lock.yaml': 'lock',
    'native/dim-host/Cargo.toml': 'cargo',
    'native/dim-host/Cargo.lock': 'lock',
    'native/dim-host/rust-toolchain.toml': '[toolchain]\nchannel = "1.98.1"\n',
    'native/dim-host/src/main.rs': 'native source',
    'native/dim-patches/stream-retry.patch': 'patch',
    'plugins/dim/deepchat-host/index.mjs': 'plugin source',
    'scripts/build-dim-host.mjs': 'builder',
    'scripts/prepare-dim-source.mjs': 'assembly',
    'scripts/install-dim.mjs': 'installer',
    'scripts/install-runtime.mjs': 'runtime installer',
    'scripts/package-dim-runtime.mjs': 'runtime verifier',
    'scripts/dim-native-contract.mjs': 'contract',
    'scripts/prepare-dev-runtime.mjs': 'preparation'
  }
  for (const [file, body] of Object.entries(files)) {
    const destination = path.join(root, file)
    await mkdir(path.dirname(destination), { recursive: true })
    await writeFile(destination, body)
  }
  const run = vi.fn(async () => {
    await mkdir(path.join(root, 'runtime/dim'), { recursive: true })
  })
  const verify = vi.fn(async () => ({
    native: 'native',
    node: 'node',
    plugins: 'plugins',
    jsRuntime: 'runtime',
    directory: root,
    manifest: { sha256: 'host' },
    nodeSha256: 'node'
  }))
  const verifyNode = vi.fn(async () => {})
  return { root, options: { projectDir: root, run, verify, verifyNode }, run, verify, verifyNode }
}

it('prepares missing dependencies, reuses verified assets offline and rebuilds changed sources', async () => {
  const f = await fixture()
  f.verify.mockRejectedValueOnce(new Error('missing runtime'))
  f.verifyNode.mockRejectedValueOnce(new Error('missing Node'))
  await prepareDevRuntime(f.options)
  expect(f.run.mock.calls).toEqual(
    expect.arrayContaining([
      [
        expect.any(String),
        ['--version'],
        expect.objectContaining({
          env: expect.objectContaining({ RUSTUP_TOOLCHAIN: '1.98.1' })
        })
      ],
      [expect.any(String), ['--use-env-proxy', 'scripts/install-dim.mjs'], expect.any(Object)],
      [expect.any(String), ['scripts/build-dim-host.mjs', '--dev'], expect.any(Object)]
    ])
  )
  const count = f.run.mock.calls.length
  await prepareDevRuntime(f.options)
  expect(f.run).toHaveBeenCalledTimes(count)
  await writeFile(path.join(f.root, 'plugins/dim/deepchat-host/index.mjs'), 'updated plugin')
  await prepareDevRuntime(f.options)
  expect(f.run.mock.calls.length).toBeGreaterThan(count)
  for (const patch of [
    'native/dim-patches/stream-retry.patch',
    'resources/dim-sdk/context-overflow.patch',
    'resources/dim-sdk/summary-overflow.patch',
    'resources/dim-sdk/context-usage.patch'
  ]) {
    const before = f.run.mock.calls.length
    await writeFile(path.join(f.root, patch), 'updated patch')
    await prepareDevRuntime(f.options)
    expect(f.run.mock.calls.length).toBeGreaterThan(before)
  }
})
