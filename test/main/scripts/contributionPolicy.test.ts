import { execFileSync, spawnSync } from 'node:child_process'
import { tmpdir } from 'node:os'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'
import { parse } from 'yaml'

const { mkdtempSync, readFileSync, rmSync, writeFileSync } =
  await vi.importActual<typeof import('node:fs')>('node:fs')
const { join, resolve } = await vi.importActual<typeof import('node:path')>('node:path')

const directory = mkdtempSync(join(tmpdir(), 'deepchat-contribution-'))
const gitEnv = {
  ...process.env,
  GIT_DIR: join(directory, 'fixture.git'),
  GIT_INDEX_FILE: join(directory, 'fixture.index')
}
afterAll(() => rmSync(directory, { recursive: true, force: true }))

const hook = (message: string) => {
  const file = join(directory, 'message with spaces')
  writeFileSync(file, message)
  return spawnSync('sh', ['.githooks/commit-msg', file], { encoding: 'utf8' })
}

const git = (args: string[], input?: string) =>
  execFileSync('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.org', ...args], {
    cwd: directory,
    env: gitEnv,
    input,
    encoding: 'utf8'
  }).trim()

const checkRange = (base: string, head: string) =>
  spawnSync(
    process.execPath,
    [resolve('scripts/check-commit-metadata.mjs'), '--range', base, head],
    {
      cwd: directory,
      env: gitEnv,
      encoding: 'utf8'
    }
  )

beforeAll(() => {
  git(['init', '--bare', '--quiet'])
})

const aiTrailer = 'Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>'

