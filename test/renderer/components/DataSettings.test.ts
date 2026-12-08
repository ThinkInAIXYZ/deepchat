import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, nextTick, reactive } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

const buttonStub = defineComponent({
  name: 'Button',
  props: {
    disabled: {
      type: Boolean,
      default: false
    }
  },
  emits: ['click'],
  template: '<button :disabled="disabled" @click="$emit(\'click\', $event)"><slot /></button>'
})

const passthroughStub = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((next, fail) => {
    resolve = next
    reject = fail
  })
  return { promise, resolve, reject }
}

const setup = async (
  options: {
    databaseSecurityGetStatus?: ReturnType<typeof vi.fn>
    realAlertDialog?: boolean
    syncInitialize?: ReturnType<typeof vi.fn>
    cloudConfig?: Record<string, unknown>
  } = {}
) => {
  vi.resetModules()

  const openExternal = vi.fn().mockResolvedValue(undefined)
  const browserClient = {
    openExternal,
    clearSandboxData: vi.fn().mockResolvedValue(true)
  }
  const syncStore = reactive({
    syncEnabled: true,
    syncFolderPath: '/tmp/deepchat-sync',
    lastSyncTime: 0,
    isBackingUp: false,
    isImporting: false,
    importResult: null,
    backups: [] as Array<{ fileName: string; createdAt: number; size: number }>,
    cloudConfig: {
      enabled: false,
      provider: 's3',
      endpoint: '',
      bucket: '',
      region: 'auto',
      prefix: 'deepchat-backups',
      accessKeyId: '',
      webdavUrl: '',
      webdavUsername: '',
      webdavFolder: 'deepchat-backups',
      hasSecret: false,
      hasWebdavPassword: false,
      safeStorageAvailable: true,
      ...options.cloudConfig
    },
    isCloudBusy: false,
    initialize: options.syncInitialize ?? vi.fn().mockResolvedValue(undefined),
    selectSyncFolder: vi.fn(),
    openSyncFolder: vi.fn(),
    refreshBackups: vi.fn().mockResolvedValue(undefined),
    startBackup: vi.fn().mockResolvedValue(null),
    importData: vi.fn().mockResolvedValue(null),
    clearImportResult: vi.fn(),
    setSyncEnabled: vi.fn(),
    setSyncFolderPath: vi.fn(),
    saveCloudConfig: vi.fn().mockImplementation((config) => {
      syncStore.cloudConfig = {
        ...syncStore.cloudConfig,
        ...config,
        enabled: config.enabled ?? syncStore.cloudConfig.enabled,
        hasSecret: Boolean(config.secretAccessKey) || syncStore.cloudConfig.hasSecret,
        hasWebdavPassword: Boolean(config.webdavPassword) || syncStore.cloudConfig.hasWebdavPassword
      }
      return Promise.resolve(syncStore.cloudConfig)
    }),
    testCloud: vi.fn().mockResolvedValue({
      success: true,
      message: 'sync.success.cloudConnected'
    }),
    uploadToCloud: vi.fn().mockResolvedValue({
      success: true,
      message: 'sync.success.cloudUploaded'
    }),
    pullFromCloud: vi.fn().mockResolvedValue({
      success: true,
      message: 'sync.success.cloudPulled',
      count: 1
    })
  })
  const uiSettingsStore = reactive({
    privacyModeEnabled: false,
    setPrivacyModeEnabled: vi.fn((value: boolean) => {
      uiSettingsStore.privacyModeEnabled = value
      return Promise.resolve()
    })
  })
  const databaseSecurityClient = {
    getStatus:
      options.databaseSecurityGetStatus ??
      vi.fn().mockResolvedValue({
        enabled: false,
        cipher: 'sqlcipher',
        safeStorageAvailable: true,
        safeStorageBackend: undefined,
        passwordStorage: 'none',
        manualUnlockRequired: false,
        migrationInProgress: false,
        lastMigrationAt: undefined
      }),
    enable: vi.fn().mockResolvedValue({
      enabled: true,
      cipher: 'sqlcipher',
      safeStorageAvailable: true,
      safeStorageBackend: undefined,
      passwordStorage: 'safeStorage',
      manualUnlockRequired: false,
      migrationInProgress: false,
      lastMigrationAt: Date.now()
    }),
    changePassword: vi.fn(),
    disable: vi.fn(),
    repairSchema: vi.fn().mockResolvedValue({
      startedAt: Date.now(),
      finishedAt: Date.now(),
      status: 'healthy',
      backupPath: null,
      diagnosisBeforeRepair: {
        checkedAt: Date.now(),
        isHealthy: true,
        issues: [],
        repairableIssues: [],
        manualIssues: []
      },
      diagnosisAfterRepair: {
        checkedAt: Date.now(),
        isHealthy: true,
        issues: [],
        repairableIssues: [],
        manualIssues: []
      },
      repairedIssues: [],
      remainingIssues: []
    })
  }
  const deviceClient = {
    resetDataByType: vi.fn().mockResolvedValue({ reset: true })
  }

  const configClient = {
    refreshProviderDb: vi.fn().mockResolvedValue({
      status: 'updated',
      lastUpdated: Date.now(),
      providersCount: 1
    })
  }
  const notifyRenderer = vi.fn(() => true)

  vi.doMock('@/stores/sync', () => ({
    useSyncStore: () => syncStore
  }))
  vi.doMock('@/stores/uiSettingsStore', () => ({
    useUiSettingsStore: () => uiSettingsStore
  }))
  vi.doMock('@/stores/language', () => ({
    useLanguageStore: () => ({
      dir: 'ltr'
    })
  }))
  vi.doMock('@api/DatabaseSecurityClient', () => ({
    createDatabaseSecurityClient: () => databaseSecurityClient
  }))
  vi.doMock('@api/BrowserClient', () => ({
    createBrowserClient: () => browserClient
  }))
  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: () => configClient
  }))
  vi.doMock('@api/DeviceClient', () => ({
    createDeviceClient: () => deviceClient
  }))
  vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
    notifyRenderer
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) => {
        const translated =
          (
            {
              'common.error.operationFailed': 'Operation failed',
              'common.unknownError': 'Unknown error',
              'settings.common.privacyMode': 'Privacy Mode',
              'settings.common.privacyModeDescription':
                'Stop automatic outbound requests owned by DeepChat:',
              'settings.common.privacyModeAutoUpdate': 'App update checks',
              'settings.common.privacyModeProviderDb': 'Provider and model metadata refresh',
              'settings.common.privacyModeAcpRegistry': 'ACP Registry refresh and icon sync',
              'settings.common.privacyModeNpmRegistry': 'MCP npm registry auto-detect',
              'settings.common.privacyModeManualActions':
                'Manual checks and manual refresh actions stay available.',
              'settings.common.privacyModeIntegrations':
                'Configured third-party integrations stay available.',
              'settings.data.cloudSync.providerR2': 'Cloudflare R2',
              'settings.data.cloudSync.providerCustom': 'Custom S3-compatible',
              'settings.data.cloudSync.r2SecretApiTokenError':
                'Use the S3 Secret Access Key, not the Cloudflare API token value.',
              'settings.data.cloudSync.saveAndTest': 'Save and Test',
              'settings.data.cloudSync.saveOnly': 'Save Only',
              'settings.data.cloudSync.testSuccessTitle': 'Connection succeeded',
              'settings.data.modelConfigUpdate.linkLabel': 'ThinkInAIXYZ/PublicProviderConf'
            } as Record<string, string>
          )[key] ?? key
        return params?.result ? `${translated}: ${String(params.result)}` : translated
      }
    })
  }))
  vi.doMock('../../../src/renderer/settings/stores/tunnelSync', () => ({
    useTunnelSyncStore: vi.fn()
  }))
  vi.doMock('pinia', async () => {
    const vue = await vi.importActual<typeof import('vue')>('vue')
    return {
      storeToRefs: () => ({
        backups: vue.toRef(syncStore, 'backups'),
        isBackingUp: vue.toRef(syncStore, 'isBackingUp'),
        isImporting: vue.toRef(syncStore, 'isImporting'),
        cloudConfig: vue.toRef(syncStore, 'cloudConfig'),
        isCloudBusy: vue.toRef(syncStore, 'isCloudBusy')
      })
    }
  })

  const DataSettings = (await import('../../../src/renderer/settings/components/DataSettings.vue'))
    .default

  const wrapper = mount(DataSettings, {
    ...(options.realAlertDialog ? { attachTo: document.body } : {}),
    global: {
      stubs: {
        TunnelSyncSettings: true,
        ScrollArea: passthroughStub('ScrollArea'),
        Icon: true,
        Dialog: passthroughStub('Dialog'),
        DialogContent: passthroughStub('DialogContent'),
        DialogDescription: passthroughStub('DialogDescription'),
        DialogFooter: passthroughStub('DialogFooter'),
        DialogHeader: passthroughStub('DialogHeader'),
        DialogTitle: passthroughStub('DialogTitle'),
        DialogTrigger: passthroughStub('DialogTrigger'),
        AlertDialog: options.realAlertDialog ? false : passthroughStub('AlertDialog'),
        AlertDialogAction: options.realAlertDialog ? false : buttonStub,
        AlertDialogAsyncAction: options.realAlertDialog ? false : buttonStub,
        AlertDialogCancel: options.realAlertDialog ? false : buttonStub,
        AlertDialogContent: options.realAlertDialog ? false : passthroughStub('AlertDialogContent'),
        AlertDialogDescription: options.realAlertDialog
          ? false
          : passthroughStub('AlertDialogDescription'),
        AlertDialogFooter: options.realAlertDialog ? false : passthroughStub('AlertDialogFooter'),
        AlertDialogHeader: options.realAlertDialog ? false : passthroughStub('AlertDialogHeader'),
        AlertDialogTitle: options.realAlertDialog ? false : passthroughStub('AlertDialogTitle'),
        AlertDialogTrigger: options.realAlertDialog ? false : passthroughStub('AlertDialogTrigger'),
        DcButton: buttonStub,
        Input: defineComponent({
          name: 'Input',
          props: {
            modelValue: {
              type: String,
              default: ''
            }
          },
          emits: ['update:modelValue'],
          template:
            '<input :value="modelValue" @input="$emit(\'update:modelValue\', $event.target.value)" />'
        }),
        Switch: defineComponent({
          name: 'Switch',
          inheritAttrs: false,
          props: {
            modelValue: {
              type: Boolean,
              default: false
            }
          },
          emits: ['update:modelValue'],
          template:
            '<button v-bind="$attrs" @click="$emit(\'update:modelValue\', !modelValue)"><slot /></button>'
        }),
        RadioGroup: passthroughStub('RadioGroup'),
        RadioGroupItem: passthroughStub('RadioGroupItem'),
        Label: passthroughStub('Label'),
        Separator: passthroughStub('Separator'),
        Select: passthroughStub('Select'),
        SelectContent: passthroughStub('SelectContent'),
        SelectItem: passthroughStub('SelectItem'),
        SelectTrigger: passthroughStub('SelectTrigger'),
        SelectValue: passthroughStub('SelectValue')
      }
    }
  })

  await flushPromises()

  return {
    openExternal,
    browserClient,
    wrapper,
    syncStore,
    uiSettingsStore,
    databaseSecurityClient,
    deviceClient,
    configClient,
    notifyRenderer
  }
}

