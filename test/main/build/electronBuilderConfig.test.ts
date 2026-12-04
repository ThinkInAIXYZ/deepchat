import { readFile } from 'fs/promises'
import path from 'path'
import { describe, expect, it } from 'vitest'
import { parse } from 'yaml'


interface PackageJson {
  dependencies?: Record<string, string>
  optionalDependencies?: Record<string, string>
  scripts?: Record<string, string>
}

interface WorkflowStep {
  name?: string
  uses?: string
  if?: string
  run?: string
  with?: Record<string, unknown>
}

interface WorkflowJob {
  'runs-on'?: string
  strategy?: {
    'fail-fast'?: boolean
    matrix?: {
      arch?: string[]
    }
  }
  uses?: string
  with?: Record<string, unknown>
  steps?: WorkflowStep[]
}

interface GitHubWorkflow {
  jobs?: Record<string, WorkflowJob>
}

const OPENDAL_VERSION = '0.49.9'
const OPENDAL_NATIVE_PACKAGES = [
  '@opendal/lib-darwin-arm64',
  '@opendal/lib-darwin-x64',
  '@opendal/lib-linux-arm64-gnu',
  '@opendal/lib-linux-arm64-musl',
  '@opendal/lib-linux-x64-gnu',
  '@opendal/lib-linux-x64-musl',
  '@opendal/lib-win32-arm64-msvc',
  '@opendal/lib-win32-x64-msvc'
] as const


const readPackageJson = async () => {
  const packageJsonPath = path.join(process.cwd(), 'package.json')
  return JSON.parse(await readFile(packageJsonPath, 'utf8')) as PackageJson
}

const readWorkflow = async (name: string) => {
  const workflowPath = path.join(process.cwd(), '.github', 'workflows', name)
  return parse(await readFile(workflowPath, 'utf8')) as GitHubWorkflow
}

describe('electron-builder config', () => {
  it('pins the OpenDAL facade and native packages to the same release', async () => {
    const packageJson = await readPackageJson()

    expect(packageJson.dependencies?.opendal).toBe(OPENDAL_VERSION)
    expect(Object.keys(packageJson.optionalDependencies ?? {}).sort()).toEqual(
      expect.arrayContaining([...OPENDAL_NATIVE_PACKAGES].sort())
    )

    for (const packageName of OPENDAL_NATIVE_PACKAGES) {
      expect(packageJson.optionalDependencies?.[packageName]).toBe(OPENDAL_VERSION)
    }
  })
})

describe('Linux ARM64 packaging', () => {
  it.each([
    {
      name: 'build.yml',
      sourceSha: '${{ github.sha }}',
      enforceInstallerSize: false
    },
    {
      name: 'release.yml',
      sourceSha: '${{ needs.preflight.outputs.sha }}',
      enforceInstallerSize: true
    }
  ])(
    '$name delegates both Linux architectures to the reusable package workflow',
    async ({ name, sourceSha, enforceInstallerSize }) => {
      const workflow = await readWorkflow(name)
      const linuxJob = workflow.jobs?.['package-linux']

      expect(linuxJob?.strategy).toEqual({
        'fail-fast': false,
        matrix: { arch: ['x64', 'arm64'] }
      })
      expect(linuxJob?.uses).toBe('./.github/workflows/_package-linux.yml')
      expect(linuxJob?.with).toEqual({
        'source-sha': sourceSha,
        arch: '${{ matrix.arch }}',
        'artifact-purpose': 'distribution',
        'enforce-installer-size': enforceInstallerSize
      })
    }
  )

})
