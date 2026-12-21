import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'

describe('session boundary composition', () => {
  it('finishes config migration before connecting module settings', async () => {
    const { readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')
    const mainProcessSource = readFileSync(
      path.resolve(process.cwd(), 'src/main/app/mainProcess.ts'),
      'utf8'
    )

    const migration = mainProcessSource.indexOf('migrateConfigStorage({')
    const settingsConnection = mainProcessSource.indexOf('settingsStore.attachDatabase(')
    const mcpConnection = mainProcessSource.indexOf('mcpSettings.connectDatabase(')
    const providerCreation = mainProcessSource.indexOf('previousAppVersion:')

    expect(migration).toBeGreaterThanOrEqual(0)
    expect(migration).toBeLessThan(settingsConnection)
    expect(settingsConnection).toBeLessThan(mcpConnection)
    expect(mcpConnection).toBeLessThan(providerCreation)
    expect(mainProcessSource).not.toContain('providerSettings.attachDatabase(')
  })

  it('finishes migrations and Skill initialization before the initial window', async () => {
    const { readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')
    const coreCompositionSource = readFileSync(
      path.resolve(process.cwd(), 'src/main/app/coreComposition.ts'),
      'utf8'
    )
    const startupStart = coreCompositionSource.lastIndexOf('dependencies.bindControl(control)')
    const startupSource = coreCompositionSource.slice(startupStart)

    expect(startupSource.indexOf('await runAcpRegistryMigration()')).toBeLessThan(
      startupSource.indexOf('init(dependencies.startupRunId)')
    )
    expect(
      startupSource.indexOf('await runBuiltinMcpAllowlistCompatibilityMigration(')
    ).toBeLessThan(startupSource.indexOf('await initializeSkills()'))
    expect(startupSource.indexOf('await initializeSkills()')).toBeLessThan(
      startupSource.indexOf("createAppWindow({ initialRoute: 'chat' })")
    )
    expect(
      startupSource.indexOf('await agentSettings.retryPendingDeletedAgentSkillCleanup()')
    ).toBeLessThan(startupSource.indexOf("createAppWindow({ initialRoute: 'chat' })"))
    expect(startupSource.indexOf("createAppWindow({ initialRoute: 'chat' })")).toBeLessThan(
      startupSource.indexOf('init(dependencies.startupRunId)')
    )
  })

  it('does not let app activation create a chat window during startup migration', async () => {
    const { readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')
    const compositionSource = readFileSync(
      path.resolve(process.cwd(), 'src/main/app/composition.ts'),
      'utf8'
    )
    const activateStart = compositionSource.indexOf("app.on('activate'")
    const activateEnd = compositionSource.indexOf("app.on('did-resign-active'", activateStart)
    const activateSource = compositionSource.slice(activateStart, activateEnd)

    expect(activateSource).toContain('if (!isRunning()) return')
    expect(activateSource).toContain("createAppWindow({ initialRoute: 'chat' })")
  })

  it('registers Plugin contributions before Skill migration through one startup barrier', async () => {
    const { readFileSync } = await vi.importActual<typeof import('node:fs')>('node:fs')
    const compositionSource = readFileSync(
      path.resolve(process.cwd(), 'src/main/app/coreComposition.ts'),
      'utf8'
    )
    const skillsStart = compositionSource.indexOf('async function initializeSkills()')
    const pluginsStart = compositionSource.indexOf('async function initializePlugins()')
    const syncStart = compositionSource.indexOf('async function initializeSkillSyncScan()')
    const mcpStart = compositionSource.indexOf('async function initializeMcp()')
    const skillsSource = compositionSource.slice(skillsStart, pluginsStart)
    const pluginsSource = compositionSource.slice(pluginsStart, syncStart)
    const mcpSource = compositionSource.slice(
      mcpStart,
      compositionSource.indexOf('\n  }', mcpStart)
    )

    expect(compositionSource.match(/pluginService\.initialize\(\)/g)).toHaveLength(1)
    expect(pluginsSource).toContain('const initialization = pluginService.initialize()')
    expect(pluginsSource).toContain('pluginInitializationPromise = null')
    expect(skillsSource.indexOf('await initializePlugins()')).toBeLessThan(
      skillsSource.indexOf('await skillService.initialize()')
    )
    expect(mcpSource.indexOf('await initializePlugins()')).toBeLessThan(
      mcpSource.indexOf('await mcpService.initialize()')
    )
    expect(mcpSource.indexOf('await proxyConfig.whenReady()')).toBeLessThan(
      mcpSource.indexOf('await mcpService.initialize()')
    )
  })
})