const findButtonByText = (wrapper: ReturnType<typeof mount>, text: string, label: string) => {
  const button = wrapper.findAllComponents(buttonStub).find((item) => item.text().includes(text))

  if (!button) {
    throw new Error(`${label} button not found`)
  }

  return button
}

const findRefreshButton = (wrapper: ReturnType<typeof mount>) =>
  findButtonByText(wrapper, 'settings.data.modelConfigUpdate', 'Refresh provider DB')

const findRepairButton = (wrapper: ReturnType<typeof mount>) =>
  findButtonByText(wrapper, 'settings.data.databaseRepair', 'Repair database')

const findResetEntryButton = (wrapper: ReturnType<typeof mount>) =>
  findButtonByText(wrapper, 'settings.data.resetData', 'Reset data')

const findResetConfirmButton = (wrapper: ReturnType<typeof mount>) =>
  findButtonByText(wrapper, 'settings.data.confirmReset', 'Reset confirm')

const findClearSandboxConfirmButton = (wrapper: ReturnType<typeof mount>) =>
  findButtonByText(wrapper, 'settings.data.yoBrowser.confirmAction', 'Clear YoBrowser sandbox')

describe('DataSettings', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  afterEach(() => {
    document.body.innerHTML = ''
  })

  it('keeps long sync failure text wrapped inside the error dialog', async () => {
    const { wrapper, syncStore } = await setup()
    syncStore.importResult = {
      success: false,
      message:
        'Unexpected (permanent) at list, context: { uri: https://account.r2.cloudflarestorage.com/deepchat?list-type=2&prefix=deepchat-backups%2F, response: Parts { status: 401, headers: {"content-type":"application/xml"} } } => S3Error { code: "Unauthorized", message: "Unauthorized" }'
    }
    await nextTick()

    const description = wrapper.get('[data-testid="sync-error-dialog-description"]')
    expect(description.classes()).toEqual(
      expect.arrayContaining([
        'max-h-[40vh]',
        'overflow-y-auto',
        'whitespace-pre-wrap',
        'break-words'
      ])
    )
    expect(description.text()).toBe('sync.error.importFailed')
    expect(description.text()).not.toContain('Unauthorized')
    expect(description.text()).not.toContain('cloudflarestorage.com')
    expect(wrapper.get('[data-testid="sync-error-dialog-footer"]').exists()).toBe(true)
    expect(wrapper.get('[data-testid="sync-error-dialog-confirm"]').exists()).toBe(true)
  })

  it('reports cloud connection failures as an inline error after the persisted config snapshot', async () => {
    const { wrapper, syncStore, notifyRenderer } = await setup()
    syncStore.testCloud.mockResolvedValueOnce({
      success: false,
      message: 'sync.error.cloudComponentUnavailable'
    })

    await wrapper.get('#cloud-endpoint').setValue('https://account.r2.cloudflarestorage.com/')
    await wrapper.get('#cloud-bucket').setValue('deepchat')
    await wrapper.get('#cloud-access-key-id').setValue('access-key')
    await wrapper.get('[data-testid="cloud-secret-input"]').setValue('secret-key')
    await wrapper.get('[data-testid="cloud-save-test"]').trigger('click')
    await flushPromises()

    expect(notifyRenderer).not.toHaveBeenCalledWith(
      expect.objectContaining({ code: 'settings.data.cloud.testFailed' })
    )
    expect(wrapper.get('[role="alert"]').text()).toContain('sync.error.cloudComponentUnavailable')
  })

  it('blocks Cloudflare API token values in the R2 secret field', async () => {
    const { wrapper, syncStore } = await setup()

    await wrapper.get('#cloud-endpoint').setValue('https://account.r2.cloudflarestorage.com')
    await wrapper.get('#cloud-bucket').setValue('deepchat')
    await wrapper.get('#cloud-access-key-id').setValue('access-key')
    await wrapper.get('[data-testid="cloud-secret-input"]').setValue('cfat_example')

    expect(wrapper.get('[data-testid="cloud-secret-token-error"]').text()).toContain(
      'Use the S3 Secret Access Key'
    )
    expect(wrapper.get('[data-testid="cloud-save-test"]').attributes('disabled')).toBeDefined()
    expect(syncStore.saveCloudConfig).not.toHaveBeenCalled()
  })

  it('falls back a blank custom S3 region to auto when saving cloud config', async () => {
    const { wrapper, syncStore } = await setup()

    await wrapper.get('[data-testid="cloud-provider-custom"]').trigger('keydown', { key: 'Enter' })
    await nextTick()
    await wrapper.get('#cloud-endpoint').setValue('https://minio.example.com/')
    await wrapper.get('#cloud-bucket').setValue('deepchat')
    await wrapper.get('#cloud-region').setValue('')
    await wrapper.get('#cloud-access-key-id').setValue('access-key')
    await wrapper.get('[data-testid="cloud-secret-input"]').setValue('secret-key')

    expect(wrapper.get('[data-testid="cloud-save-only"]').attributes('disabled')).toBeUndefined()

    await wrapper.get('[data-testid="cloud-save-only"]').trigger('click')
    await flushPromises()

    expect(syncStore.saveCloudConfig).toHaveBeenCalledWith({
      provider: 's3',
      endpoint: 'https://minio.example.com',
      bucket: 'deepchat',
      region: 'auto',
      prefix: 'deepchat-backups',
      accessKeyId: 'access-key',
      secretAccessKey: 'secret-key'
    })
  })

  it('saves and tests a WebDAV destination, then enables upload', async () => {
    const { wrapper, syncStore } = await setup()
    const uploadButton = () => findButtonByText(wrapper, 'settings.data.cloudSync.upload', 'Upload')

    await wrapper.get('[data-testid="cloud-provider-webdav"]').trigger('keydown', { key: 'Enter' })
    await nextTick()
    expect(wrapper.find('#cloud-endpoint').exists()).toBe(false)
    expect(uploadButton().attributes('disabled')).toBeDefined()

    await wrapper.get('#cloud-webdav-url').setValue('https://dav.example.com/dav/')
    await wrapper.get('#cloud-webdav-username').setValue('me')
    expect(wrapper.get('[data-testid="cloud-save-test"]').attributes('disabled')).toBeDefined()
    await wrapper.get('[data-testid="cloud-webdav-password-input"]').setValue('app-password')
    await wrapper.get('[data-testid="cloud-save-test"]').trigger('click')
    await flushPromises()

    expect(syncStore.saveCloudConfig).toHaveBeenCalledWith({
      provider: 'webdav',
      webdavUrl: 'https://dav.example.com/dav',
      webdavUsername: 'me',
      webdavFolder: 'deepchat-backups',
      webdavPassword: 'app-password'
    })
    expect(syncStore.testCloud).toHaveBeenCalled()
    expect(uploadButton().attributes('disabled')).toBeUndefined()
  })

  it('reopens the saved WebDAV root and requires a password for another server', async () => {
    const { wrapper } = await setup({
      cloudConfig: {
        provider: 'webdav',
        webdavUrl: 'https://dav.example.com/dav',
        webdavUsername: 'me',
        webdavFolder: '',
        hasWebdavPassword: true
      }
    })

    expect((wrapper.get('#cloud-webdav-url').element as HTMLInputElement).value).toBe(
      'https://dav.example.com/dav'
    )
    expect((wrapper.get('#cloud-webdav-folder').element as HTMLInputElement).value).toBe('')
    expect(
      findButtonByText(wrapper, 'settings.data.cloudSync.upload', 'Upload').attributes('disabled')
    ).toBeUndefined()
    await wrapper.get('#cloud-webdav-url').setValue('https://other.example.com/dav')
    const saveAndTest = wrapper.get('[data-testid="cloud-save-test"]')
    expect(
      findButtonByText(wrapper, 'settings.data.cloudSync.upload', 'Upload').attributes('disabled')
    ).toBeDefined()
    expect(saveAndTest.attributes('disabled')).toBeDefined()
    await wrapper.get('#cloud-webdav-password').setValue('replacement')
    expect(saveAndTest.attributes('disabled')).toBeUndefined()
  })

  it('updates privacy mode from the data settings page', async () => {
    const { wrapper, uiSettingsStore } = await setup()

    await wrapper.get('[data-testid="privacy-mode-switch"]').trigger('click')

    expect(uiSettingsStore.setPrivacyModeEnabled).toHaveBeenCalledWith(true)
  })

  it('wires the privacy switch to its visible label and description', async () => {
    const { wrapper } = await setup()

    const privacySwitch = wrapper.get('[data-testid="privacy-mode-switch"]')

    expect(privacySwitch.attributes('aria-labelledby')).toBe('privacy-mode-label')
    expect(privacySwitch.attributes('aria-describedby')).toBe('privacy-mode-desc')
    expect(wrapper.get('#privacy-mode-label').text()).toContain('Privacy Mode')
    expect(wrapper.get('#privacy-mode-desc').text()).toContain(
      'Stop automatic outbound requests owned by DeepChat:'
    )
  })

  it('imports the downloaded encrypted cloud backup when another backup is listed first', async () => {
    const { wrapper, syncStore } = await setup()
    Object.assign(syncStore.cloudConfig, {
      enabled: true,
      endpoint: 'https://storage.example.com',
      bucket: 'backups',
      accessKeyId: 'fixture-key',
      hasSecret: true
    })
    syncStore.backups = [
      { fileName: 'backup-other.zip', createdAt: 2, size: 200 },
      { fileName: 'backup-from-cloud.zip', createdAt: 1, size: 100 }
    ]
    syncStore.pullFromCloud.mockResolvedValue({
      success: false,
      message: 'sync.error.encryptedBackupPasswordMissing',
      fileName: 'backup-from-cloud.zip'
    })
    const vm = wrapper.vm as unknown as {
      cloudPullMode: string
      handlePullFromCloud(): Promise<void>
      handleImport(): Promise<void>
    }
    await nextTick()
    vm.cloudPullMode = 'overwrite'
    await vm.handlePullFromCloud()
    await flushPromises()
    await wrapper.get('#legacy-backup-password').setValue('legacy-secret')
    await vm.handleImport()
    expect(syncStore.importData).toHaveBeenCalledWith(
      'backup-from-cloud.zip',
      'overwrite',
      'legacy-secret'
    )
  })

  it('reports privacy update failures as an error toast without exposing transport details', async () => {
    const { wrapper, uiSettingsStore, notifyRenderer } = await setup()

    uiSettingsStore.setPrivacyModeEnabled = vi.fn().mockRejectedValue(new Error('IPC failed'))

    await wrapper.get('[data-testid="privacy-mode-switch"]').trigger('click')
    await flushPromises()

    expect(notifyRenderer).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'error',
        code: 'settings.privacy.updateFailed',
        title: 'Operation failed'
      })
    )
    expect(wrapper.text()).not.toContain('IPC failed')
  })

  it('calls refreshProviderDb, shows loading state, then reports a transient result', async () => {
    const { wrapper, configClient, notifyRenderer } = await setup()

    let resolveRefresh:
      | ((value: { status: string; lastUpdated: number; providersCount: number }) => void)
      | null = null
    configClient.refreshProviderDb.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveRefresh = resolve
      })
    )

    await findRefreshButton(wrapper).trigger('click')
    await nextTick()

    const loadingButton = findRefreshButton(wrapper)
    expect(loadingButton.attributes('disabled')).toBeDefined()
    expect(loadingButton.text()).toContain('settings.data.modelConfigUpdate.updating')

    resolveRefresh?.({
      status: 'updated',
      lastUpdated: Date.now(),
      providersCount: 3
    })
    await flushPromises()

    expect(configClient.refreshProviderDb).toHaveBeenCalledWith(true)
    expect(notifyRenderer).toHaveBeenCalledWith({
      kind: 'success',
      code: 'settings.data.modelConfig.updated',
      title: 'settings.data.modelConfigUpdate.updatedTitle',
      description: 'settings.data.modelConfigUpdate.updatedDescription'
    })
  })

  it('disables schema repair during backup and blocks both click and auto-run paths', async () => {
    const { wrapper, syncStore, databaseSecurityClient } = await setup()

    syncStore.isBackingUp = true
    await nextTick()

    expect(findRepairButton(wrapper).attributes('disabled')).toBeDefined()

    findRepairButton(wrapper).vm.$emit('click')
    window.dispatchEvent(
      new CustomEvent('deepchat:settings-section', {
        detail: { section: 'database-repair' }
      })
    )
    await flushPromises()

    expect(databaseSecurityClient.repairSchema).not.toHaveBeenCalled()
  })

  it('renders repair summary and manual hint after a repair run with remaining issues', async () => {
    const { wrapper, databaseSecurityClient } = await setup()

    databaseSecurityClient.repairSchema.mockResolvedValueOnce({
      startedAt: Date.now(),
      finishedAt: Date.now(),
      status: 'repaired',
      backupPath: null,
      diagnosisBeforeRepair: {
        checkedAt: Date.now(),
        isHealthy: false,
        issues: [],
        repairableIssues: [],
        manualIssues: []
      },
      diagnosisAfterRepair: {
        checkedAt: Date.now(),
        isHealthy: false,
        issues: [],
        repairableIssues: [],
        manualIssues: []
      },
      repairedIssues: [
        {
          kind: 'missing_column',
          table: 'deepchat_sessions',
          name: 'reasoning_effort',
          repairable: true,
          message: 'Missing column reasoning_effort'
        }
      ],
      remainingIssues: [
        {
          kind: 'column_type_mismatch',
          table: 'messages',
          name: 'metadata',
          repairable: false,
          message: 'Column metadata type mismatch',
          expectedType: 'TEXT',
          actualType: 'BLOB'
        }
      ]
    })

    await findRepairButton(wrapper).trigger('click')
    await flushPromises()

    expect(wrapper.text()).toContain('settings.data.databaseRepair.lastResultLabel')
    expect(wrapper.text()).toContain('settings.data.databaseRepair.manualHint')
  })

  it('clears YoBrowser sandbox data through BrowserClient', async () => {
    const { wrapper, browserClient, notifyRenderer } = await setup()

    await findClearSandboxConfirmButton(wrapper).trigger('click')
    await flushPromises()

    expect(browserClient.clearSandboxData).toHaveBeenCalledTimes(1)
    expect(notifyRenderer).toHaveBeenCalledWith({
      kind: 'success',
      code: 'settings.data.sandbox.cleared',
      title: 'settings.data.yoBrowser.clearedTitle',
      description: 'settings.data.yoBrowser.clearedDescription'
    })
  })

  it('keeps the sandbox confirmation open when clearing fails', async () => {
    const { wrapper, browserClient, notifyRenderer } = await setup({ realAlertDialog: true })
    browserClient.clearSandboxData.mockRejectedValueOnce(
      new Error('Failed to delete /private/sandbox/session')
    )
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    notifyRenderer.mockClear()

    await wrapper.get('[data-testid="yobrowser-clear-sandbox-button"]').trigger('click')
    await flushPromises()
    document
      .querySelector<HTMLButtonElement>('[data-testid="yobrowser-clear-sandbox-confirm"]')!
      .click()
    await flushPromises()

    const sandboxConfirm = document.querySelector('[data-testid="yobrowser-clear-sandbox-confirm"]')
    expect(sandboxConfirm?.closest('[data-slot="alert-dialog-content"]')?.textContent).toContain(
      'settings.data.yoBrowser.clearFailedTitle'
    )
    expect(notifyRenderer).not.toHaveBeenCalled()
    expect(document.body.textContent).not.toContain('/private/sandbox/session')
    expect(document.querySelector('[data-testid="yobrowser-clear-sandbox-confirm"]')).not.toBeNull()

    document
      .querySelector<HTMLButtonElement>('[data-testid="yobrowser-clear-sandbox-confirm"]')!
      .click()
    await flushPromises()

    expect(browserClient.clearSandboxData).toHaveBeenCalledTimes(2)
    expect(
      (wrapper.vm as unknown as { isClearSandboxDialogOpen: boolean }).isClearSandboxDialogOpen
    ).toBe(false)
    expect(notifyRenderer).toHaveBeenCalledOnce()
    expect(notifyRenderer).toHaveBeenCalledWith({
      kind: 'success',
      code: 'settings.data.sandbox.cleared',
      title: 'settings.data.yoBrowser.clearedTitle',
      description: 'settings.data.yoBrowser.clearedDescription'
    })
    consoleError.mockRestore()
    wrapper.unmount()
  })

  it('keeps reset data enabled when sync is disabled', async () => {
    const { wrapper, syncStore } = await setup()

    syncStore.syncEnabled = false
    await nextTick()

    expect(findResetEntryButton(wrapper).attributes('disabled')).toBeUndefined()
    expect(findResetConfirmButton(wrapper).attributes('disabled')).toBeUndefined()
  })

  it('disables reset actions during import and blocks the reset handler', async () => {
    const { wrapper, syncStore, deviceClient } = await setup()

    syncStore.isImporting = true
    await nextTick()

    expect(findResetEntryButton(wrapper).attributes('disabled')).toBeDefined()
    expect(findResetConfirmButton(wrapper).attributes('disabled')).toBeDefined()

    findResetConfirmButton(wrapper).vm.$emit('click', new MouseEvent('click'))
    await flushPromises()

    expect(deviceClient.resetDataByType).not.toHaveBeenCalled()
  })

  it('defaults reset type to chat when opening the reset dialog', async () => {
    const { wrapper, deviceClient } = await setup()

    await wrapper.find('[data-testid="danger-zone-reset-option-all"]').trigger('click')
    await findResetEntryButton(wrapper).trigger('click')
    await findResetConfirmButton(wrapper).trigger('click')
    await flushPromises()

    expect(deviceClient.resetDataByType).toHaveBeenCalledWith('chat')
  })

  it('calls resetDataByType with the selected dialog reset type', async () => {
    const { wrapper, deviceClient } = await setup()

    await findResetEntryButton(wrapper).trigger('click')
    await wrapper.find('[data-testid="danger-zone-reset-option-knowledge"]').trigger('click')
    await findResetConfirmButton(wrapper).trigger('click')
    await flushPromises()

    expect(deviceClient.resetDataByType).toHaveBeenCalledWith('knowledge')
  })

  it('keeps reset failures in the confirmation surface without exposing details', async () => {
    const { wrapper, deviceClient, notifyRenderer } = await setup({ realAlertDialog: true })
    const pending = deferred<{ reset: boolean }>()
    deviceClient.resetDataByType.mockReturnValueOnce(pending.promise)
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)

    await findResetEntryButton(wrapper).trigger('click')
    await flushPromises()
    const resetConfirm = wrapper
      .findAllComponents({ name: 'AlertDialogAsyncAction' })
      .find((candidate) => candidate.attributes('data-testid') === 'danger-zone-reset-confirm')
    if (!resetConfirm) throw new Error('Reset confirmation button not found')
    await resetConfirm.trigger('click')
    const resetContent = resetConfirm.element.closest('[data-slot="alert-dialog-content"]')
    await vi.waitFor(() => {
      expect(deviceClient.resetDataByType).toHaveBeenCalledOnce()
      expect(resetConfirm.attributes('disabled')).toBeDefined()
    })
    resetContent
      ?.querySelector<HTMLElement>('[data-testid="danger-zone-reset-option-knowledge"]')
      ?.click()
    expect((wrapper.vm as unknown as { resetType: string }).resetType).toBe('chat')

    pending.reject(new Error('Unable to reset /private/deepchat.db'))
    await flushPromises()

    await vi.waitFor(() => {
      expect(notifyRenderer).toHaveBeenCalledWith(
        expect.objectContaining({
          kind: 'error',
          code: 'settings.data.reset.failed',
          title: 'Operation failed'
        })
      )
    })
    expect(document.body.textContent).not.toContain('/private/deepchat.db')
    expect((wrapper.vm as unknown as { isResetDialogOpen: boolean }).isResetDialogOpen).toBe(true)
    expect(resetConfirm.element.isConnected).toBe(true)

    await resetConfirm.trigger('click')
    await vi.waitFor(() => {
      expect(deviceClient.resetDataByType).toHaveBeenCalledTimes(2)
    })

    expect((wrapper.vm as unknown as { isResetDialogOpen: boolean }).isResetDialogOpen).toBe(false)
    consoleError.mockRestore()
    wrapper.unmount()
  })
})
