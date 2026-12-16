import { execFileSync, spawnSync } from 'node:child_process'
import fs from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseComputerUseToolCatalog } from './computer-use-tool-catalog-contract.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
export const rootDir = process.env.DEEPCHAT_ROOT_DIR
  ? path.resolve(process.env.DEEPCHAT_ROOT_DIR)
  : path.resolve(__dirname, '..')

export async function withBuildDirectory(plugin, build, parentDir = os.tmpdir()) {
  const directory = await fs.mkdtemp(path.join(parentDir, `deepchat-${plugin}-plugin-`))
  let buildError
  try {
    await build(directory)
  } catch (error) {
    buildError = error
  }
  try {
    await fs.rm(directory, { recursive: true, force: true })
  } catch (cleanupError) {
    if (buildError) {
      throw new AggregateError(
        [buildError, cleanupError],
        `${plugin} runtime build failed and temporary workspace cleanup was incomplete`
      )
    }
    throw cleanupError
  }
  if (buildError) throw buildError
}

export function parseArgs(argv) {
  const args = new Map()
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    if (!arg.startsWith('--')) {
      continue
    }
    const key = arg.slice(2)
    const next = argv[index + 1]
    if (next && !next.startsWith('--')) {
      args.set(key, next)
      index += 1
    } else {
      args.set(key, 'true')
    }
  }
  return args
}

export function run(command, args, options = {}) {
  console.log(`$ ${command} ${args.join(' ')}`)
  execFileSync(command, args, {
    cwd: rootDir,
    stdio: 'inherit',
    ...options
  })
}

export function read(command, args, options = {}) {
  return execFileSync(command, args, {
    cwd: rootDir,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    ...options
  }).trim()
}

export function ensureTool(command, args = ['--version']) {
  const result = spawnSync(command, args, { stdio: 'ignore' })
  if (result.error) {
    throw new Error(`Required tool is missing: ${command}`)
  }
}

export async function collectFiles(dir) {
  const entries = await fs.readdir(dir, { withFileTypes: true })
  const files = []
  for (const entry of entries) {
    const entryPath = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      files.push(...(await collectFiles(entryPath)))
    } else if (entry.isFile()) {
      files.push(entryPath)
    }
  }
  return files
}

export async function generateComputerUseToolCatalog(
  executable,
  outputPath,
  expectedVersion,
  { readCommand = read } = {}
) {
  let parsed
  try {
    parsed = JSON.parse(
      readCommand(executable, ['dump-docs', '--type', 'mcp', '--pretty'], {
        timeout: 30_000,
        windowsHide: true
      })
    )
  } catch (error) {
    throw new Error(
      `Unable to generate Computer Use MCP tool catalog: ${error instanceof Error ? error.message : error}`
    )
  }
  const catalog = parseComputerUseToolCatalog(parsed, `${executable} dump-docs --type mcp`)
  if (catalog.version !== expectedVersion) {
    throw new Error(
      `Computer Use MCP tool catalog version mismatch. Expected ${expectedVersion}, got ${catalog.version}`
    )
  }
  await fs.writeFile(outputPath, `${JSON.stringify(catalog, null, 2)}\n`)
  return catalog
}
