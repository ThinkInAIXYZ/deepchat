import { describe, expect, it } from 'vitest'
import {
  findRequiredNativeTapeTests,
  validateMemoryTestScope
} from '../../../scripts/check-memory-test-scope.mjs'

const rootDir = process.cwd()
const baseManifest = {
  behavior: ['portable.test.ts'],
  native: ['native.test.ts'],
  eval: ['eval.test.ts'],
  perf: ['perf.test.ts'],
  exemptions: [{ path: 'exempt.test.ts', reason: 'Owned by an external compatibility gate.' }]
}
const existingPaths = new Set([
  'portable.test.ts',
  'native.test.ts',
  'eval.test.ts',
  'perf.test.ts',
  'exempt.test.ts'
])
const fileContents = new Map([...existingPaths].map((path) => [path, 'export {}']))

describe('memory test scope guard', () => {
  it('rejects unclassified and duplicate tests', () => {
    const manifest = structuredClone(baseManifest)
    manifest.native.push('portable.test.ts')
    expect(
      validateMemoryTestScope({
        rootDir,
        manifest,
        existingPaths,
        discoveredPaths: [...existingPaths, 'new-memory.test.ts'],
        fileContents
      })
    ).toEqual(
      expect.arrayContaining([
        expect.stringContaining('classified more than once'),
        expect.stringContaining('not classified')
      ])
    )
  })

  it('rejects stale paths and empty exemption reasons', () => {
    const manifest = structuredClone(baseManifest)
    manifest.behavior.push('removed.test.ts')
    manifest.exemptions.push({ path: 'unreasoned.test.ts', reason: '' })
    expect(
      validateMemoryTestScope({
        rootDir,
        manifest,
        existingPaths,
        discoveredPaths: [],
        fileContents
      })
    ).toEqual(
      expect.arrayContaining([
        expect.stringContaining('does not exist'),
        expect.stringContaining('non-empty reason')
      ])
    )
  })

  it('rejects Native harness tests classified as portable', () => {
    const manifest = structuredClone(baseManifest)
    manifest.behavior.push('nativeSqliteHarness.test.ts')
    const paths = new Set([...existingPaths, 'nativeSqliteHarness.test.ts'])
    expect(
      validateMemoryTestScope({
        rootDir,
        manifest,
        existingPaths: paths,
        discoveredPaths: [],
        fileContents: new Map([
          ...fileContents,
          ['nativeSqliteHarness.test.ts', "import './nativeSqliteHarness'"]
        ])
      })
    ).toContainEqual(expect.stringContaining('cannot be portable behavior'))
  })

  it('discovers only split Tape suites with native SQLite gates', () => {
    const paths = [
      'test/main/session/data/tapeRecall.test.ts',
      'test/main/session/data/tapeReplay.spec.ts',
      'test/main/session/data/tapeReconciler.test.ts',
      'test/main/session/data/tables/deepchatTapeEntriesTable.test.ts',
      'test/main/session/data/tables/deepchatTapeEntriesTable.spec.ts',
      'test/main/memory/agentMemoryTable.test.ts'
    ]
    const contents = new Map([
      ['test/main/session/data/tapeRecall.test.ts', 'itIfSqlite(\'uses SQLite\', () => {})'],
      ['test/main/session/data/tapeReplay.spec.ts', 'describeIfSqlite(\'uses SQLite\', () => {})'],
      ['test/main/session/data/tapeReconciler.test.ts', 'it(\'stays portable\', () => {})'],
      [
        'test/main/session/data/tables/deepchatTapeEntriesTable.test.ts',
        'describeIfSqlite(\'uses SQLite\', () => {})'
      ],
      [
        'test/main/session/data/tables/deepchatTapeEntriesTable.spec.ts',
        'itIfSqlite(\'uses SQLite\', () => {})'
      ],
      ['test/main/memory/agentMemoryTable.test.ts', 'itIfSqlite(\'outside Tape\', () => {})']
    ])

    expect(findRequiredNativeTapeTests(paths, (path) => contents.get(path) ?? '')).toEqual([
      'test/main/session/data/tapeRecall.test.ts',
      'test/main/session/data/tapeReplay.spec.ts',
      'test/main/session/data/tables/deepchatTapeEntriesTable.test.ts',
      'test/main/session/data/tables/deepchatTapeEntriesTable.spec.ts'
    ])
  })
})
