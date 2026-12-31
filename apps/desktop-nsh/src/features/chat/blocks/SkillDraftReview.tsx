import { effect, Scroll, signal, Text, View } from 'nsh'
import type { DeepchatRouteInput, DeepchatRouteOutput } from '@shared/contracts/routes'
import { createSkillClient } from '../../../api'
import type { ChatMessageBlock } from '../../../stores/chatStreamStore'
import { Button, Dialog, InlineError, tr } from '../../../ui'

type Draft = Extract<DeepchatRouteOutput<'skills.reviewDraft'>, { status: 'pending' }>

// Only creation opens a review. Imported Electron traces have no local revision.
export function skillDraftId(block: ChatMessageBlock): string | undefined {
  if (block.toolName !== 'skill_manage' || block.status !== 'success' || !block.toolResponse) {
    return
  }
  try {
    const result = JSON.parse(block.toolResponse)
    if (
      result?.success === true &&
      result.action === 'create' &&
      result.revision === 1 &&
      typeof result.draftId === 'string'
    ) {
      return result.draftId
    }
  } catch {
    // Imported tool traces can contain plain text.
  }
}

export function SkillDraftReview(props: { sessionId: string; draftId: string }) {
  const client = createSkillClient()
  const scope = () => ({ sessionId: props.sessionId, draftId: props.draftId })
  const name = signal('')
  const preview = signal<Draft | null>(null)
  const busy = signal(false)
  const error = signal('')
  const outcome = signal('')
  let generation = 0

  async function review(input: DeepchatRouteInput<'skills.reviewDraft'>, initial = false) {
    if (!initial && busy()) return
    const current = ++generation
    busy.set(true)
    error.set('')
    try {
      const result = await client.reviewDraft(input)
      if (current !== generation) return
      preview.set(!initial && result.status === 'pending' ? result : null)
      if (result.status === 'changed' || result.status === 'conflict') {
        error.set(
          result.status === 'changed'
            ? tr('chat.skillDraft.result.changed')
            : tr('chat.skillDraft.result.conflict')
        )
        return
      }
      name.set(result.status === 'pending' ? result.name : '')
      if (result.status === 'installed') {
        outcome.set(tr('chat.skillDraft.result.installed', { name: result.name }))
      } else if (result.status === 'discarded') {
        outcome.set(tr('chat.skillDraft.result.discarded'))
      } else if (result.status === 'unavailable' && !initial) {
        outcome.set(tr('chat.skillDraft.result.unavailable'))
      }
    } catch (err) {
      if (current !== generation) return
      preview.set(null)
      error.set(
        tr('chat.skillDraft.result.failed', {
          error: err instanceof Error ? err.message : String(err)
        })
      )
    } finally {
      if (current === generation) busy.set(false)
    }
  }

  effect(() => {
    const source = scope()
    const current = generation
    queueMicrotask(() => {
      if (current !== generation) return
      name.set('')
      outcome.set('')
      preview.set(null)
      void review({ ...source, action: 'view' }, true)
    })
    return () => {
      generation++
    }
  })

  return (
    <View class="w-full">
      <If when={name() || error()}>
        <View class="flex-row items-center gap-3 mt-2">
          <Text class="text-sm text-foreground shrink truncate">
            {name()
              ? tr('chat.skillDraft.confirmationQuestion', { name: name() })
              : tr('chat.skillDraft.confirmationTitle')}
          </Text>
          <Button
            testID="skill-draft-view"
            size="sm"
            label={tr('chat.skillDraft.actions.view')}
            disabled={busy()}
            onPress={() => void review({ ...scope(), action: 'view' })}
          />
        </View>
      </If>
      <If when={error()}>{(message) => <InlineError message={message()} />}</If>
      <If when={outcome()}>
        {(message) => <Text class="text-sm mt-2 text-muted-foreground">{message()}</Text>}
      </If>
      <If when={preview()}>
        {(draft) => (
          <Dialog
            open
            title={tr('chat.skillDraft.previewTitle')}
            description={draft().name}
            width={680}
            onClose={() => {
              if (!busy()) preview.set(null)
            }}
            footer={
              <>
                <Button
                  testID="skill-draft-discard"
                  size="sm"
                  disabled={busy()}
                  label={tr('chat.skillDraft.actions.discard')}
                  onPress={() =>
                    void review({ ...scope(), action: 'discard', revision: draft().revision })
                  }
                />
                <Button
                  testID="skill-draft-install"
                  size="sm"
                  variant="primary"
                  disabled={busy()}
                  label={tr('chat.skillDraft.actions.install')}
                  onPress={() =>
                    void review({ ...scope(), action: 'install', revision: draft().revision })
                  }
                />
              </>
            }
          >
            <Scroll
              class="rounded-lg border border-border bg-muted/30 p-3"
              style={{ maxHeight: 360 }}
            >
              <Each of={Object.entries(draft().files)} key={([path]) => path}>
                {(file) => (
                  <View class="w-full gap-1 mb-3">
                    <Text class="text-sm font-semibold text-foreground">{file()[0]}</Text>
                    <Text class="text-xs font-mono text-foreground">{file()[1]}</Text>
                  </View>
                )}
              </Each>
            </Scroll>
          </Dialog>
        )}
      </If>
    </View>
  )
}
