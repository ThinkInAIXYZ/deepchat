import { describe, expect, it, vi } from 'vitest'
import { parse } from 'yaml'

const fs = await vi.importActual<typeof import('node:fs')>('node:fs')
const path = await vi.importActual<typeof import('node:path')>('node:path')

interface WorkflowStep {
  uses?: string
  run?: string
  with?: Record<string, unknown>
}

interface Workflow {
  jobs: Record<string, { steps?: WorkflowStep[] }>
}

const repositoryRoot = process.cwd()
const WORKFLOW_INSTALL_COUNTS = {
  'prcheck.yml': 2,
  'nsh-build.yml': 1,
  'nsh-release.yml': 4,
  'nsh-beta-channel.yml': 0
}

const readWorkflow = (name: string): Workflow =>
  parse(
    fs.readFileSync(path.join(repositoryRoot, '.github', 'workflows', name), 'utf8')
  ) as Workflow

const getSteps = (workflow: Workflow): WorkflowStep[] =>
  Object.values(workflow.jobs).flatMap((job) => job.steps ?? [])

describe('pnpm workflow install contracts', () => {
  for (const [workflowName, expectedInstallCount] of Object.entries(WORKFLOW_INSTALL_COUNTS)) {
    it(`keeps ${workflowName} installs frozen without dependency caching`, () => {
      const steps = getSteps(readWorkflow(workflowName))
      const installCommands = steps.flatMap((step) =>
        step.run?.startsWith('pnpm install') ? [step.run] : []
      )

      expect(installCommands).toHaveLength(expectedInstallCount)
      for (const cmd of installCommands) {
        expect(
          cmd === 'pnpm install --frozen-lockfile' ||
            cmd === 'pnpm install --frozen-lockfile --ignore-scripts'
        ).toBe(true)
      }

      const setupNodeSteps = steps.filter((step) => step.uses?.startsWith('actions/setup-node@'))
      if (expectedInstallCount === 0) {
        expect(setupNodeSteps).toHaveLength(0)
      } else {
        expect(setupNodeSteps.length).toBeGreaterThan(0)
      }
      for (const step of setupNodeSteps) {
        expect(step.with).toMatchObject({
          'package-manager-cache': false
        })
      }
    })
  }
})
