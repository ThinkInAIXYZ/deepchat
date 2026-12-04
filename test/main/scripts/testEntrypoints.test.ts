import { describe, expect, it, vi } from 'vitest'

const fs = await vi.importActual<typeof import('node:fs')>('node:fs')
const path = await vi.importActual<typeof import('node:path')>('node:path')
const repositoryRoot = process.cwd()
const windowsArm64Workflow = fs.readFileSync(
  path.join(repositoryRoot, '.github/workflows/windows-arm64-e2e.yml'),
  'utf8'
)

describe('test entrypoint contracts', () => {
  it('keeps the Windows ARM64 workflow aligned with the Native Memory test location', () => {
    const nativeMemoryTest = 'test/main/memory/memoryVectorStoreV2Native.test.ts'

    expect(fs.existsSync(path.join(repositoryRoot, nativeMemoryTest))).toBe(true)
    expect(windowsArm64Workflow).toContain(nativeMemoryTest)
    expect(windowsArm64Workflow).not.toContain(
      'test/main/presenter/memoryVectorStoreV2Native.test.ts'
    )
  })
})
