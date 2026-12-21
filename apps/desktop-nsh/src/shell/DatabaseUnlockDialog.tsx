import { signal, Text, View } from 'nsh'
import { replyHostRequest, type HostRequestEnvelope } from '../api'
import { unlockWindowOpen } from '../stores/app'
import { Button, InlineError, Input } from '../ui'

export const pendingUnlockRequest = signal<HostRequestEnvelope | null>(null)

export function DatabaseUnlockDialog() {
  const password = signal('')
  const error = signal<string | null>(null)
  const submitting = signal(false)

  const submitUnlock = () => {
    const req = pendingUnlockRequest()
    if (!req) return
    if (!password().trim()) {
      error.set('Please enter your database unlock password.')
      return
    }
    submitting.set(true)
    error.set(null)
    try {
      replyHostRequest(req.id, true, { password: password() })
      password.set('')
      pendingUnlockRequest.set(null)
      unlockWindowOpen.set(false)
    } catch (err) {
      error.set(err instanceof Error ? err.message : String(err))
    } finally {
      submitting.set(false)
    }
  }

  const cancelUnlock = () => {
    const req = pendingUnlockRequest()
    if (req) {
      replyHostRequest(req.id, true, { password: null })
    }
    pendingUnlockRequest.set(null)
    unlockWindowOpen.set(false)
  }

  return (
    <View class="flex-1 bg-background p-6 justify-between gap-4">
      <View class="gap-2">
        <Text class="text-lg font-semibold text-foreground">Unlock Encrypted Database</Text>
        <Text class="text-xs text-muted-foreground">
          Enter your DeepChat SQLCipher database password to unlock your sessions and settings.
        </Text>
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
          onSubmit={submitUnlock}
        />
        <If when={error()}>{(err) => <InlineError message={err()} />}</If>
      </View>

      <View class="flex-row justify-end gap-2">
        <Button variant="outline" label="Cancel" onPress={cancelUnlock} />
        <Button
          testID="db-unlock-submit-btn"
          variant="primary"
          label="Unlock"
          loading={submitting()}
          onPress={submitUnlock}
        />
      </View>
    </View>
  )
}
