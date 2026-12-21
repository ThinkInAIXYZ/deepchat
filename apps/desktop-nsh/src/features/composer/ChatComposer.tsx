import { Picker, signal, View } from 'nsh'
import { Input as BaseInput } from 'nsh/base'
import { activeSessionId, getSessionDraft, setSessionDraft } from '../../stores/sessionStore'
import { sendChatMessage, type PendingAttachment } from '../../stores/chatStreamStore'
import { AttachmentShelf } from './AttachmentShelf'
import { ComposerToolbar } from './ComposerToolbar'
import { detectComposerTrigger, filterSuggestions, type ComposerSuggestionItem } from './extensions'
import { SuggestionPopover } from './SuggestionPopover'

/**
 * Multi-line chat composer with IME composition guard (Enter while composing CJK text
 * NEVER accidentally sends), @ / suggestion triggers, per-session drafts, and attachments.
 */
export function ChatComposer() {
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
    setSessionDraft(activeSessionId() ?? '__new__', '')
    attachments.set([])
    suggestions.set([])
    void sendChatMessage(value, currentAtts)
  }

  const handleAttachFiles = async () => {
    try {
      const picked = await Picker.pickFiles({ multiple: true })
      if (!picked || picked.length === 0) return
      attachments.update((prev) => [
        ...prev,
        ...picked.map((file, idx) => ({
          id: `att-${Date.now()}-${idx}`,
          name: file.name || file.relativePath.split('/').pop() || 'file',
          path: file.relativePath || file.name,
          mimeType: file.type || 'application/octet-stream',
          size: file.size
        }))
      ])
    } catch {
      // Picker cancelled or unavailable
    }
  }

  return (
    <View class="px-4 pb-3 pt-1">
      <SuggestionPopover
        items={suggestions()}
        highlightedIndex={highlightedIndex()}
        onSelect={applySuggestion}
      />

      <View class="rounded-2xl border border-border bg-card">
        <AttachmentShelf
          attachments={attachments()}
          onRemove={(id) => attachments.update((list) => list.filter((a) => a.id !== id))}
        />

        <View class="px-3 pt-2.5 pb-1" style={{ minHeight: 56, maxHeight: 180 }}>
          <BaseInput
            testID="chat-composer-input"
            multiline
            value={text()}
            placeholder="Ask DeepChat anything..."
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
  )
}
