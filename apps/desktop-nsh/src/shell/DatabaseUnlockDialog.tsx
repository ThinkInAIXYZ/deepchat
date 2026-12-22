import { signal, Text, View } from 'nsh'
import type { DatabaseStartupFailureKind } from '@shared/contracts/databaseSecurity'
import { replyHostRequest, type HostRequestEnvelope } from '../api'
import { unlockWindowOpen } from '../stores/app'
import { Badge, Button, ConfirmDialog, InlineError, Input, tr } from '../ui'

export const pendingUnlockRequest = signal<HostRequestEnvelope | null>(null)

interface RecoveryParams {
  kind?: DatabaseStartupFailureKind
  preservedPath?: string
  invalidPassword?: boolean
  quarantineFailed?: boolean
}

interface UnlockParams {
  reason?: string
  safeStorageAvailable?: boolean
}

function describeFailureKind(kind?: DatabaseStartupFailureKind): string {
  switch (kind) {
    case 'true-corruption':
      return 'Database integrity check failed (corruption detected).'
    case 'orphaned-sidecar':
      return 'Orphaned WAL/SHM sidecar files prevented safe opening.'
    case 'unreadable':
      return 'Database could not be decrypted or read with the current key.'
    default:
      return 'Database startup recovery is required.'
  }
}

export function DatabaseUnlockDialog() {
  const password = signal('')
  const error = signal<string | null>(null)
  const submitting = signal(false)
  const confirmStartEmptyOpen = signal(false)

  const isRecovery = () => pendingUnlockRequest()?.method === 'database.requestRecovery'
  const recoveryParams = (): RecoveryParams =>
    ((pendingUnlockRequest()?.params ?? {}) as RecoveryParams) || {}
  const unlockParams = (): UnlockParams =>
    ((pendingUnlockRequest()?.params ?? {}) as UnlockParams) || {}

  const closeAndReset = () => {
    password.set('')
    error.set(null)
    confirmStartEmptyOpen.set(false)
    pendingUnlockRequest.set(null)
    unlockWindowOpen.set(false)
  }

  const submitPassword = () => {
    const req = pendingUnlockRequest()
    if (!req) return
    if (!password().trim()) {
      error.set('Please enter your database unlock password.')
      return
    }
    submitting.set(true)
    error.set(null)
    try {
      if (req.method === 'database.requestRecovery') {
        replyHostRequest(req.id, true, {
          choice: { action: 'password', password: password() }
        })
      } else {
        replyHostRequest(req.id, true, { password: password() })
      }
      closeAndReset()
    } catch (err) {
      error.set(err instanceof Error ? err.message : String(err))
    } finally {
      submitting.set(false)
    }
  }

  const confirmStartEmpty = () => {
    const req = pendingUnlockRequest()
    if (!req) return
    submitting.set(true)
    try {
      replyHostRequest(req.id, true, { choice: { action: 'start-empty' } })
      closeAndReset()
    } catch (err) {
      error.set(err instanceof Error ? err.message : String(err))
    } finally {
      submitting.set(false)
    }
  }

  const cancelDialog = () => {
    const req = pendingUnlockRequest()
    if (req) {
      if (req.method === 'database.requestRecovery') {
        replyHostRequest(req.id, true, { choice: null })
      } else {
        replyHostRequest(req.id, true, { password: null })
      }
    }
    closeAndReset()
  }

  return (
    <View testID="db-unlock-dialog" class="flex-1 bg-background p-6 justify-between gap-4">
      <View class="gap-2">
        <View class="flex-row items-center gap-2">
          <Text class="text-lg font-semibold text-foreground">
            {isRecovery() ? 'Database Recovery Required' : 'Unlock Encrypted Database'}
          </Text>
          <If when={isRecovery() && Boolean(recoveryParams().kind)}>
            <Badge label={String(recoveryParams().kind)} variant="warning" />
          </If>
        </View>
        <If when={!isRecovery()}>
          <Text class="text-xs text-muted-foreground">
            {unlockParams().reason === 'invalid'
              ? 'The previous password was invalid. Please enter your SQLCipher database password.'
              : 'Enter your DeepChat SQLCipher database password to unlock your sessions and settings.'}
          </Text>
        </If>
        <If when={isRecovery()}>
          <Text class="text-xs text-muted-foreground">
            {describeFailureKind(recoveryParams().kind)}
          </Text>
          <If when={Boolean(recoveryParams().preservedPath)}>
            <View class="rounded-md border border-border bg-muted px-2.5 py-1.5 gap-0.5">
              <Text class="text-xs font-medium text-foreground">Preserved Backup Path</Text>
              <Text class="text-xs font-mono text-muted-foreground">
                {recoveryParams().preservedPath}
              </Text>
            </View>
          </If>
          <If when={Boolean(recoveryParams().invalidPassword)}>
            <InlineError message="The password you entered could not decrypt the database." />
          </If>
          <If when={Boolean(recoveryParams().quarantineFailed)}>
            <InlineError message="Automatic quarantine failed. Check file permissions before starting fresh." />
          </If>
        </If>
      </View>

      <View class="gap-3">
        <Input
          testID="db-unlock-password-input"
          label="Database Password"
          masked
          autoFocus
          value={password()}
          placeholder="Enter password"
          onChange={(v) => password.set(v)}
          onSubmit={submitPassword}
        />
        <If when={error()}>{(err) => <InlineError message={err()} />}</If>
      </View>

      <View class="flex-row items-center justify-between gap-2">
        <If when={isRecovery()}>
          <Button
            testID="db-recovery-start-empty-btn"
            variant="destructive"
            size="sm"
            label="Start Fresh Empty DB"
            disabled={submitting()}
            onPress={() => confirmStartEmptyOpen.set(true)}
          />
        </If>
        <View class="flex-row justify-end gap-2 flex-1">
          <Button variant="outline" label={tr('common.cancel')} onPress={cancelDialog} />
          <Button
            testID="db-unlock-submit-btn"
            variant="primary"
            label={isRecovery() ? 'Retry Password' : 'Unlock'}
            loading={submitting()}
            onPress={submitPassword}
          />
        </View>
      </View>

      <ConfirmDialog
        open={confirmStartEmptyOpen()}
        title="Start Fresh Empty Database?"
        description={
          recoveryParams().preservedPath
            ? `Your existing files will remain preserved at ${recoveryParams().preservedPath}. Continue and create a brand-new empty database?`
            : 'This will quarantine the unreadable database and create a brand-new empty database. Continue?'
        }
        confirmLabel="Start Empty Database"
        destructive
        onConfirm={confirmStartEmpty}
        onCancel={() => confirmStartEmptyOpen.set(false)}
      />
    </View>
  )
}
