import { describe, expect, it, vi } from 'vitest'
import { parse } from 'yaml'

const fs = await vi.importActual<typeof import('node:fs')>('node:fs')
const path = await vi.importActual<typeof import('node:path')>('node:path')

interface WorkflowStep {
  name?: string
  uses?: string
  if?: string
  shell?: string
  run?: string
  env?: Record<string, string>
  with?: Record<string, unknown>
}

interface WorkflowJob {
  name?: string
  if?: string
  needs?: string | string[]
  'runs-on'?: string
  'timeout-minutes'?: number
  permissions?: Record<string, string>
  outputs?: Record<string, string>
  strategy?: unknown
  uses?: string
  with?: Record<string, unknown>
  secrets?: Record<string, string>
  steps?: WorkflowStep[]
}

interface PrCheckWorkflow {
  on: {
    pull_request: {
      branches: string[]
      paths?: string[]
      'paths-ignore'?: string[]
    }
  }
  permissions: Record<string, string>
  concurrency: {
    group: string
    'cancel-in-progress': boolean
  }
  env: Record<string, string>
  jobs: Record<string, WorkflowJob>
}

const workflowPath = path.join(process.cwd(), '.github/workflows/prcheck.yml')
const workflowSource = fs.readFileSync(workflowPath, 'utf8')
const workflow = parse(workflowSource) as PrCheckWorkflow

const expectedJobNames = ['static', 'test-shared', 'test-rust', 'pr-required']

const expectedActionUses = [
  'actions/cache@caa296126883cff596d87d8935842f9db880ef25',
  ...Array(3).fill('actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd'),
  ...Array(2).fill('actions/setup-node@48b55a011bda9f5d6aeb4c2d9c7362e8dae4041e'),
  ...Array(2).fill('pnpm/action-setup@0e279bb959325dab635dd2c09392533439d90093')
]

const getStep = (job: WorkflowJob, name: string): WorkflowStep => {
  const step = job.steps?.find((candidate) => candidate.name === name)
  if (!step) {
    throw new Error(`Missing workflow step: ${name}`)
  }
  return step
}

describe('PR Check workflow contracts', () => {
  it('keeps every quality gate independent, bounded, and pinned', () => {
    expect(Object.keys(workflow.jobs).sort()).toEqual([...expectedJobNames].sort())

    for (const job of Object.values(workflow.jobs).filter((candidate) => !candidate.uses)) {
      expect(job['runs-on']).toBe('ubuntu-24.04')
      expect(job['timeout-minutes']).toBeGreaterThan(0)
      expect(job.strategy).toBeUndefined()
    }

    const actionSteps = Object.values(workflow.jobs).flatMap((job) =>
      (job.steps ?? []).filter((step) => step.uses)
    )
    expect(actionSteps.map((step) => step.uses).sort()).toEqual([...expectedActionUses].sort())
    for (const step of actionSteps) {
      expect(step.uses).toMatch(/^[^@]+@[0-9a-f]{40}$/)
    }

    const checkoutSteps = actionSteps.filter((step) => step.uses?.startsWith('actions/checkout@'))
    expect(checkoutSteps).toHaveLength(3)
    for (const step of checkoutSteps) {
      expect(step.with).toMatchObject({
        'persist-credentials': false
      })
    }

    const setupNodeSteps = actionSteps.filter((step) =>
      step.uses?.startsWith('actions/setup-node@')
    )
    expect(setupNodeSteps).toHaveLength(2)
    for (const step of setupNodeSteps) {
      expect(step.with).toMatchObject({
        'node-version': '24.22.1',
        'package-manager-cache': false
      })
    }
  })

  it('prcheck runs on retargets to dev and isolates metadata edits', () => {
    const checkEvent = "github.event.action != 'edited' || github.event.changes.base"
    const metadataSuffix =
      "${{ github.event.action == 'edited' && !github.event.changes.base && '-metadata' || '' }}"
    expect(workflow.on.pull_request).toMatchObject({
      branches: ['dev'],
      types: expect.arrayContaining(['opened', 'synchronize', 'reopened', 'edited'])
    })
    expect(workflow.concurrency.group).toContain(metadataSuffix)
    for (const job of Object.values(workflow.jobs).filter((job) => !job.needs)) {
      expect(job.if).toBe(checkEvent)
    }
    expect(workflow.jobs['pr-required']).toMatchObject({
      name: `pr-required${metadataSuffix}`,
      if: `always() && (${checkEvent})`
    })
  })

  it('checks every incoming PR commit before static analysis', () => {
    const job = workflow.jobs.static
    const policy = getStep(job, 'Check PR commits')
    const checkout = job.steps?.find((step) => step.uses?.startsWith('actions/checkout@'))
    expect(checkout?.with?.['fetch-depth']).toBe(0)
    expect(policy.env).toMatchObject({
      BASE_SHA: '${{ github.event.pull_request.base.sha }}',
      HEAD_SHA: '${{ github.event.pull_request.head.sha }}'
    })
    expect(policy.run?.split('\n')).toEqual(
      expect.arrayContaining([
        'node scripts/check-commit-metadata.mjs --range "$BASE_SHA" "$HEAD_SHA"',
        'pnpm exec commitlint --from "$BASE_SHA" --to "$HEAD_SHA"'
      ])
    )
    expect(job.steps!.indexOf(policy)).toBeLessThan(job.steps!.indexOf(getStep(job, 'Lint')))
  })

  it('fails closed unless every required job succeeds', () => {
    const aggregateJob = workflow.jobs['pr-required']
    const aggregateStep = getStep(aggregateJob, 'Verify required PR checks')

    expect(aggregateJob.needs).toEqual(['static', 'test-shared', 'test-rust'])
    expect(aggregateJob.steps).toHaveLength(1)
    expect(aggregateStep.shell).toBe('bash')
    expect(aggregateStep.env).toEqual({
      STATIC_RESULT: '${{ needs.static.result }}',
      TEST_SHARED_RESULT: '${{ needs.test-shared.result }}',
      TEST_RUST_RESULT: '${{ needs.test-rust.result }}'
    })
    expect(aggregateStep.run).toContain('if [[ "${result}" != "success" ]]')
    for (const jobName of ['static', 'test-shared', 'test-rust']) {
      expect(aggregateStep.run).toContain(`require_success "${jobName}"`)
    }
    expect(aggregateStep.run).toContain('exit 1')
  })
})
