import { cleanup, effect, signal } from 'nsh'
import { coreStatus, createModelClient, readGrantedFile, showNativeOpenDialog } from '../../api'
import { selectedModelId, selectedProviderId } from '../../stores/modelCatalogStore'
import { selectedAgentId, selectedProjectPath } from '../../stores/projectStore'
import { activeSession, activeSessionId } from '../../stores/sessionStore'
import { tr } from '../../ui'

function destination() {
  return {
    sessionId: activeSessionId(),
    agentId: activeSession()?.agentId ?? selectedAgentId() ?? 'deepchat',
    project: selectedProjectPath(),
    providerId: selectedProviderId(),
    modelId: selectedModelId()
  }
}

export interface VoiceInputDeps {
  showOpenDialog?: typeof showNativeOpenDialog
  readFile?: typeof readGrantedFile
}

export function createVoiceInput(insert: (text: string) => void, deps?: VoiceInputDeps) {
  const openDialog = deps?.showOpenDialog ?? showNativeOpenDialog
  const readFile = deps?.readFile ?? readGrantedFile
  let nextId = 0
  const target = signal<(ReturnType<typeof destination> & { id: number }) | null>(null)
  const busy = signal(false)
  const capturing = signal(false)
  const fileDisabled = () => capturing() || busy()
  const error = signal<string | null>(null)

  function current(snapshot: ReturnType<typeof target>) {
    if (!snapshot || snapshot !== target()) return false
    const now = destination()
    return (
      snapshot.sessionId === now.sessionId &&
      snapshot.agentId === now.agentId &&
      snapshot.project === now.project &&
      snapshot.providerId === now.providerId &&
      snapshot.modelId === now.modelId
    )
  }

  function setOpen(open: boolean) {
    if (open === Boolean(target())) return
    capturing.set(false)
    target.set(open ? { ...destination(), id: ++nextId } : null)
    error.set(null)
  }

  effect(() => {
    if (target() && !current(target())) setOpen(false)
  })
  cleanup(() => target.set(null))

  const recordingId = () => (busy() ? null : target()?.id)

  async function submit(
    id: number,
    load: (
      valid: () => boolean
    ) => Promise<{ base64: string; mimeType: string; filename: string } | undefined>
  ) {
    const snapshot = target()
    if (!snapshot || id !== recordingId() || !current(snapshot)) return
    const { providerId, modelId } = snapshot
    busy.set(true)
    capturing.set(false)
    error.set(null)
    try {
      const audio = await load(() => current(snapshot))
      if (!audio || !current(snapshot)) return
      if (!providerId || !modelId || coreStatus().state !== 'ready') {
        error.set(tr('chat.input.selectTranscriptionModel'))
        return
      }
      const text = await createModelClient().transcribeAudio(
        providerId,
        modelId,
        audio.base64,
        audio.mimeType,
        audio.filename
      )
      if (!current(snapshot)) return
      if (text.trim()) {
        insert(text.trim())
        setOpen(false)
      } else {
        error.set(tr('chat.input.noSpeech'))
      }
    } catch (err) {
      if (current(snapshot)) error.set(err instanceof Error ? err.message : String(err))
    } finally {
      busy.set(false)
    }
  }

  function pickFile() {
    const id = recordingId()
    if (!id || fileDisabled()) return
    return submit(id, async (current) => {
      const picked = await openDialog({
        title: tr('chat.input.transcribeFile'),
        properties: ['openFile'],
        filters: [
          {
            name: tr('mcp.sampling.contentType.audio'),
            extensions: ['wav', 'mp3', 'm4a', 'webm', 'ogg', 'flac']
          }
        ]
      })
      if (!current() || picked.canceled || !picked.filePaths[0]) return
      const filePath = picked.filePaths[0]
      const base64 = await readFile(filePath, 'base64')
      const ext = filePath.split('.').pop()?.toLowerCase() || 'wav'
      const mimeMap: Record<string, string> = {
        wav: 'audio/wav',
        mp3: 'audio/mpeg',
        m4a: 'audio/mp4',
        webm: 'audio/webm',
        ogg: 'audio/ogg',
        flac: 'audio/flac'
      }

      return {
        base64,
        mimeType: mimeMap[ext] ?? 'audio/wav',
        filename: filePath.split(/[/\\]/).pop() || 'audio.wav'
      }
    })
  }

  function transcribe(id: number, base64: string, mimeType: string, filename: string) {
    return submit(id, async () => ({ base64, mimeType, filename }))
  }

  function setCapturing(id: number, active: boolean) {
    if (id !== recordingId()) return
    capturing.set(active)
    if (active) error.set(null)
  }

  return {
    open: () => Boolean(target()),
    setOpen,
    recordingId,
    busy,
    error,
    setCapturing,
    fileDisabled,
    pickFile,
    transcribe
  }
}
