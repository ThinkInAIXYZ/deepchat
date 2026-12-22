import { effect, signal, Text, View } from 'nsh'
import {
  coreStatus,
  createConfigClient,
  createDatabaseSecurityClient,
  createDeviceClient,
  createSyncClient,
  SecretMigration
} from '../../../api'
import { Badge, Button, Input, pushToast, Select, StatusPill, Switch, tr } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

interface BackupEntry {
  fileName: string
  createdAt?: number
  size?: number
}

export function DataAndSyncPage() {
  const syncEnabled = signal(false)
  const syncFolderPath = signal('')
  const dbEncrypted = signal(false)
  const dbStatusLabel = signal('SQLite')
  const migrationSummary = signal<string>('')
  const backups = signal<BackupEntry[]>([])
  const busy = signal(false)

  // Cloud Sync (S3 / R2 / WebDAV)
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
  let hydrated = false

  const refresh = async () => {
    try {
      const rawMig = SecretMigration.inspectStatus(null)
      const parsed = JSON.parse(rawMig) as {
        legacyCount?: number
        migratedCount?: number
        hasBackup?: boolean
      }
      migrationSummary.set(
        `Legacy: ${parsed.legacyCount ?? 0} · Migrated dcn1: ${parsed.migratedCount ?? 0} · Backup: ${parsed.hasBackup ? 'yes' : 'no'}`
      )
    } catch {
      migrationSummary.set('')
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
      backups.set(
        (backupList ?? []).map((b) => {
          const rec = b as unknown as Record<string, unknown>
          return {
            fileName: String(rec.fileName ?? rec.name ?? ''),
            createdAt: typeof rec.createdAt === 'number' ? rec.createdAt : undefined,
            size: typeof rec.size === 'number' ? rec.size : undefined
          }
        })
      )
      if (cloudCfg) {
        const rec = cloudCfg as unknown as Record<string, unknown>
        cloudProvider.set(rec.provider === 'webdav' ? 'webdav' : 's3')
        cloudEndpoint.set(typeof rec.endpoint === 'string' ? rec.endpoint : '')
        cloudBucket.set(typeof rec.bucket === 'string' ? rec.bucket : '')
        cloudRegion.set(typeof rec.region === 'string' ? rec.region : 'auto')
        cloudPrefix.set(typeof rec.prefix === 'string' ? rec.prefix : '')
        cloudAccessKeyId.set(typeof rec.accessKeyId === 'string' ? rec.accessKeyId : '')
        cloudWebdavUrl.set(typeof rec.webdavUrl === 'string' ? rec.webdavUrl : '')
        cloudWebdavUser.set(typeof rec.webdavUsername === 'string' ? rec.webdavUsername : '')
        cloudWebdavFolder.set(typeof rec.webdavFolder === 'string' ? rec.webdavFolder : '')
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

  const saveCloudConfig = async () => {
    if (coreStatus().state !== 'ready') return
    busy.set(true)
    try {
      await createSyncClient().setCloudConfig({
        enabled: true,
        provider: cloudProvider(),
        endpoint: cloudEndpoint().trim() || undefined,
        bucket: cloudBucket().trim() || undefined,
        region: cloudRegion().trim() || undefined,
        prefix: cloudPrefix().trim() || undefined,
        accessKeyId: cloudAccessKeyId().trim() || undefined,
        secretAccessKey: cloudSecretAccessKey().trim() || undefined,
        webdavUrl: cloudWebdavUrl().trim() || undefined,
        webdavUsername: cloudWebdavUser().trim() || undefined,
        webdavFolder: cloudWebdavFolder().trim() || undefined,
        webdavPassword: cloudWebdavPass().trim() || undefined
      })
      cloudSecretAccessKey.set('')
      cloudWebdavPass.set('')
      pushToast({ title: tr('settings.data.cloudSync.savedTitle'), tone: 'success' })
    } catch (err) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: err instanceof Error ? err.message : String(err),
        tone: 'error'
      })
    } finally {
      busy.set(false)
    }
  }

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
      <SettingsSectionCard
        title={tr('settings.data.syncEnable')}
        action={
          <Switch
            checked={syncEnabled()}
            onChange={(v) => {
              syncEnabled.set(v)
              if (coreStatus().state === 'ready') {
                void createConfigClient().setSyncEnabled(v)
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
                  .catch(() => {})
              }
            }}
          />
          <Button
            variant="outline"
            size="md"
            icon="folder-plus"
            label={tr('common.open')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createDeviceClient()
                .selectDirectory()
                .then((res) => {
                  if (!res.canceled && res.filePaths.length > 0) {
                    const folder = res.filePaths[0]
                    syncFolderPath.set(folder)
                    void createConfigClient().setSyncFolderPath(folder)
                  }
                })
                .catch(() => {})
            }}
          />
        </View>

        <View class="flex-row items-center gap-2 flex-wrap pt-1">
          <Button
            variant="primary"
            size="sm"
            icon="download"
            label={busy() ? tr('settings.data.backingUp') : tr('settings.data.startBackup')}
            loading={busy()}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              busy.set(true)
              void createSyncClient()
                .startBackup()
                .then(() => refresh())
                .finally(() => busy.set(false))
            }}
          />
          <Badge label={`${backups().length} backups`} variant="secondary" />
        </View>

        <If when={backups().length > 0}>
          <View class="gap-1.5 pt-2 border-t border-border/60">
            <Each of={backups().slice(0, 6)}>
              {(b) => (
                <View class="flex-row items-center justify-between gap-2 py-1">
                  <Text class="text-xs font-mono text-foreground flex-1 truncate">
                    {b().fileName}
                  </Text>
                  <Button
                    variant="outline"
                    size="sm"
                    label={tr('settings.data.incrementImport')}
                    onPress={() => {
                      if (coreStatus().state !== 'ready') return
                      void createSyncClient()
                        .importFromSync(b().fileName, 'increment')
                        .then(() =>
                          pushToast({ title: tr('settings.data.importData'), tone: 'success' })
                        )
                        .catch((err) =>
                          pushToast({
                            title: tr('sync.error.importFailed'),
                            description: err instanceof Error ? err.message : String(err),
                            tone: 'error'
                          })
                        )
                    }}
                  />
                </View>
              )}
            </Each>
          </View>
        </If>
      </SettingsSectionCard>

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
              label={tr('settings.data.cloudSync.secretAccessKey')}
              masked
              value={cloudSecretAccessKey()}
              placeholder={tr('settings.data.cloudSync.secretConfigured')}
              class="flex-1"
              onChange={(v) => cloudSecretAccessKey.set(v)}
            />
          </View>
        </If>

        <If when={cloudProvider() === 'webdav'}>
          <Input
            label="WebDAV URL"
            value={cloudWebdavUrl()}
            placeholder="https://dav.example.com"
            onChange={(v) => cloudWebdavUrl.set(v)}
          />
          <View class="flex-row gap-2">
            <Input
              label="Username"
              value={cloudWebdavUser()}
              class="flex-1"
              onChange={(v) => cloudWebdavUser.set(v)}
            />
            <Input
              label="Password"
              masked
              value={cloudWebdavPass()}
              placeholder={tr('settings.data.cloudSync.secretConfigured')}
              class="flex-1"
              onChange={(v) => cloudWebdavPass.set(v)}
            />
          </View>
        </If>

        <View class="flex-row flex-wrap gap-2 pt-1">
          <Button
            variant="primary"
            size="sm"
            icon="save"
            label={tr('settings.data.cloudSync.save')}
            loading={busy()}
            onPress={() => void saveCloudConfig()}
          />
          <Button
            variant="outline"
            size="sm"
            label={tr('settings.data.cloudSync.test')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createSyncClient()
                .testCloudConnection()
                .then((res) =>
                  pushToast({
                    title: res.success
                      ? tr('settings.data.cloudSync.testSuccessTitle')
                      : tr('settings.data.cloudSync.testFailedTitle'),
                    description: res.message,
                    tone: res.success ? 'success' : 'error'
                  })
                )
            }}
          />
          <Button
            variant="outline"
            size="sm"
            icon="upload"
            label={tr('settings.data.cloudSync.upload')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createSyncClient()
                .uploadToCloud()
                .then(() =>
                  pushToast({
                    title: tr('settings.data.cloudSync.uploadSuccessTitle'),
                    tone: 'success'
                  })
                )
                .catch(() => {})
            }}
          />
          <Button
            variant="outline"
            size="sm"
            icon="download"
            label={tr('settings.data.cloudSync.pull')}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              void createSyncClient()
                .pullFromCloud('increment')
                .then(() =>
                  pushToast({
                    title: tr('settings.data.cloudSync.pullSuccessTitle'),
                    tone: 'success'
                  })
                )
                .catch(() => {})
            }}
          />
        </View>
      </SettingsSectionCard>

      <SettingsSectionCard title="Database Security (SQLCipher)">
        <View class="flex-row items-center justify-between gap-2">
          <StatusPill status={dbEncrypted() ? 'connected' : 'idle'} label={dbStatusLabel()} />
          <Button
            variant="outline"
            size="sm"
            icon="wrench"
            label="Verify & Repair Schema"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createDatabaseSecurityClient()
                  .repairSchema()
                  .then(() => pushToast({ title: 'OK', tone: 'success' }))
              }
            }}
          />
        </View>
        <If when={Boolean(migrationSummary())}>
          <Text class="text-xs text-muted-foreground">{migrationSummary()}</Text>
        </If>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