describe('contribution policy', () => {
  it('separates new presets from runtime changes without treating models as presets', () => {
    const commit = (parent: string | null, presets: string, runtime: string) => {
      for (const [path, content] of [
        ['src/main/provider/defaults.ts', `const PROVIDER_DEFAULTS = [${presets}]`],
        ['native/dim-host/src/embeddings.rs', runtime]
      ]) {
        const blob = git(['hash-object', '-w', '--stdin'], content)
        git(['update-index', '--add', '--cacheinfo', '100644', blob, path])
      }
      return git(['commit-tree', git(['write-tree']), ...(parent ? ['-p', parent] : [])], 'fixture')
    }
    const preset = "{id: 'existing'}"
    const added = preset + ", {id: 'new'}"
    const base = commit(null, preset, 'old')
    const check = (head: string) =>
      spawnSync(process.execPath, [resolve('scripts/ci/check-provider-scope.mjs'), base, head], {
        cwd: directory,
        env: gitEnv,
        encoding: 'utf8'
      })

    expect(check(commit(base, added, 'old')).status).toBe(0)
    expect(check(commit(base, "{id: 'existing', models: [{id: 'm'}]}", 'new')).status).toBe(0)
    const mixed = check(commit(base, added, 'new'))
    expect(mixed.status).toBe(1)
    expect(mixed.stderr).toContain('New presets: new')
  })

  it('limits the parsed subject and preserves human co-authors and quoted examples', () => {
    const body = [
      aiTrailer,
      'The above is an example.',
      'Co-authored-by: Claude <claude@example.org>\nCo-authored-by: Devin <devin@example.org>'
    ].join('\n\n')
    const accepted = hook(`fix(provider): ${'a'.repeat(50)}\n\n${body}\n`)
    expect(accepted.status, accepted.stderr + accepted.stdout).toBe(0)

    const rejected = hook(`fix: ${'a'.repeat(51)}\n`)
    expect(rejected.status).toBe(1)
    expect(rejected.stdout + rejected.stderr).toContain('subject-max-length')
  })

  it.each(['amend!', 'fixup!', 'squash!'])('checks the parsed subject length for %s', (prefix) => {
    const accepted = hook(`${prefix} fix(provider)!: ${'a'.repeat(50)}\n`)
    expect(accepted.status, accepted.stdout + accepted.stderr).toBe(0)
    const rejected = hook(`${prefix} fix(provider)!: ${'a'.repeat(51)}\n`)
    expect(rejected.status).toBe(1)
    expect(rejected.stderr).toContain('Autosquash subject')
  })

  it('checks the replacement subject of amend commits locally and in a PR range', () => {
    const short = `fix(scope): ${'a'.repeat(50)}`
    const long = `fix(scope): ${'a'.repeat(51)}`
    const tree = git(['mktree'], '')
    const base = git(['commit-tree', tree], `${long}\n`)
    for (const [message, status] of [
      [`amend! ${long}\n\n${short}\n\nRetained original body.\n`, 0],
      [`amend! ${short}\n\nfix: ${'b'.repeat(51)}\n`, 1],
      [`amend! fixup! ${short}\n\nfixup! ${short}\n`, 0],
      [`amend! fixup! ${short}\n\nsquash! fixup! ${long}\n`, 1]
    ] as const) {
      const head = git(['commit-tree', tree, '-p', base], message)
      for (const result of [hook(message), checkRange(base, head)]) {
        expect(result.status, result.stdout + result.stderr).toBe(status)
        if (status) expect(result.stderr).toContain('Autosquash subject')
      }
    }
  })

  it('rejects an explicit agent name with an unrecognized email', () => {
    const result = hook('fix: add tests\n\nCo-authored-by: Claude Code <helper@example.org>\n')
    expect(result.status).toBe(1)
    expect(result.stderr).toContain('AI co-author')
  })

  it('checks real trailers even on messages ignored by commitlint', () => {
    const result = hook(
      'fixup! fix: add tests\n\ncO-AuThOrEd-By: Build Helper\n <cursoragent@cursor.com>\n' +
        'Co-authored-by: Claude Martin <claude@example.org>\n'
    )
    expect(result.status).toBe(1)
    expect(result.stderr).toContain('AI co-author')
  })

  it('checks only incoming commits and permits release promotion from dev', () => {
    const tree = git(['mktree'], '')
    const base = git(['commit-tree', tree], `fix: historical commit\n\n${aiTrailer}\n`)
    const head = git(
      ['commit-tree', tree, '-p', base],
      `fixup! feat: ${'a'.repeat(50)}\nbody without a blank line\n\n` +
        'Co-authored-by: Claude <claude@example.org>\n'
    )
    const bad = git(
      ['commit-tree', tree, '-p', head],
      'fix: another change\n\nCo-authored-by: Claude Martin <claude@example.org>\n' +
        'Co-Authored-By: Build Helper\n <cursoragent@cursor.com>\n'
    )
    const longFixup = git(['commit-tree', tree, '-p', head], `fixup! fix: ${'a'.repeat(51)}\n`)
    git(['update-ref', 'refs/remotes/origin/dev', head])

    expect(checkRange(base, head).status).toBe(0)
    expect(checkRange(base, bad).stderr).toContain('AI co-author')
    expect(checkRange(base, longFixup).stderr).toContain('Autosquash subject')

    const workflow = parse(readFileSync('.github/workflows/pr-target.yml', 'utf8'))
    expect(workflow.on.pull_request.branches).toBeUndefined()
    expect(workflow.on.pull_request.types).toContain('edited')
    const step = workflow.jobs['pr-target'].steps.find(
      (item: { name?: string }) => item.name === 'Check PR target'
    )
    const target = (baseBranch: string, headBranch: string, sha: string) =>
      spawnSync('bash', ['-ec', step.run], {
        cwd: directory,
        env: { ...gitEnv, BASE_BRANCH: baseBranch, HEAD_BRANCH: headBranch, HEAD_SHA: sha }
      }).status

    expect(target('dev', 'fix/bug', bad)).toBe(0)
    expect(target('main', 'fix/bug', head)).toBe(1)
    expect(target('main', 'release/fix-typo', head)).toBe(1)
    expect(target('main', 'release/v1.2.3', head)).toBe(0)
    expect(target('main', 'release/v1.2.3-beta.1', head)).toBe(0)
    expect(target('main', 'release/v1.2.3', bad)).toBe(1)
    expect(target('feature/other', 'fix/bug', head)).toBe(1)
  })
})
