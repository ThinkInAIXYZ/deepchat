import { signal, Text, View } from 'nsh'
import {
  coreStatus,
  createDatabaseSecurityClient,
  createSyncClient,
  SecretMigration
} from '../../../api'
import { Badge, Button, pushToast, StatusPill } from '../../../ui'
import { SettingsPageShell, SettingsSectionCard } from '../components/SettingsPrimitives'

export function DataAndSyncPage() {
  const dbEncrypted = signal(false)
  const dbStatusLabel = signal('Checking...')
  const migrationSummary = signal<string>('')
  const backupCount = signal(0)
  const busy = signal(false)

  const refresh = async () => {
    try {
      const rawMig = SecretMigration.inspectStatus(null)
      const parsed = JSON.parse(rawMig) as {
        legacyCount?: number
        migratedCount?: number
        hasBackup?: boolean
      }
      migrationSummary.set(
        `Legacy blobs: ${parsed.legacyCount ?? 0} · Migrated dcn1: ${parsed.migratedCount ?? 0} · Rollback backup: ${parsed.hasBackup ? 'present' : 'none'}`
      )
    } catch {
      migrationSummary.set('Native secret store inspection unavailable in standalone mode.')
    }

    if (coreStatus().state !== 'ready') {
      dbStatusLabel.set('Core offline')
      return
    }
    try {
      const [dbStatus, backups] = await Promise.all([
        createDatabaseSecurityClient()
          .getStatus()
          .catch(() => null),
        createSyncClient()
          .listBackups()
          .catch(() => [])
      ])
      if (dbStatus) {
        dbEncrypted.set(Boolean(dbStatus.enabled))
        dbStatusLabel.set(dbStatus.enabled ? 'SQLCipher Encrypted' : 'Standard SQLite')
      }
      backupCount.set(Array.isArray(backups) ? backups.length : 0)
    } catch {
      // ignore
    }
  }

  void refresh()

  return (
    <SettingsPageShell
      title="Data, Encryption & Device Sync"
      description="Manage local backups, cloud sync, SQLCipher encryption, schema repair, and Electron-to-NSH secret store migration."
      action={
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          label="Refresh"
          onPress={() => void refresh()}
        />
      }
    >
      <SettingsSectionCard title="Database Security (SQLCipher)">
        <View class="flex-row items-center justify-between gap-2">
          <View class="flex-row items-center gap-2">
            <StatusPill status={dbEncrypted() ? 'connected' : 'idle'} label={dbStatusLabel()} />
          </View>
          <Button
            variant="outline"
            size="sm"
            icon="wrench"
            label="Verify & Repair Schema"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createDatabaseSecurityClient()
                  .repairSchema()
                  .then(() => pushToast({ title: 'Schema check completed', tone: 'success' }))
              }
            }}
          />
        </View>
        <Text class="text-xs text-muted-foreground">{migrationSummary()}</Text>
      </SettingsSectionCard>

      <SettingsSectionCard title="Local Backups & Cloud Sync">
        <View class="flex-row items-center gap-2">
          <Badge label={`${backupCount()} Local Backups`} variant="secondary" />
        </View>
        <View class="flex-row flex-wrap gap-2">
          <Button
            variant="primary"
            size="sm"
            icon="download"
            label="Create Backup Now"
            loading={busy()}
            onPress={() => {
              if (coreStatus().state !== 'ready') return
              busy.set(true)
              void createSyncClient()
                .startBackup()
                .then(() => {
                  pushToast({ title: 'Backup created', tone: 'success' })
                  return refresh()
                })
                .finally(() => busy.set(false))
            }}
          />
          <Button
            variant="outline"
            size="sm"
            icon="folder-open"
            label="Open Sync Folder"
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
            size="sm"
            icon="refresh-cw"
            label="Upload to Cloud"
            onPress={() => {
              if (coreStatus().state === 'ready') {
                void createSyncClient()
                  .uploadToCloud()
                  .then(() => pushToast({ title: 'Cloud sync uploaded', tone: 'success' }))
                  .catch(() => {})
              }
            }}
          />
        </View>
      </SettingsSectionCard>
    </SettingsPageShell>
  )
}
