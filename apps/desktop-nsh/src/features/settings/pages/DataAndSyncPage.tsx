import { effect, Scroll, signal, Text, View } from 'nsh'
import { Button as BaseButton } from 'nsh/base'
import type { CloudSyncConfigView } from '@shared/types/sync'
import { isSameWebdavAccount } from '@shared/webdav'
import {
  coreStatus,
  createConfigClient,
  createDatabaseSecurityClient,
  createDeviceClient,
  createSyncClient,
  SecretMigration,
  showNativeOpenDialog
} from '../../../api'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  RadioGroup,
  Select,
  StatusPill,
  Switch,
  tr
} from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'
import { TunnelSyncSection } from '../components/TunnelSyncSection'

interface BackupEntry {
  fileName: string
  createdAt?: number
  size?: number
}

function formatBackupSize(bytes?: number): string {
  if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes <= 0) return ''
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${Math.round(bytes)} B`
}

function formatBackupLabel(entry: BackupEntry): string {
  const parts = [entry.fileName]
  if (typeof entry.createdAt === 'number' && entry.createdAt > 0) {
    parts.push(new Date(entry.createdAt).toLocaleString())
  }
  const sz = formatBackupSize(entry.size)
  if (sz) parts.push(sz)
  return parts.join(' · ')
}

/**
 * Strips any credentials, bearer tokens, basic auth userinfo, or AWS signatures from error strings
 * before rendering to UI or toasts (J08 security requirement).
 */
function sanitizeErrorMessage(raw: unknown): string {
  const text = raw instanceof Error ? raw.message : String(raw ?? '')
  if (!text) return tr('common.error.operationFailed')
  if (/^sync\.[a-zA-Z0-9_.-]+$/.test(text.trim())) {
    return tr(text.trim())
  }
  return text
    .replace(/(https?:\/\/)([^:@/\s]+):([^@/\s]+)@/gi, '$1***:***@')
    .replace(
      /(authorization\s*[:=]\s*)(bearer\s+|basic\s+|aws4-hmac-sha256\s+)?[^\s,;]+/gi,
      '$1[redacted]'
    )
    .replace(/((?:secret|password|token|access_?key|api_?key)[\s:=]+)[^\s,;'"&]+/gi, '$1[redacted]')
    .slice(0, 300)
}

export function DataAndSyncPage() {
  const syncEnabled = signal(false)
  const syncFolderPath = signal('')
  const dbEncrypted = signal(false)
  const dbStatusLabel = signal('SQLite')
  const migrationStatus = signal<{
    legacyCount: number
    migratedCount: number
    hasBackup: boolean
  } | null>(null)
  const backups = signal<BackupEntry[]>([])
  const backupSearch = signal('')
  const selectedBackupFile = signal<string>('')
  const backingUp = signal(false)
  const backupError = signal<string | null>(null)

  // Local restore dialog state (J04, J05, J06)
  const restoreDialogOpen = signal(false)
  const restoreMode = signal<'increment' | 'overwrite'>('increment')
  const legacyPassword = signal('')
  const restoring = signal(false)
  const restoreError = signal<string | null>(null)
  const restorePasswordNeeded = signal(false)
  const localOverwriteConfirmOpen = signal(false)

  // Cloud Sync (S3 / R2 / WebDAV) (J05, J08, Q06)
  const savedCloudConfig = signal<CloudSyncConfigView | null>(null)
  const cloudProvider = signal<'s3' | 'webdav'>('s3')
  const cloudEndpoint = signal('')
  const cloudBucket = signal('')
  const cloudRegion = signal('auto')
  const cloudPrefix = signal('')
  const cloudAccessKeyId = signal('')
  const cloudSecretAccessKey = signal('')
  const cloudWebdavUrl = signal('')
  const cloudWebdavUser = signal('')
  const cloudWebdavPass = signal('')
  const cloudWebdavFolder = signal('')
  const cloudSaving = signal(false)
  const cloudTesting = signal(false)
  const cloudPullMode = signal<'increment' | 'overwrite'>('increment')
  const cloudOverwriteConfirmOpen = signal(false)
  const cloudUploadState = signal<'idle' | 'running' | 'success' | 'error'>('idle')
  const cloudPullState = signal<'idle' | 'running' | 'success' | 'error'>('idle')
  const cloudActiveAction = signal<'upload' | 'pull' | null>(null)
  const cloudErrorText = signal<string | null>(null)
  const cloudLastFailedAction = signal<'upload' | 'pull' | null>(null)
  let hydrated = false

  const applyCloudConfig = (
    cfg: CloudSyncConfigView,
    options: { preserveProvider?: boolean } = {}
  ) => {
    savedCloudConfig.set(cfg)
    if (!options.preserveProvider) {
      cloudProvider.set(cfg.provider === 'webdav' ? 'webdav' : 's3')
    }
    cloudEndpoint.set(typeof cfg.endpoint === 'string' ? cfg.endpoint : '')
    cloudBucket.set(typeof cfg.bucket === 'string' ? cfg.bucket : '')
    cloudRegion.set(typeof cfg.region === 'string' && cfg.region ? cfg.region : 'auto')
    cloudPrefix.set(typeof cfg.prefix === 'string' ? cfg.prefix : '')
    cloudAccessKeyId.set(typeof cfg.accessKeyId === 'string' ? cfg.accessKeyId : '')
    cloudSecretAccessKey.set('')
    cloudWebdavUrl.set(typeof cfg.webdavUrl === 'string' ? cfg.webdavUrl : '')
    cloudWebdavUser.set(typeof cfg.webdavUsername === 'string' ? cfg.webdavUsername : '')
    cloudWebdavFolder.set(typeof cfg.webdavFolder === 'string' ? cfg.webdavFolder : '')
    cloudWebdavPass.set('')
  }

  const hasStoredCloudSecret = () => Boolean(savedCloudConfig()?.hasSecret)
  const hasStoredWebdavPassword = () => {
    const saved = savedCloudConfig()
    if (!saved?.hasWebdavPassword) return false
    return isSameWebdavAccount(saved, {
      webdavUrl: cloudWebdavUrl(),
      webdavUsername: cloudWebdavUser()
    })
  }

  const refresh = async () => {
    try {
      const rawMig = SecretMigration.inspectStatus(null)
      const parsed = JSON.parse(rawMig) as {
        legacyCount?: number
        migratedCount?: number
        hasBackup?: boolean
      }
      migrationStatus.set({
        legacyCount: parsed.legacyCount ?? 0,
        migratedCount: parsed.migratedCount ?? 0,
        hasBackup: Boolean(parsed.hasBackup)
      })
    } catch {
      migrationStatus.set(null)
    }

    if (coreStatus().state !== 'ready') return
    try {
      const cfg = createConfigClient()
      const sync = createSyncClient()
      const [sEnabled, sFolder, dbStatus, backupList, cloudCfg] = await Promise.all([
        cfg.getSyncEnabled().catch(() => false),
        cfg.getSyncFolderPath().catch(() => ''),
        createDatabaseSecurityClient()
          .getStatus()
          .catch(() => null),
        sync.listBackups().catch(() => []),
        sync.getCloudConfig().catch(() => null)
      ])
      syncEnabled.set(Boolean(sEnabled))
      syncFolderPath.set(sFolder || '')
      if (dbStatus) {
        dbEncrypted.set(Boolean(dbStatus.enabled))
        dbStatusLabel.set(dbStatus.enabled ? 'SQLCipher' : 'SQLite')
      }
      const mappedBackups = (backupList ?? []).map((b) => {
        const rec = b as unknown as Record<string, unknown>
        return {
          fileName: String(rec.fileName ?? rec.name ?? ''),
          createdAt: typeof rec.createdAt === 'number' ? rec.createdAt : undefined,
          size: typeof rec.size === 'number' ? rec.size : undefined
        }
      })
      backups.set(mappedBackups)
      if (selectedBackupFile() && !mappedBackups.some((b) => b.fileName === selectedBackupFile())) {
        selectedBackupFile.set('')
      }
      if (cloudCfg) {
        applyCloudConfig(cloudCfg)
      } else {
        savedCloudConfig.set(null)
      }
    } catch {
      // ignore
    }
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => void refresh())
    } else if (!ready) {
      hydrated = false
    }
  })

  const filteredBackups = () => {
    const q = backupSearch().trim().toLowerCase()
    if (!q) return backups()
    return backups().filter((b) => formatBackupLabel(b).toLowerCase().includes(q))
  }

  const backupSelectItems = () =>
    backups().map((b) => ({
      value: b.fileName,
      title: formatBackupLabel(b)
    }))

  const openRestoreDialog = (preselectedFile?: string, passwordRequired = false) => {
    if (preselectedFile) {
      selectedBackupFile.set(preselectedFile)
    }
    restoreError.set(null)
    restorePasswordNeeded.set(passwordRequired)
    restoreDialogOpen.set(true)
  }

  const closeRestoreDialog = () => {
    if (restoring()) return
    restoreDialogOpen.set(false)
    localOverwriteConfirmOpen.set(false)
    // J06: Clear password from memory on close, never log plaintext
    legacyPassword.set('')
    restoreError.set(null)
    restorePasswordNeeded.set(false)
  }

  const executeLocalRestore = async (confirmedOverwrite = false) => {
    const targetFile = selectedBackupFile().trim()
    if (!targetFile) {
      restoreError.set(tr('settings.data.backupSelectDescription'))
      return
    }
    if (restoreMode() === 'overwrite' && !confirmedOverwrite) {
      localOverwriteConfirmOpen.set(true)
      return
    }
    if (restoring() || coreStatus().state !== 'ready') return

    restoring.set(true)
    restoreError.set(null)
    try {
      const pwd = legacyPassword()
      const res = await createSyncClient().importFromSync(
        targetFile,
        restoreMode(),
        pwd.length > 0 ? pwd : undefined
      )
      if (!res?.success) {
        const rawMsg = res?.message || 'sync.error.importFailed'
        const needsPwd =
          rawMsg === 'sync.error.encryptedBackupPasswordMissing' ||
          /password|decrypt|cipher|encrypted/i.test(rawMsg)
        restorePasswordNeeded.set(needsPwd)
        localOverwriteConfirmOpen.set(false)
        restoreError.set(sanitizeErrorMessage(rawMsg))
        pushToast({
          title: tr('settings.data.importErrorTitle'),
          description: sanitizeErrorMessage(rawMsg),
          tone: 'error'
        })
        return
      }
      legacyPassword.set('')
      localOverwriteConfirmOpen.set(false)
      restoreDialogOpen.set(false)
      restorePasswordNeeded.set(false)
      pushToast({
        title: tr('settings.data.importData'),
        description: sanitizeErrorMessage(res.message),
        tone: 'success'
      })
      await refresh()
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      const needsPwd = /password|decrypt|cipher|encrypted/i.test(msg)
      restorePasswordNeeded.set(needsPwd)
      localOverwriteConfirmOpen.set(false)
      restoreError.set(msg)
      pushToast({
        title: tr('settings.data.importErrorTitle'),
        description: msg,
        tone: 'error'
      })
    } finally {
      restoring.set(false)
    }
  }

  const pickSyncFolder = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      let picked = await showNativeOpenDialog({
        title: tr('settings.data.syncFolder'),
        properties: ['openDirectory', 'createDirectory']
      })
      if (picked.canceled && picked.filePaths.length === 0) {
        picked = await createDeviceClient().selectDirectory()
      }
      if (!picked.canceled && picked.filePaths.length > 0) {
        const folder = picked.filePaths[0]
        await createConfigClient().setSyncFolderPath(folder)
        syncFolderPath.set(folder)
        await refresh()
      }
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: sanitizeErrorMessage(err),
        tone: 'error'
      })
    }
  }

  const runLocalBackup = async () => {
    if (backingUp() || coreStatus().state !== 'ready') return
    backingUp.set(true)
    backupError.set(null)
    try {
      await createSyncClient().startBackup()
      await refresh()
      pushToast({ title: tr('settings.data.startBackup'), tone: 'success' })
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      backupError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      backingUp.set(false)
    }
  }

  const saveCloudConfig = async () => {
    if (cloudSaving() || coreStatus().state !== 'ready') return
    cloudSaving.set(true)
    cloudErrorText.set(null)
    try {
      const payload =
        cloudProvider() === 'webdav'
          ? {
              enabled: true,
              provider: 'webdav' as const,
              ...(cloudWebdavUrl().trim() ? { webdavUrl: cloudWebdavUrl().trim() } : {}),
              webdavUsername: cloudWebdavUser().trim(),
              webdavFolder: cloudWebdavFolder().trim(),
              ...(cloudWebdavPass() ? { webdavPassword: cloudWebdavPass() } : {})
            }
          : {
              enabled: true,
              provider: 's3' as const,
              endpoint: cloudEndpoint().trim(),
              bucket: cloudBucket().trim(),
              region: cloudRegion().trim() || 'auto',
              prefix: cloudPrefix().trim(),
              accessKeyId: cloudAccessKeyId().trim(),
              ...(cloudSecretAccessKey().trim()
                ? { secretAccessKey: cloudSecretAccessKey().trim() }
                : {})
            }
      const updated = await createSyncClient().setCloudConfig(payload)
      applyCloudConfig(updated, { preserveProvider: true })
      pushToast({ title: tr('settings.data.cloudSync.savedTitle'), tone: 'success' })
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      cloudErrorText.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      cloudSaving.set(false)
    }
  }

  const testCloudConnection = async () => {
    if (cloudTesting() || coreStatus().state !== 'ready') return
    cloudTesting.set(true)
    cloudErrorText.set(null)
    try {
      const res = await createSyncClient().testCloudConnection()
      const desc = res.message ? sanitizeErrorMessage(res.message) : undefined
      if (!res.success) {
        cloudErrorText.set(desc || tr('settings.data.cloudSync.testFailedTitle'))
      }
      pushToast({
        title: res.success
          ? tr('settings.data.cloudSync.testSuccessTitle')
          : tr('settings.data.cloudSync.testFailedTitle'),
        description: desc,
        tone: res.success ? 'success' : 'error'
      })
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      cloudErrorText.set(msg)
      pushToast({
        title: tr('settings.data.cloudSync.testFailedTitle'),
        description: msg,
        tone: 'error'
      })
    } finally {
      cloudTesting.set(false)
    }
  }

  // J08: Explicit upload status & sanitized error feedback
  const runCloudUpload = async () => {
    if (cloudUploadState() === 'running' || cloudPullState() === 'running') return
    if (coreStatus().state !== 'ready') {
      cloudUploadState.set('error')
      cloudActiveAction.set(null)
      cloudLastFailedAction.set('upload')
      cloudErrorText.set(tr('common.error.operationFailed'))
      return
    }
    cloudUploadState.set('running')
    cloudActiveAction.set('upload')
    cloudErrorText.set(null)
    cloudLastFailedAction.set(null)
    try {
      const res = await createSyncClient().uploadToCloud()
      if (!res?.success) {
        const msg = sanitizeErrorMessage(
          res?.message || tr('settings.data.cloudSync.uploadFailedTitle')
        )
        cloudUploadState.set('error')
        cloudActiveAction.set(null)
        cloudLastFailedAction.set('upload')
        cloudErrorText.set(msg)
        pushToast({
          title: tr('settings.data.cloudSync.uploadFailedTitle'),
          description: msg,
          tone: 'error'
        })
        return
      }
      cloudUploadState.set('success')
      cloudActiveAction.set('upload')
      pushToast({
        title: tr('settings.data.cloudSync.uploadSuccessTitle'),
        tone: 'success'
      })
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      cloudUploadState.set('error')
      cloudActiveAction.set(null)
      cloudLastFailedAction.set('upload')
      cloudErrorText.set(msg)
      pushToast({
        title: tr('settings.data.cloudSync.uploadFailedTitle'),
        description: msg,
        tone: 'error'
      })
    }
  }

  // J05 + J06 + J08: Mode-aware cloud pull with overwrite confirmation, password redirect, and error feedback
  const executeCloudPull = async (confirmedOverwrite = false) => {
    const mode = cloudPullMode()
    if (mode === 'overwrite' && !confirmedOverwrite) {
      cloudOverwriteConfirmOpen.set(true)
      return
    }
    if (cloudPullState() === 'running' || cloudUploadState() === 'running') return
    if (coreStatus().state !== 'ready') {
      cloudPullState.set('error')
      cloudActiveAction.set(null)
      cloudLastFailedAction.set('pull')
      cloudErrorText.set(tr('common.error.operationFailed'))
      return
    }

    cloudOverwriteConfirmOpen.set(false)
    cloudPullState.set('running')
    cloudActiveAction.set('pull')
    cloudErrorText.set(null)
    cloudLastFailedAction.set(null)
    try {
      const res = await createSyncClient().pullFromCloud(mode)
      if (!res?.success) {
        if (res?.fileName && res.message === 'sync.error.encryptedBackupPasswordMissing') {
          cloudPullState.set('idle')
          cloudActiveAction.set(null)
          restoreMode.set(mode)
          await refresh()
          openRestoreDialog(res.fileName, true)
          restoreError.set(tr('sync.error.encryptedBackupPasswordMissing'))
          return
        }
        const msg = sanitizeErrorMessage(res?.message || tr('settings.data.importErrorTitle'))
        cloudPullState.set('error')
        cloudActiveAction.set(null)
        cloudLastFailedAction.set('pull')
        cloudErrorText.set(msg)
        pushToast({
          title: tr('settings.data.importErrorTitle'),
          description: msg,
          tone: 'error'
        })
        return
      }
      cloudPullState.set('success')
      cloudActiveAction.set('pull')
      pushToast({
        title: tr('settings.data.cloudSync.pullSuccessTitle'),
        description: res.message ? sanitizeErrorMessage(res.message) : undefined,
        tone: 'success'
      })
      await refresh()
    } catch (err) {
      const msg = sanitizeErrorMessage(err)
      cloudPullState.set('error')
      cloudActiveAction.set(null)
      cloudLastFailedAction.set('pull')
      cloudErrorText.set(msg)
      pushToast({
        title: tr('settings.data.importErrorTitle'),
        description: msg,
        tone: 'error'
      })
    }
  }

  const cloudStatusLabel = (): string | null => {
    const action = cloudActiveAction()
    if (action === 'upload') {
      if (cloudUploadState() === 'running') return tr('settings.data.backingUp')
      if (cloudUploadState() === 'success') return tr('settings.data.cloudSync.uploadSuccessTitle')
    }
    if (action === 'pull') {
      if (cloudPullState() === 'running') {
        const modeLabel =
          cloudPullMode() === 'overwrite'
            ? tr('settings.data.overwriteImport')
            : tr('settings.data.incrementImport')
        return `${tr('settings.data.importing')} (${modeLabel})`
      }
      if (cloudPullState() === 'success') return tr('settings.data.cloudSync.pullSuccessTitle')
    }
    return null
  }

  const migrationSummaryLabel = (): string => {
    const status = migrationStatus()
    if (!status) return ''
    return tr(
      status.hasBackup
        ? 'settings.data.secretMigrationSummaryWithBackup'
        : 'settings.data.secretMigrationSummary',
      {
        legacy: status.legacyCount,
        migrated: status.migratedCount
      }
    )
  }

  const cloudBusy = () =>
    cloudSaving() ||
    cloudTesting() ||
    cloudUploadState() === 'running' ||
    cloudPullState() === 'running'

  return (
    <SettingsPageShell
      title={tr('settings.data.title')}
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label={tr('mcp.tools.refresh')}
          onPress={() => void refresh()}
        />
      }
    >
      {/* Local Folder Backup & Restore (J04, J05, J06) */}
      <SettingsSectionCard
        title={tr('settings.data.syncEnable')}
        action={
          <Switch
            checked={syncEnabled()}
            onChange={(v) => {
              syncEnabled.set(v)
              if (coreStatus().state === 'ready') {
                void createConfigClient()
                  .setSyncEnabled(v)
                  .catch((err) => {
                    syncEnabled.set(!v)
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: sanitizeErrorMessage(err),
                      tone: 'error'
                    })
                  })
              }
            }}
          />
        }
      >
        <View class="flex-row items-end gap-2">
          <Input
            label={tr('settings.data.syncFolder')}
            value={syncFolderPath()}
            readonly
            class="flex-1"
          />
          <Button
            variant="outline"
            size="md"
            icon="folder-open"
            label={tr('settings.data.openSyncFolder')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createSyncClient()
                  .openSyncFolder()
                  .catch((err) =>
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: sanitizeErrorMessage(err),
                      tone: 'error'
                    })
                  )
              }
            }}
          />
          <Button
            variant="outline"
            size="md"
            icon="folder-plus"
            label={tr('common.open')}
            onPress={() => void pickSyncFolder()}
          />
        </View>

        <If when={Boolean(backupError())}>
          <InlineError message={backupError()!} onRetry={() => void runLocalBackup()} />
        </If>

        <View class="flex-row items-center gap-2 flex-wrap pt-1">
          <Button
            variant="primary"
            size="sm"
            icon="download"
            label={backingUp() ? tr('settings.data.backingUp') : tr('settings.data.startBackup')}
            loading={backingUp()}
            onPress={() => void runLocalBackup()}
          />
          <Button
            testID="data-open-restore-dialog-btn"
            variant="outline"
            size="sm"
            icon="upload"
            disabled={backups().length === 0 || !selectedBackupFile()}
            label={tr('settings.data.importData')}
            onPress={() => openRestoreDialog()}
          />
          <Badge
            label={tr('settings.data.backupCount', { count: backups().length })}
            variant="secondary"
          />
          <If when={Boolean(selectedBackupFile())}>
            <Badge
              label={`${tr('components.messageBlockQuestionRequest.selected')}: ${selectedBackupFile()}`}
              variant="info"
            />
          </If>
        </View>

        {/* J04: Show ALL available backups (never slice(0, 6)), searchable & selectable */}
        <If when={backups().length === 0}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.data.noBackupsAvailable')}
          </Text>
        </If>

        <If when={backups().length > 0}>
          <View class="gap-2 pt-2 border-t border-border/60">
            <Input
              testID="data-backup-search-input"
              value={backupSearch()}
              placeholder={tr('settings.data.filterBackupsPlaceholder')}
              onChange={(v) => backupSearch.set(v)}
            />
            <Scroll class="max-h-72">
              <View class="gap-1.5">
                <Each of={filteredBackups()}>
                  {(b) => {
                    const isSelected = () => selectedBackupFile() === b().fileName
                    return (
                      <BaseButton
                        testID={`backup-row-${b().fileName}`}
                        onPress={() => selectedBackupFile.set(b().fileName)}
                        class={
                          isSelected()
                            ? 'w-full flex-row items-center justify-between gap-2 rounded-md border border-primary bg-accent/40 px-3 py-2'
                            : 'w-full flex-row items-center justify-between gap-2 rounded-md border border-border bg-background px-3 py-2 hover:bg-accent/25'
                        }
                      >
                        <View class="flex-1 min-w-0 gap-0.5">
                          <Text class="text-xs font-mono text-foreground truncate">
                            {b().fileName}
                          </Text>
                          <Text class="text-xs text-muted-foreground">
                            {typeof b().createdAt === 'number'
                              ? new Date(b().createdAt!).toLocaleString()
                              : ''}
                            {formatBackupSize(b().size) ? ` · ${formatBackupSize(b().size)}` : ''}
                          </Text>
                        </View>
                        <If when={isSelected()}>
                          <Badge
                            label={tr('components.messageBlockQuestionRequest.selected')}
                            variant="info"
                          />
                        </If>
                      </BaseButton>
                    )
                  }}
                </Each>
              </View>
            </Scroll>
            <If when={filteredBackups().length === 0}>
              <Text class="text-xs text-muted-foreground">
                {tr('settings.common.navigationSearchEmpty')}
              </Text>
            </If>
          </View>
        </If>
      </SettingsSectionCard>

      {/* Cloud Sync (S3 / R2 / WebDAV) (J05, J08) */}
      <SettingsSectionCard
        title={tr('settings.data.cloudSync.title')}
        description={tr('settings.data.cloudSync.description')}
      >
        <Select
          label={tr('settings.model.provider')}
          value={cloudProvider()}
          items={[
            { value: 's3', title: tr('settings.data.cloudSync.providerR2') },
            { value: 'webdav', title: tr('settings.data.cloudSync.providerWebdav') }
          ]}
          onChange={(v) => {
            if (v === 's3' || v === 'webdav') cloudProvider.set(v)
          }}
        />

        <If when={cloudProvider() === 's3'}>
          <Input
            label={tr('settings.data.cloudSync.endpoint')}
            value={cloudEndpoint()}
            placeholder="https://<account_id>.r2.cloudflarestorage.com"
            onChange={(v) => cloudEndpoint.set(v)}
          />
          <View class="flex-row gap-2">
            <Input
              label={tr('settings.data.cloudSync.bucket')}
              value={cloudBucket()}
              class="flex-1"
              onChange={(v) => cloudBucket.set(v)}
            />
            <Input
              label={tr('settings.data.cloudSync.region')}
              value={cloudRegion()}
              class="flex-1"
              onChange={(v) => cloudRegion.set(v)}
            />
            <Input
              label={tr('settings.data.cloudSync.prefix')}
              value={cloudPrefix()}
              class="flex-1"
              onChange={(v) => cloudPrefix.set(v)}
            />
          </View>
          <View class="flex-row gap-2">
            <Input
              label={tr('settings.data.cloudSync.accessKeyId')}
              value={cloudAccessKeyId()}
              class="flex-1"
              onChange={(v) => cloudAccessKeyId.set(v)}
            />
            <Input
              testID="cloud-secret-input"
              label={tr('settings.data.cloudSync.secretAccessKey')}
              masked
              value={cloudSecretAccessKey()}
              placeholder={
                hasStoredCloudSecret()
                  ? tr('settings.data.cloudSync.secretConfigured')
                  : tr('settings.data.cloudSync.secretAccessKey')
              }
              description={
                hasStoredCloudSecret() && !cloudSecretAccessKey()
                  ? tr('settings.data.cloudSync.secretStoredDescription')
                  : tr('settings.data.cloudSync.secretInputDescription')
              }
              class="flex-1"
              onChange={(v) => cloudSecretAccessKey.set(v)}
            />
          </View>
        </If>

        <If when={cloudProvider() === 'webdav'}>
          <Input
            label={tr('settings.data.cloudSync.webdavUrl')}
            value={cloudWebdavUrl()}
            placeholder="https://dav.example.com"
            onChange={(v) => cloudWebdavUrl.set(v)}
          />
          <View class="flex-row gap-2">
            <Input
              label={tr('settings.data.cloudSync.webdavUsername')}
              value={cloudWebdavUser()}
              class="flex-1"
              onChange={(v) => cloudWebdavUser.set(v)}
            />
            <Input
              testID="cloud-webdav-password-input"
              label={tr('settings.data.cloudSync.webdavPassword')}
              masked
              value={cloudWebdavPass()}
              placeholder={
                hasStoredWebdavPassword()
                  ? tr('settings.data.cloudSync.secretConfigured')
                  : tr('settings.data.cloudSync.webdavPassword')
              }
              description={
                hasStoredWebdavPassword() && !cloudWebdavPass()
                  ? tr('settings.data.cloudSync.webdavPasswordStoredDescription')
                  : tr('settings.data.cloudSync.webdavPasswordDescription')
              }
              class="flex-1"
              onChange={(v) => cloudWebdavPass.set(v)}
            />
          </View>
          <Input
            label={tr('settings.data.cloudSync.webdavFolder')}
            value={cloudWebdavFolder()}
            placeholder="deepchat-backups"
            onChange={(v) => cloudWebdavFolder.set(v)}
          />
        </If>

        <View class="rounded-md border border-border bg-background p-2.5 gap-2">
          <Text class="text-xs font-medium text-foreground">
            {tr('settings.data.cloudSync.pull')}
          </Text>
          <RadioGroup
            value={cloudPullMode()}
            axis="vertical"
            options={[
              {
                value: 'increment',
                label: tr('settings.data.incrementImport'),
                description: tr('settings.data.incrementImportDescription')
              },
              {
                value: 'overwrite',
                label: tr('settings.data.overwriteImport'),
                description: tr('settings.data.overwriteImportDescription')
              }
            ]}
            onChange={(v) => {
              if (v === 'increment' || v === 'overwrite') cloudPullMode.set(v)
            }}
          />
        </View>

        <If when={Boolean(cloudStatusLabel())}>
          <Text class="text-xs text-muted-foreground">{cloudStatusLabel()}</Text>
        </If>

        <If when={Boolean(cloudErrorText())}>
          <InlineError
            message={cloudErrorText()!}
            onRetry={
              cloudLastFailedAction() === 'upload'
                ? () => void runCloudUpload()
                : cloudLastFailedAction() === 'pull'
                  ? () => void executeCloudPull(false)
                  : undefined
            }
          />
        </If>

        <View class="flex-row flex-wrap gap-2 pt-1">
          <Button
            variant="primary"
            size="sm"
            icon="save"
            label={tr('settings.data.cloudSync.save')}
            loading={cloudSaving()}
            disabled={cloudBusy()}
            onPress={() => void saveCloudConfig()}
          />
          <Button
            variant="outline"
            size="sm"
            label={tr('settings.data.cloudSync.test')}
            loading={cloudTesting()}
            disabled={cloudBusy()}
            onPress={() => void testCloudConnection()}
          />
          <Button
            testID="cloud-upload-btn"
            variant="outline"
            size="sm"
            icon="upload"
            label={tr('settings.data.cloudSync.upload')}
            loading={cloudUploadState() === 'running'}
            disabled={cloudBusy()}
            onPress={() => void runCloudUpload()}
          />
          <Button
            testID="cloud-pull-btn"
            variant="outline"
            size="sm"
            icon="download"
            label={tr('settings.data.cloudSync.pull')}
            loading={cloudPullState() === 'running'}
            disabled={cloudBusy()}
            onPress={() => void executeCloudPull(false)}
          />
        </View>
      </SettingsSectionCard>

      {/* Device-to-Device Tunnel Sync (J07) */}
      <TunnelSyncSection />

      {/* Database Security */}
      <SettingsSectionCard
        title={tr('settings.data.databaseRepair.title')}
        description={tr('settings.data.databaseRepair.description')}
      >
        <View class="flex-row items-center justify-between gap-2">
          <StatusPill status={dbEncrypted() ? 'connected' : 'idle'} label={dbStatusLabel()} />
          <Button
            variant="outline"
            size="sm"
            icon="wrench"
            label={tr('settings.data.databaseRepair.button')}
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createDatabaseSecurityClient()
                  .repairSchema()
                  .then(() =>
                    pushToast({
                      title: tr('settings.data.databaseRepair.toastCompletedTitle'),
                      tone: 'success'
                    })
                  )
                  .catch((err) =>
                    pushToast({
                      title: tr('common.error.operationFailed'),
                      description: sanitizeErrorMessage(err),
                      tone: 'error'
                    })
                  )
              }
            }}
          />
        </View>
        <If when={Boolean(migrationSummaryLabel())}>
          <Text class="text-xs text-muted-foreground">{migrationSummaryLabel()}</Text>
        </If>
      </SettingsSectionCard>

      {/* Local Restore Dialog (J04, J05, J06) */}
      <Dialog
        open={restoreDialogOpen()}
        width={520}
        title={tr('settings.data.importConfirmTitle')}
        description={tr('settings.data.importConfirmDescription')}
        onClose={closeRestoreDialog}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={restoring()}
              onPress={closeRestoreDialog}
            />
            <Button
              testID="data-restore-confirm-btn"
              variant={restoreMode() === 'overwrite' ? 'destructive' : 'primary'}
              label={
                restoring() ? tr('settings.data.importing') : tr('settings.data.confirmImport')
              }
              loading={restoring()}
              disabled={!selectedBackupFile()}
              onPress={() => void executeLocalRestore(false)}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(restoreError())}>
            <InlineError message={restoreError()!} />
          </If>

          <Select
            testID="data-restore-backup-select"
            label={tr('settings.data.backupSelectLabel')}
            value={selectedBackupFile()}
            items={backupSelectItems()}
            placeholder={tr('settings.data.selectBackupPlaceholder')}
            onChange={(val) => {
              if (val) selectedBackupFile.set(val)
              restoreError.set(null)
            }}
          />

          <Input
            testID="legacy-backup-password-input"
            label={tr('settings.data.legacyBackupPassword')}
            masked
            value={legacyPassword()}
            error={
              restorePasswordNeeded() && !legacyPassword()
                ? tr('sync.error.encryptedBackupPasswordMissing')
                : null
            }
            description={tr('settings.data.legacyBackupPasswordDescription')}
            onChange={(v) => {
              legacyPassword.set(v)
              restoreError.set(null)
            }}
          />

          <RadioGroup
            value={restoreMode()}
            options={[
              {
                value: 'increment',
                label: tr('settings.data.incrementImport'),
                description: tr('settings.data.incrementImportDescription')
              },
              {
                value: 'overwrite',
                label: tr('settings.data.overwriteImport'),
                description: tr('settings.data.overwriteImportDescription')
              }
            ]}
            onChange={(v) => {
              if (v === 'increment' || v === 'overwrite') restoreMode.set(v)
            }}
          />
        </View>
      </Dialog>

      <ConfirmDialog
        open={localOverwriteConfirmOpen()}
        title={tr('settings.data.overwriteImport')}
        description={
          selectedBackupFile()
            ? `${tr('settings.data.importConfirmDescription')} (${selectedBackupFile()})`
            : tr('settings.data.importConfirmDescription')
        }
        confirmLabel={tr('settings.data.overwriteImport')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={restoring()}
        onConfirm={() => void executeLocalRestore(true)}
        onCancel={() => {
          if (!restoring()) localOverwriteConfirmOpen.set(false)
        }}
      />

      <ConfirmDialog
        open={cloudOverwriteConfirmOpen()}
        title={tr('settings.data.overwriteImport')}
        description={tr('settings.data.importConfirmDescription')}
        confirmLabel={tr('settings.data.overwriteImport')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={cloudPullState() === 'running'}
        onConfirm={() => void executeCloudPull(true)}
        onCancel={() => cloudOverwriteConfirmOpen.set(false)}
      />
    </SettingsPageShell>
  )
}
