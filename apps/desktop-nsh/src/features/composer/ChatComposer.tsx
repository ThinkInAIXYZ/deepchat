import { Picker, signal, View } from 'nsh'
import { Input as BaseInput } from 'nsh/base'
import { activeSessionId, getSessionDraft, setSessionDraft } from '../../stores/sessionStore'
import { sendChatMessage, type PendingAttachment } from '../../stores/chatStreamStore'
import { pushToast, tr } from '../../ui'
import { AttachmentShelf } from './AttachmentShelf'
import { ComposerToolbar } from './ComposerToolbar'
import { detectComposerTrigger, filterSuggestions, type ComposerSuggestionItem } from './extensions'
import { SuggestionPopover } from './SuggestionPopover'

export interface ChatComposerProps {
  /** Optional horizontal constraint (defaults to full width inside container). */
  maxWidth?: number
  /** Compact outer padding when centered on NewThreadView. */
  inset?: boolean
}

/**
 * Multi-line chat composer matching DeepChat's ChatInputBox.vue with IME composition guard,
 * @ / suggestion triggers, per-session drafts, attachments, and compact inline toolbar.
 */
export function ChatComposer(props: ChatComposerProps = {}) {
  const isComposing = signal(false)
  const attachments = signal<PendingAttachment[]>([])
  const highlightedIndex = signal(0)
  const suggestions = signal<ComposerSuggestionItem[]>([])

  const text = () => getSessionDraft(activeSessionId())

  const updateText = (next: string) => {
    setSessionDraft(activeSessionId() ?? '__new__', next)
    const trig = detectComposerTrigger(next)
    if (trig) {
      suggestions.set(filterSuggestions(trig.trigger, trig.query))
      highlightedIndex.set(0)
    } else {
      suggestions.set([])
    }
  }

  const applySuggestion = (item: ComposerSuggestionItem) => {
    const current = text()
    const replaced = current.replace(/(^|\s)[@/][^\s]*$/, `$1${item.insertText}`)
    updateText(replaced)
    suggestions.set([])
  }

  const handleSend = () => {
    if (isComposing()) return
    const value = text().trim()
    const currentAtts = attachments()
    if (!value && currentAtts.length === 0) return
    suggestions.set([])
    void sendChatMessage(value, currentAtts).then((accepted) => {
      if (accepted) {
        attachments.set([])
      }
    })
  }

  const handleAttachFiles = async () => {
    try {
      const picked = await Picker.pickFiles({ multiple: true })
      if (!picked || picked.length === 0) return
      const next: PendingAttachment[] = []
      for (const [idx, file] of picked.entries()) {
        if (file.status === 'tooLarge') {
          pushToast({
            title: file.name || 'File too large',
            tone: 'error',
            durationMs: 2400
          })
          continue
        }
        const rel = typeof file.relativePath === 'string' ? file.relativePath : ''
        const resolvedName = file.name || (rel ? rel.split('/').pop() : '') || 'file'
        next.push({
          id: `att-${Date.now()}-${idx}`,
          name: resolvedName,
          path: rel || resolvedName,
          mimeType: file.type || 'application/octet-stream',
          size: file.size
        })
      }
      if (next.length > 0) {
        attachments.update((prev) => [...prev, ...next])
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      if (!/cancel/i.test(msg)) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: msg,
          tone: 'error',
          durationMs: 2400
        })
      }
    }
  }

  const wrapperClass = () => (props.inset ? 'w-full' : 'w-full px-6 pb-3 pt-1 items-center')

  return (
    <View class={wrapperClass()}>
      <View class="w-full" style={props.maxWidth ? { maxWidth: props.maxWidth } : undefined}>
        <SuggestionPopover
          items={suggestions()}
          highlightedIndex={highlightedIndex()}
          onSelect={applySuggestion}
        />

        <View class="rounded-2xl border border-input/70 bg-card overflow-hidden">
          <AttachmentShelf
            attachments={attachments()}
            onRemove={(id) => attachments.update((list) => list.filter((a) => a.id !== id))}
          />

          <View class="px-3.5 pt-3 pb-1.5" style={{ minHeight: 62, maxHeight: 180 }}>
            <BaseInput
              testID="chat-composer-input"
              multiline
              value={text()}
              placeholder={tr('chat.input.placeholder')}
              submitBehavior="submit"
              class="flex-1 text-sm text-foreground"
              onChange={(ev) => updateText(ev.value)}
              onCompositionChange={(ev) => isComposing.set(ev.composing)}
              onPaste={(ev) => {
                if (ev.files && ev.files.length > 0) {
                  attachments.update((prev) => [
                    ...prev,
                    ...ev.files.map((file, idx) => ({
                      id: `paste-${Date.now()}-${idx}`,
                      name: file.name || 'pasted-file',
                      path: file.name || 'pasted-file',
                      mimeType: file.type || 'application/octet-stream',
                      size: file.size
                    }))
                  ])
                }
              }}
              onSubmit={() => {
                if (!isComposing()) {
                  handleSend()
                }
              }}
            />
          </View>

          <ComposerToolbar
            canSend={Boolean(text().trim() || attachments().length > 0)}
            onAttachFile={() => void handleAttachFiles()}
            onSend={handleSend}
          />
        </View>
      </View>
    </View>
  )
}
