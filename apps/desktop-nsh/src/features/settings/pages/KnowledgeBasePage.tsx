import { Clipboard, effect, Scroll, signal, Text, View } from 'nsh'
import { ModelType } from '@shared/model'
import type {
  BuiltinKnowledgeConfig,
  KnowledgeFileMessage,
  QueryResult
} from '@shared/types/knowledge'
import {
  coreStatus,
  createConfigClient,
  createDeviceClient,
  createKnowledgeClient,
  createModelClient,
  createProviderCatalogClient,
  createProviderClient,
  offlinePreviewMode
} from '../../../api'
import { isAcpProvider } from '../../../stores/modelCatalogStore'
import {
  Badge,
  Button,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Select,
  Switch,
  tr
} from '../../../ui'
import { ExternalKnowledgeSection } from '../components/ExternalKnowledgeSection'
import {
  SettingsFieldRow,
  SettingsPageShell,
  SettingsSectionCard
} from '../components/SettingsPrimitives'

interface SpecializedModelOption {
  providerId: string
  providerName: string
  modelId: string
  modelName: string
}

interface KnowledgeBaseSummary {
  config: BuiltinKnowledgeConfig
  files: KnowledgeFileMessage[]
}

interface FileProgressState {
  completed: number
  error: number
  total: number
}

function encodeModelOption(providerId: string, modelId: string): string {
  return `${providerId}::${modelId}`
}

function decodeModelOption(raw: string): { providerId: string; modelId: string } | null {
  if (!raw || raw === '__none__') return null
  const idx = raw.indexOf('::')
  if (idx <= 0) return null
  const providerId = raw.slice(0, idx)
  const modelId = raw.slice(idx + 2)
  return providerId && modelId ? { providerId, modelId } : null
}

function parseStrictNonNegativeInt(raw: string): number | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  if (!/^\d+$/.test(trimmed)) return null
  const parsed = Number(trimmed)
  return Number.isSafeInteger(parsed) && parsed >= 0 ? parsed : null
}

function fileStatusBadgeVariant(
  status?: string
): 'success' | 'warning' | 'destructive' | 'info' | 'outline' {
  if (status === 'completed') return 'success'
  if (status === 'processing') return 'info'
  if (status === 'error') return 'destructive'
  if (status === 'paused') return 'warning'
  return 'outline'
}

function fileStatusLabel(status?: string): string {
  if (status === 'completed') return tr('settings.knowledgeBase.uploadCompleted')
  if (status === 'processing') return tr('settings.knowledgeBase.processing')
  if (status === 'error') return tr('settings.knowledgeBase.uploadError')
  if (status === 'paused') return tr('settings.knowledgeBase.paused')
  return status ?? 'unknown'
}

export function KnowledgeBasePage() {
  const bases = signal<KnowledgeBaseSummary[]>([])
  const embeddingModels = signal<SpecializedModelOption[]>([])
  const rerankModels = signal<SpecializedModelOption[]>([])
  const modelsLoaded = signal(false)
  const loadError = signal<string | null>(null)

  // Add / Edit Builtin KB dialog state
  const configDialogOpen = signal(false)
  const editingKbId = signal<string | null>(null)
  const draftName = signal('')
  const draftEmbedding = signal('')
  const draftRerank = signal('__none__')
  const draftAutoDetectDims = signal(true)
  const draftDimensions = signal('')
  const draftNormalized = signal(true)
  const draftChunkSize = signal('1024')
  const draftChunkOverlap = signal('128')
  const draftFragmentsNumber = signal('6')
  const dialogValidationError = signal<string | null>(null)
  const dialogSaving = signal(false)

  // Confirm dialogs (N01, N02, N05)
  const pendingRemoveKb = signal<BuiltinKnowledgeConfig | null>(null)
  const removingKb = signal(false)
  const pendingDeleteFile = signal<{
    kbId: string
    kbName: string
    fileId: string
    fileName: string
  } | null>(null)
  const pendingReAddFile = signal<{
    kbId: string
    kbName: string
    fileId: string
    fileName: string
  } | null>(null)

  // Per-file busy tracking & live progress
  const pendingFileKeys = signal<string[]>([])
  const fileProgressById = signal<Record<string, FileProgressState>>({})
  const fileActionErrors = signal<Record<string, string>>({})
  const expandedFileLists = signal<Record<string, boolean>>({})

  // Targeted test search state (I02, I03)
  const selectedQueryKbId = signal<string>('')
  const queryText = signal('')
  const queryStatus = signal<'idle' | 'loading' | 'done' | 'error'>('idle')
  const queryError = signal<string | null>(null)
  const queryMatches = signal<QueryResult[]>([])
  let querySeq = 0

  let hydrated = false
  let stopFileUpdated: (() => void) | null = null
  let stopFileProgress: (() => void) | null = null

  const fileKey = (kbId: string, fileId: string) => `${kbId}::${fileId}`

  const isFilePending = (kbId: string, fileId: string) =>
    pendingFileKeys().includes(fileKey(kbId, fileId))

  const setFilePending = (kbId: string, fileId: string, pending: boolean) => {
    const key = fileKey(kbId, fileId)
    pendingFileKeys.update((list) =>
      pending ? (list.includes(key) ? list : [...list, key]) : list.filter((k) => k !== key)
    )
  }

  const loadSpecializedModels = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const providerClient = createProviderClient()
      const catalogClient = createProviderCatalogClient()
      const modelClient = createModelClient()

      const rawSummaries = await providerClient.getProviderSummaries()
      const enabledProviders = rawSummaries.filter((p) => !isAcpProvider(p) && p.enable)
      const providerNameById = new Map(enabledProviders.map((p) => [p.id, p.name || p.id]))
      const enabledIds = enabledProviders.map((p) => p.id)

      const nextEmbedding: SpecializedModelOption[] = []
      const nextRerank: SpecializedModelOption[] = []
      const seenEmbed = new Set<string>()
      const seenRerank = new Set<string>()

      const collectModels = (
        providerId: string,
        models: Array<{ id: string; name?: string; type?: string; enabled?: boolean }>
      ) => {
        const providerName = providerNameById.get(providerId) ?? providerId
        for (const m of models) {
          if (m.enabled === false) continue
          const key = encodeModelOption(providerId, m.id)
          if (m.type === ModelType.Embedding && !seenEmbed.has(key)) {
            seenEmbed.add(key)
            nextEmbedding.push({
              providerId,
              providerName,
              modelId: m.id,
              modelName: m.name || m.id
            })
          } else if (m.type === ModelType.Rerank && !seenRerank.has(key)) {
            seenRerank.add(key)
            nextRerank.push({
              providerId,
              providerName,
              modelId: m.id,
              modelName: m.name || m.id
            })
          }
        }
      }

      const coveredProviders = new Set<string>()
      if (enabledIds.length > 0) {
        try {
          const snapshots = await catalogClient.listCatalogs(enabledIds)
          for (const snap of snapshots) {
            if (Array.isArray(snap.models) && snap.models.length > 0) {
              coveredProviders.add(snap.providerId)
              collectModels(snap.providerId, snap.models)
            }
          }
        } catch {
          // fall through to DB provider model lookup
        }

        const missingIds = enabledIds.filter((id) => !coveredProviders.has(id))
        if (missingIds.length > 0) {
          await Promise.all(
            missingIds.map(async (providerId) => {
              try {
                const dbModels = await modelClient.getDbProviderModels(providerId)
                collectModels(providerId, dbModels)
              } catch {
                // ignore provider catalog fallback error
              }
            })
          )
        }
      }

      embeddingModels.set(nextEmbedding)
      rerankModels.set(nextRerank)
    } catch {
      embeddingModels.set([])
      rerankModels.set([])
    } finally {
      modelsLoaded.set(true)
    }
  }

  const refresh = async () => {
    if (coreStatus().state !== 'ready') return
    try {
      const cfgs = await createConfigClient().getKnowledgeConfigs()
      const kbClient = createKnowledgeClient()
      const next: KnowledgeBaseSummary[] = []
      for (const cfg of cfgs) {
        const files = await kbClient.listFiles(cfg.id).catch(() => [])
        next.push({
          config: cfg,
          files: Array.isArray(files) ? files : []
        })
      }
      bases.set(next)
      loadError.set(null)

      const currentTarget = selectedQueryKbId()
      if (next.length === 0) {
        selectedQueryKbId.set('')
      } else if (!next.some((b) => b.config.id === currentTarget)) {
        selectedQueryKbId.set(next[0].config.id)
      }
    } catch (error) {
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    }
  }

  const attachKnowledgeEvents = () => {
    stopFileUpdated?.()
    stopFileProgress?.()
    const kbClient = createKnowledgeClient()
    stopFileUpdated = kbClient.onFileUpdated((updatedFile) => {
      bases.update((list) =>
        list.map((kb) => {
          const exists = kb.files.some((f) => f.id === updatedFile.id)
          if (!exists) return kb
          return {
            ...kb,
            files: kb.files.map((f) => (f.id === updatedFile.id ? updatedFile : f))
          }
        })
      )
      if (updatedFile.status !== 'processing') {
        fileProgressById.update((prev) => {
          if (!(updatedFile.id in prev)) return prev
          const next = { ...prev }
          delete next[updatedFile.id]
          return next
        })
      }
    })
    stopFileProgress = kbClient.onFileProgress((progress) => {
      fileProgressById.update((prev) => ({
        ...prev,
        [progress.fileId]: {
          completed: progress.completed,
          error: progress.error,
          total: progress.total
        }
      }))
    })
  }

  effect(() => {
    const ready = coreStatus().state === 'ready'
    if (ready && !hydrated) {
      hydrated = true
      queueMicrotask(() => {
        attachKnowledgeEvents()
        void Promise.all([refresh(), loadSpecializedModels()])
      })
    } else if (!ready) {
      hydrated = false
      stopFileUpdated?.()
      stopFileUpdated = null
      stopFileProgress?.()
      stopFileProgress = null
    }
  })

  const embeddingSelectItems = () => {
    const items = embeddingModels().map((m) => ({
      value: encodeModelOption(m.providerId, m.modelId),
      title: `${m.modelName} (${m.providerName})`
    }))
    // In edit mode, preserve existing embedding model label even if currently disabled
    const current = draftEmbedding()
    if (editingKbId() && current && !items.some((item) => item.value === current)) {
      const decoded = decodeModelOption(current)
      if (decoded) {
        items.unshift({
          value: current,
          title: `${decoded.modelId} (${decoded.providerId})`
        })
      }
    }
    return items
  }

  const rerankSelectItems = () => {
    const items = [
      { value: '__none__', title: tr('settings.acp.none') },
      ...rerankModels().map((m) => ({
        value: encodeModelOption(m.providerId, m.modelId),
        title: `${m.modelName} (${m.providerName})`
      }))
    ]
    const current = draftRerank()
    if (current && current !== '__none__' && !items.some((item) => item.value === current)) {
      const decoded = decodeModelOption(current)
      if (decoded) {
        items.push({
          value: current,
          title: `${decoded.modelId} (${decoded.providerId})`
        })
      }
    }
    return items
  }

  const queryTargetItems = () =>
    bases().map((b) => ({
      value: b.config.id,
      title: b.config.description || b.config.id
    }))

  const persistConfigs = async (configs: BuiltinKnowledgeConfig[]) => {
    if (coreStatus().state === 'ready') {
      await createConfigClient().setKnowledgeConfigs(configs)
      await refresh()
    } else if (offlinePreviewMode()) {
      const existingById = new Map(bases().map((b) => [b.config.id, b.files]))
      bases.set(configs.map((cfg) => ({ config: cfg, files: existingById.get(cfg.id) ?? [] })))
      if (configs.length === 0) {
        selectedQueryKbId.set('')
      } else if (!configs.some((c) => c.id === selectedQueryKbId())) {
        selectedQueryKbId.set(configs[0].id)
      }
    } else {
      throw new Error(
        'Core runtime is unavailable. Start or reconnect Core before saving knowledge base settings.'
      )
    }
  }

  const openCreateDialog = () => {
    editingKbId.set(null)
    draftName.set('')
    const firstEmbed = embeddingModels()[0]
    draftEmbedding.set(
      firstEmbed ? encodeModelOption(firstEmbed.providerId, firstEmbed.modelId) : ''
    )
    draftRerank.set('__none__')
    draftAutoDetectDims.set(true)
    draftDimensions.set('')
    draftNormalized.set(true)
    draftChunkSize.set('1024')
    draftChunkOverlap.set('128')
    draftFragmentsNumber.set('6')
    dialogValidationError.set(null)
    configDialogOpen.set(true)
    if (coreStatus().state === 'ready') {
      void loadSpecializedModels()
    }
  }

  const openEditDialog = (cfg: BuiltinKnowledgeConfig) => {
    editingKbId.set(cfg.id)
    draftName.set(cfg.description)
    draftEmbedding.set(encodeModelOption(cfg.embedding.providerId, cfg.embedding.modelId))
    draftRerank.set(
      cfg.rerank?.providerId && cfg.rerank?.modelId
        ? encodeModelOption(cfg.rerank.providerId, cfg.rerank.modelId)
        : '__none__'
    )
    draftAutoDetectDims.set(false)
    draftDimensions.set(Number.isFinite(cfg.dimensions) ? String(cfg.dimensions) : '')
    draftNormalized.set(cfg.normalized !== false)
    draftChunkSize.set(typeof cfg.chunkSize === 'number' ? String(cfg.chunkSize) : '1024')
    draftChunkOverlap.set(typeof cfg.chunkOverlap === 'number' ? String(cfg.chunkOverlap) : '128')
    draftFragmentsNumber.set(
      typeof cfg.fragmentsNumber === 'number' ? String(cfg.fragmentsNumber) : '6'
    )
    dialogValidationError.set(null)
    configDialogOpen.set(true)
    if (coreStatus().state === 'ready') {
      void loadSpecializedModels()
    }
  }

  const validateKbDraft = (): {
    error: string | null
    chunkSize: number
    chunkOverlap: number
    fragmentsNumber: number
    manualDimensions: number | null
  } => {
    const desc = draftName().trim()
    if (!desc) {
      return {
        error: 'Knowledge base description is required.',
        chunkSize: 1024,
        chunkOverlap: 128,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }

    const isEditing = Boolean(editingKbId())
    const selectedEmbed = decodeModelOption(draftEmbedding())
    if (!selectedEmbed) {
      return {
        error:
          'No enabled embedding model is selected. Configure and enable an Embedding model under Providers first.',
        chunkSize: 1024,
        chunkOverlap: 128,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }
    if (
      !isEditing &&
      !embeddingModels().some(
        (m) => m.providerId === selectedEmbed.providerId && m.modelId === selectedEmbed.modelId
      )
    ) {
      return {
        error:
          'Selected embedding model is not available. Enable a valid Embedding model under Providers.',
        chunkSize: 1024,
        chunkOverlap: 128,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }

    const rawChunkSize = draftChunkSize().trim()
    const chunkSize = rawChunkSize === '' ? 1024 : parseStrictNonNegativeInt(rawChunkSize)
    if (chunkSize === null || chunkSize < 1) {
      return {
        error: 'Chunk size must be a positive integer (e.g. 1024).',
        chunkSize: 1024,
        chunkOverlap: 128,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }

    // I04: Distinguish empty string from explicit 0; never coerce 0 to 128!
    const rawOverlap = draftChunkOverlap().trim()
    const chunkOverlap = rawOverlap === '' ? 128 : parseStrictNonNegativeInt(rawOverlap)
    if (chunkOverlap === null || chunkOverlap < 0) {
      return {
        error: 'Chunk overlap must be an integer greater than or equal to 0.',
        chunkSize,
        chunkOverlap: 0,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }
    if (chunkOverlap >= chunkSize) {
      return {
        error: `Chunk overlap (${chunkOverlap}) must be smaller than chunk size (${chunkSize}).`,
        chunkSize,
        chunkOverlap,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }

    const rawFragments = draftFragmentsNumber().trim()
    const fragmentsNumber = rawFragments === '' ? 6 : parseStrictNonNegativeInt(rawFragments)
    if (fragmentsNumber === null || fragmentsNumber < 1 || fragmentsNumber > 30) {
      return {
        error: 'Retrieved fragments count must be between 1 and 30.',
        chunkSize,
        chunkOverlap,
        fragmentsNumber: 6,
        manualDimensions: null
      }
    }

    let manualDimensions: number | null = null
    if (!isEditing && !draftAutoDetectDims()) {
      const parsedDims = parseStrictNonNegativeInt(draftDimensions())
      if (parsedDims === null || parsedDims < 1) {
        return {
          error: 'Embedding dimensions must be a positive integer when auto-detect is disabled.',
          chunkSize,
          chunkOverlap,
          fragmentsNumber,
          manualDimensions: null
        }
      }
      manualDimensions = parsedDims
    }

    return { error: null, chunkSize, chunkOverlap, fragmentsNumber, manualDimensions }
  }

  const saveKb = async () => {
    if (dialogSaving()) return
    const validation = validateKbDraft()
    if (validation.error) {
      dialogValidationError.set(validation.error)
      return
    }

    const desc = draftName().trim()
    const embedSel = decodeModelOption(draftEmbedding())!
    const rerankSel = decodeModelOption(draftRerank())
    const currentEditId = editingKbId()

    dialogSaving.set(true)
    dialogValidationError.set(null)
    try {
      const existingConfigs = bases().map((b) => b.config)
      let nextConfigs: BuiltinKnowledgeConfig[]

      if (currentEditId) {
        const existing = existingConfigs.find((c) => c.id === currentEditId)
        if (!existing) {
          throw new Error('Target knowledge base no longer exists.')
        }
        const updated: BuiltinKnowledgeConfig = {
          ...existing,
          description: desc,
          chunkSize: validation.chunkSize,
          chunkOverlap: validation.chunkOverlap,
          fragmentsNumber: validation.fragmentsNumber
        }
        if (rerankSel) {
          updated.rerank = rerankSel
        } else {
          delete updated.rerank
        }
        nextConfigs = existingConfigs.map((c) => (c.id === currentEditId ? updated : c))
      } else {
        let dimensions = validation.manualDimensions ?? 1536
        let normalized = draftNormalized()

        if (draftAutoDetectDims() && coreStatus().state === 'ready') {
          const detected = await createProviderClient().getEmbeddingDimensions(
            embedSel.providerId,
            embedSel.modelId
          )
          if (
            detected.errorMsg ||
            !Number.isFinite(detected.data.dimensions) ||
            detected.data.dimensions <= 0
          ) {
            throw new Error(
              detected.errorMsg || tr('settings.knowledgeBase.autoDetectDimensionsError')
            )
          }
          dimensions = detected.data.dimensions
          normalized = detected.data.normalized
        }

        const created: BuiltinKnowledgeConfig = {
          id: `kb-${Date.now()}`,
          description: desc,
          enabled: true,
          embedding: embedSel,
          ...(rerankSel ? { rerank: rerankSel } : {}),
          dimensions,
          normalized,
          chunkSize: validation.chunkSize,
          chunkOverlap: validation.chunkOverlap,
          fragmentsNumber: validation.fragmentsNumber
        }
        nextConfigs = [...existingConfigs, created]
      }

      await persistConfigs(nextConfigs)
      configDialogOpen.set(false)
      editingKbId.set(null)
      pushToast({
        title: currentEditId ? tr('common.saved') : tr('settings.knowledgeBase.configAdded'),
        description: desc,
        tone: 'success'
      })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      dialogValidationError.set(msg)
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      dialogSaving.set(false)
    }
  }

  const confirmRemoveKb = async () => {
    const target = pendingRemoveKb()
    if (!target || removingKb()) return
    removingKb.set(true)
    try {
      const remaining = bases()
        .filter((item) => item.config.id !== target.id)
        .map((item) => item.config)
      await persistConfigs(remaining)
      pendingRemoveKb.set(null)
      pushToast({
        title: tr('common.delete'),
        description: target.description || target.id,
        tone: 'success'
      })
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    } finally {
      removingKb.set(false)
    }
  }

  const toggleKbEnabled = async (kbId: string, enabled: boolean) => {
    const previous = bases().map((b) => b.config)
    const updated = previous.map((cfg) => (cfg.id === kbId ? { ...cfg, enabled } : cfg))
    try {
      await persistConfigs(updated)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const addFileToKb = async (kbId: string) => {
    if (coreStatus().state !== 'ready') {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: 'Core runtime is unavailable.',
        tone: 'error'
      })
      return
    }
    try {
      const picked = await createDeviceClient().selectFiles()
      if (!picked.canceled && picked.filePaths.length > 0) {
        const kbClient = createKnowledgeClient()
        for (const path of picked.filePaths) {
          const res = await kbClient.addFile(kbId, path)
          if (res.error) {
            pushToast({
              title: tr('settings.knowledgeBase.uploadError'),
              description: res.error,
              tone: 'error'
            })
          }
        }
        await refresh()
      }
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
    }
  }

  const confirmDeleteFile = async () => {
    const target = pendingDeleteFile()
    if (!target) return
    if (isFilePending(target.kbId, target.fileId)) return
    setFilePending(target.kbId, target.fileId, true)
    const key = fileKey(target.kbId, target.fileId)
    try {
      if (coreStatus().state !== 'ready') {
        throw new Error('Core runtime is unavailable.')
      }
      const deleted = await createKnowledgeClient().deleteFile(target.kbId, target.fileId)
      if (!deleted) {
        throw new Error(tr('common.error.operationFailed'))
      }
      pendingDeleteFile.set(null)
      fileActionErrors.update((prev) => {
        const next = { ...prev }
        delete next[key]
        return next
      })
      await refresh()
      pushToast({
        title: tr('common.delete'),
        description: target.fileName,
        tone: 'success'
      })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      fileActionErrors.update((prev) => ({ ...prev, [key]: msg }))
      pushToast({
        title: tr('common.error.operationFailed'),
        description: msg,
        tone: 'error'
      })
    } finally {
      setFilePending(target.kbId, target.fileId, false)
    }
  }

  const confirmReAddFile = async () => {
    const target = pendingReAddFile()
    if (!target) return
    if (isFilePending(target.kbId, target.fileId)) return
    setFilePending(target.kbId, target.fileId, true)
    const key = fileKey(target.kbId, target.fileId)
    pendingReAddFile.set(null)
    try {
      if (coreStatus().state !== 'ready') {
        throw new Error('Core runtime is unavailable.')
      }
      const result = await createKnowledgeClient().reAddFile(target.kbId, target.fileId)
      if (result.error) {
        throw new Error(result.error)
      }
      fileActionErrors.update((prev) => {
        const next = { ...prev }
        delete next[key]
        return next
      })
      if (result.data) {
        const nextFile = result.data
        bases.update((list) =>
          list.map((kb) =>
            kb.config.id === target.kbId
              ? {
                  ...kb,
                  files: kb.files.map((f) => (f.id === target.fileId ? nextFile : f))
                }
              : kb
          )
        )
      } else {
        await refresh()
      }
      pushToast({
        title: tr('settings.knowledgeBase.reAdd'),
        description: target.fileName,
        tone: 'info'
      })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      fileActionErrors.update((prev) => ({ ...prev, [key]: msg }))
      pushToast({
        title: tr('settings.knowledgeBase.uploadError'),
        description: `${target.fileName}: ${msg}`,
        tone: 'error'
      })
    } finally {
      setFilePending(target.kbId, target.fileId, false)
    }
  }

  const runTestSearch = async () => {
    const targetId = selectedQueryKbId()
    const q = queryText().trim()
    if (bases().length === 0 || !targetId) {
      queryStatus.set('error')
      queryError.set('No knowledge base is configured. Add a knowledge base before searching.')
      queryMatches.set([])
      return
    }
    if (!q) {
      queryStatus.set('error')
      queryError.set('Enter a search query first.')
      queryMatches.set([])
      return
    }
    if (coreStatus().state !== 'ready') {
      queryStatus.set('error')
      queryError.set('Core runtime is unavailable.')
      queryMatches.set([])
      return
    }

    const reqId = ++querySeq
    queryStatus.set('loading')
    queryError.set(null)
    try {
      const hits = await createKnowledgeClient().similarityQuery(targetId, q)
      if (reqId !== querySeq) return
      queryMatches.set(Array.isArray(hits) ? hits : [])
      queryStatus.set('done')
    } catch (error) {
      if (reqId !== querySeq) return
      queryMatches.set([])
      queryStatus.set('error')
      queryError.set(
        error instanceof Error ? error.message : tr('settings.knowledgeBase.searchError')
      )
    }
  }

  const hasEmbeddingModels = () => embeddingModels().length > 0
  const isEditingDialog = () => Boolean(editingKbId())

  return (
    <SettingsPageShell
      title={tr('settings.knowledgeBase.title')}
      description={tr('settings.knowledgeBase.builtInKnowledgeDescription')}
      action={
        <Button
          testID="kb-add-btn"
          variant="primary"
          size="sm"
          icon="plus"
          label={tr('settings.knowledgeBase.addKnowledgeBase')}
          onPress={openCreateDialog}
        />
      }
    >
      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void refresh()} />
      </If>

      <SettingsSectionCard
        title={`${tr('settings.knowledgeBase.builtInKnowledgeTitle')} (${bases().length})`}
      >
        <If when={bases().length === 0}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.knowledgeBase.builtInKnowledgeDescription')}
          </Text>
        </If>
        <Each of={bases()}>
          {(kb) => {
            const kbId = () => kb().config.id
            const kbName = () => kb().config.description || kb().config.id
            const showAll = () => Boolean(expandedFileLists()[kbId()])
            const visibleFiles = () => (showAll() ? kb().files : kb().files.slice(0, 8))
            return (
              <View
                testID={`kb-card-${kbId()}`}
                class="rounded-lg border border-border bg-background p-3 gap-2"
              >
                <View class="flex-row items-center justify-between gap-2">
                  <View class="gap-1 flex-1 min-w-0">
                    <Text class="text-sm font-medium text-foreground truncate">{kbName()}</Text>
                    <View class="flex-row items-center gap-1.5 flex-wrap">
                      <Badge
                        label={`${tr('settings.knowledgeBase.embeddingModel')}: ${kb().config.embedding.providerId}/${kb().config.embedding.modelId}`}
                        variant="outline"
                      />
                      <If when={Boolean(kb().config.rerank?.modelId)}>
                        <Badge
                          label={`${tr('settings.knowledgeBase.rerankModel')}: ${kb().config.rerank!.providerId}/${kb().config.rerank!.modelId}`}
                          variant="info"
                        />
                      </If>
                      <Badge
                        label={`Chunk ${kb().config.chunkSize ?? 1024} / Overlap ${kb().config.chunkOverlap ?? 128}`}
                        variant="secondary"
                      />
                      <Badge
                        label={`${kb().files.length} ${tr('settings.knowledgeBase.file')}`}
                        variant="secondary"
                      />
                    </View>
                  </View>
                  <Switch
                    checked={kb().config.enabled}
                    onChange={(enabled) => void toggleKbEnabled(kbId(), enabled)}
                  />
                </View>

                <If when={kb().files.length > 0}>
                  <View class="gap-1.5 pt-1.5 border-t border-border/60">
                    <Each of={visibleFiles()}>
                      {(file) => {
                        const pending = () => isFilePending(kbId(), file().id)
                        const progress = () => fileProgressById()[file().id]
                        const actionErr = () => fileActionErrors()[fileKey(kbId(), file().id)]
                        const errorReason = () => file().metadata?.errorReason || actionErr()
                        return (
                          <View class="rounded-md border border-border/60 bg-card px-2.5 py-1.5 gap-1">
                            <View class="flex-row items-center justify-between gap-2">
                              <View class="flex-1 min-w-0 gap-0.5">
                                <Text class="text-xs font-medium text-foreground truncate">
                                  {file().name}
                                </Text>
                                <If when={file().status === 'processing' && Boolean(progress())}>
                                  <Text class="text-xs text-muted-foreground">
                                    {progress()!.completed + progress()!.error}/{progress()!.total}{' '}
                                    chunks
                                  </Text>
                                </If>
                                <If when={Boolean(errorReason())}>
                                  <Text class="text-xs text-destructive">{errorReason()}</Text>
                                </If>
                              </View>
                              <View class="flex-row items-center gap-1 shrink-0">
                                <Badge
                                  label={fileStatusLabel(file().status)}
                                  variant={fileStatusBadgeVariant(file().status)}
                                />
                                <If when={file().status !== 'processing'}>
                                  <Button
                                    testID={`kb-file-readd-${file().id}`}
                                    variant="ghost"
                                    size="icon"
                                    icon="rotate-ccw"
                                    disabled={pending()}
                                    accessibilityLabel={`${tr('settings.knowledgeBase.reAdd')}: ${file().name}`}
                                    onPress={() =>
                                      pendingReAddFile.set({
                                        kbId: kbId(),
                                        kbName: kbName(),
                                        fileId: file().id,
                                        fileName: file().name
                                      })
                                    }
                                  />
                                </If>
                                <Button
                                  testID={`kb-file-delete-${file().id}`}
                                  variant="ghost"
                                  size="icon"
                                  icon="trash-2"
                                  disabled={pending()}
                                  accessibilityLabel={`${tr('settings.knowledgeBase.delete')}: ${file().name}`}
                                  onPress={() =>
                                    pendingDeleteFile.set({
                                      kbId: kbId(),
                                      kbName: kbName(),
                                      fileId: file().id,
                                      fileName: file().name
                                    })
                                  }
                                />
                              </View>
                            </View>
                          </View>
                        )
                      }}
                    </Each>
                    <If when={kb().files.length > 8}>
                      <Button
                        variant="ghost"
                        size="sm"
                        label={
                          showAll() ? 'Show fewer files' : `Show all ${kb().files.length} files`
                        }
                        onPress={() =>
                          expandedFileLists.update((prev) => ({
                            ...prev,
                            [kbId()]: !prev[kbId()]
                          }))
                        }
                      />
                    </If>
                  </View>
                </If>

                <View class="flex-row gap-1.5 flex-wrap">
                  <Button
                    variant="outline"
                    size="sm"
                    icon="plus"
                    label={tr('common.add')}
                    onPress={() => void addFileToKb(kbId())}
                  />
                  <Button
                    testID={`kb-edit-btn-${kbId()}`}
                    variant="outline"
                    size="sm"
                    icon="edit-3"
                    label={tr('common.edit')}
                    onPress={() => openEditDialog(kb().config)}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    icon="pause"
                    label={tr('settings.knowledgeBase.pauseAllRunningTasks')}
                    onPress={() => {
                      if (coreStatus().state === 'ready') {
                        void createKnowledgeClient()
                          .pauseAllRunningTasks(kbId())
                          .then(() => refresh())
                          .catch((err) =>
                            pushToast({
                              title: tr('common.error.operationFailed'),
                              description: err instanceof Error ? err.message : String(err),
                              tone: 'error'
                            })
                          )
                      }
                    }}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    icon="play"
                    label={tr('settings.knowledgeBase.resumeAllPausedTasks')}
                    onPress={() => {
                      if (coreStatus().state === 'ready') {
                        void createKnowledgeClient()
                          .resumeAllPausedTasks(kbId())
                          .then(() => refresh())
                          .catch((err) =>
                            pushToast({
                              title: tr('common.error.operationFailed'),
                              description: err instanceof Error ? err.message : String(err),
                              tone: 'error'
                            })
                          )
                      }
                    }}
                  />
                  <Button
                    testID={`kb-remove-btn-${kbId()}`}
                    variant="ghost"
                    size="sm"
                    icon="trash-2"
                    label={tr('common.delete')}
                    accessibilityLabel={`${tr('common.delete')}: ${kbName()}`}
                    onPress={() => pendingRemoveKb.set(kb().config)}
                  />
                </View>
              </View>
            )
          }}
        </Each>
      </SettingsSectionCard>

      <SettingsSectionCard
        title={tr('settings.knowledgeBase.searchKnowledge')}
        description={
          bases().length === 0
            ? 'Add a built-in knowledge base to test similarity search.'
            : undefined
        }
      >
        <If when={bases().length > 0}>
          <Select
            testID="kb-query-target-select"
            label={tr('settings.knowledgeBase.builtInKnowledgeTitle')}
            value={selectedQueryKbId()}
            items={queryTargetItems()}
            onChange={(val) => {
              if (val) {
                selectedQueryKbId.set(val)
                queryMatches.set([])
                queryStatus.set('idle')
                queryError.set(null)
              }
            }}
          />
        </If>
        <View class="flex-row items-end gap-2">
          <View class="flex-1">
            <Input
              testID="kb-query-input"
              value={queryText()}
              placeholder={tr('settings.knowledgeBase.searchKnowledgePlaceholder')}
              onChange={(v) => {
                queryText.set(v)
                queryError.set(null)
              }}
              onSubmit={() => void runTestSearch()}
            />
          </View>
          <Button
            testID="kb-query-submit-btn"
            variant="outline"
            size="md"
            icon="search"
            loading={queryStatus() === 'loading'}
            disabled={bases().length === 0 || !queryText().trim()}
            label={tr('settings.knowledgeBase.searchKnowledge')}
            onPress={() => void runTestSearch()}
          />
        </View>
        <If when={queryStatus() === 'error' && Boolean(queryError())}>
          <InlineError message={queryError()!} onRetry={() => void runTestSearch()} />
        </If>
        <If when={queryStatus() === 'done' && queryMatches().length === 0}>
          <Text class="text-xs text-muted-foreground">{tr('settings.knowledgeBase.noData')}</Text>
        </If>
        <If when={queryMatches().length > 0}>
          <Scroll class="max-h-72">
            <View class="gap-2">
              <Each of={queryMatches()}>
                {(hit) => (
                  <View class="rounded-md border border-border bg-background p-2.5 gap-1.5">
                    <View class="flex-row items-center justify-between gap-2">
                      <Badge
                        label={`score: ${(hit().distance * 100).toFixed(2)}%`}
                        variant="secondary"
                      />
                      <Button
                        variant="ghost"
                        size="sm"
                        icon="copy"
                        label={tr('settings.knowledgeBase.copy')}
                        onPress={() => {
                          void Clipboard.writeText(hit().metadata.content)
                          pushToast({
                            title: tr('settings.knowledgeBase.copySuccess'),
                            tone: 'success',
                            durationMs: 1600
                          })
                        }}
                      />
                    </View>
                    <Text class="text-xs text-foreground">{hit().metadata.content}</Text>
                    <Text class="text-xs text-muted-foreground">
                      {tr('settings.knowledgeBase.source')}: {hit().metadata.from}
                    </Text>
                  </View>
                )}
              </Each>
            </View>
          </Scroll>
        </If>
      </SettingsSectionCard>

      <ExternalKnowledgeSection />

      <Dialog
        open={configDialogOpen()}
        width={520}
        title={
          isEditingDialog()
            ? tr('settings.knowledgeBase.editBuiltinKnowledgeConfig')
            : tr('settings.knowledgeBase.addBuiltinKnowledgeConfig')
        }
        onClose={() => {
          if (!dialogSaving()) configDialogOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={dialogSaving()}
              onPress={() => configDialogOpen.set(false)}
            />
            <Button
              testID="kb-dialog-save-btn"
              variant="primary"
              label={
                isEditingDialog() ? tr('common.confirm') : tr('settings.knowledgeBase.addConfig')
              }
              loading={dialogSaving()}
              disabled={!isEditingDialog() && !hasEmbeddingModels()}
              onPress={() => void saveKb()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(dialogValidationError())}>
            <InlineError message={dialogValidationError()!} />
          </If>

          <If when={!isEditingDialog() && modelsLoaded() && !hasEmbeddingModels()}>
            <InlineError message="No enabled Embedding models found. Go to Providers settings to enable an Embedding model before creating a built-in knowledge base." />
          </If>

          <Input
            testID="kb-draft-name-input"
            label={tr('settings.knowledgeBase.descriptionDesc')}
            value={draftName()}
            placeholder={tr('settings.knowledgeBase.descriptionPlaceholder')}
            onChange={(v) => {
              draftName.set(v)
              dialogValidationError.set(null)
            }}
          />

          <View class="gap-1">
            <Select
              testID="kb-draft-embedding-select"
              label={tr('settings.knowledgeBase.embeddingModel')}
              value={draftEmbedding()}
              items={embeddingSelectItems()}
              disabled={isEditingDialog() || embeddingSelectItems().length === 0}
              placeholder={tr('settings.knowledgeBase.selectEmbeddingModel')}
              onChange={(v) => {
                if (v) draftEmbedding.set(v)
                dialogValidationError.set(null)
              }}
            />
            <Text class="text-xs text-muted-foreground">
              {isEditingDialog()
                ? 'Embedding model and vector dimensions cannot be changed on an existing index. Create a new knowledge base to switch embedding models.'
                : tr('settings.knowledgeBase.selectEmbeddingModelHelper')}
            </Text>
          </View>

          <View class="gap-1">
            <View class="flex-row items-end gap-2">
              <View class="flex-1">
                <Select
                  testID="kb-draft-rerank-select"
                  label={tr('settings.knowledgeBase.selectRerankModel')}
                  value={draftRerank()}
                  items={rerankSelectItems()}
                  onChange={(v) => {
                    draftRerank.set(v ?? '__none__')
                    dialogValidationError.set(null)
                  }}
                />
              </View>
              <If when={draftRerank() !== '__none__'}>
                <Button
                  variant="ghost"
                  size="sm"
                  icon="x"
                  label={tr('common.clear')}
                  onPress={() => draftRerank.set('__none__')}
                />
              </If>
            </View>
            <If when={rerankModels().length === 0}>
              <Text class="text-xs text-muted-foreground">
                No enabled Rerank models detected. Optional — basic vector retrieval works without
                reranking.
              </Text>
            </If>
          </View>

          <If when={!isEditingDialog()}>
            <SettingsFieldRow
              label={tr('settings.knowledgeBase.autoDetectDimensions')}
              control={
                <Switch
                  checked={draftAutoDetectDims()}
                  onChange={(v) => {
                    draftAutoDetectDims.set(v)
                    dialogValidationError.set(null)
                  }}
                />
              }
            />
            <If when={!draftAutoDetectDims()}>
              <View class="flex-row items-end gap-3">
                <Input
                  label={tr('settings.knowledgeBase.dimensions')}
                  value={draftDimensions()}
                  placeholder="1536"
                  class="flex-1"
                  onChange={(v) => {
                    draftDimensions.set(v)
                    dialogValidationError.set(null)
                  }}
                />
                <View class="pb-1">
                  <SettingsFieldRow
                    label={tr('settings.knowledgeBase.normalized')}
                    control={
                      <Switch
                        checked={draftNormalized()}
                        onChange={(v) => draftNormalized.set(v)}
                      />
                    }
                  />
                </View>
              </View>
            </If>
          </If>

          <View class="flex-row gap-2">
            <Input
              testID="kb-draft-chunk-size-input"
              label={tr('settings.knowledgeBase.chunkSize')}
              value={draftChunkSize()}
              class="flex-1"
              onChange={(v) => {
                draftChunkSize.set(v)
                dialogValidationError.set(null)
              }}
            />
            <Input
              testID="kb-draft-chunk-overlap-input"
              label={tr('settings.knowledgeBase.chunkOverlap')}
              value={draftChunkOverlap()}
              class="flex-1"
              onChange={(v) => {
                draftChunkOverlap.set(v)
                dialogValidationError.set(null)
              }}
            />
            <Input
              label={tr('settings.knowledgeBase.fragmentsNumber')}
              value={draftFragmentsNumber()}
              class="w-28"
              onChange={(v) => {
                draftFragmentsNumber.set(v)
                dialogValidationError.set(null)
              }}
            />
          </View>
        </View>
      </Dialog>

      <ConfirmDialog
        open={Boolean(pendingRemoveKb())}
        title={tr('settings.knowledgeBase.removeBuiltinKnowledgeConfirmTitle', {
          name: pendingRemoveKb()?.description || pendingRemoveKb()?.id || ''
        })}
        description={tr('settings.knowledgeBase.removeBuiltinKnowledgeConfirmDesc')}
        confirmLabel={tr('common.delete')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={removingKb()}
        onConfirm={() => void confirmRemoveKb()}
        onCancel={() => {
          if (!removingKb()) pendingRemoveKb.set(null)
        }}
      />

      <ConfirmDialog
        open={Boolean(pendingDeleteFile())}
        title={tr('settings.knowledgeBase.deleteFile.title')}
        description={
          pendingDeleteFile()
            ? `${tr('settings.knowledgeBase.deleteFile.content', {
                fileName: pendingDeleteFile()!.fileName
              })} (${pendingDeleteFile()!.kbName})`
            : ''
        }
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={
          pendingDeleteFile()
            ? isFilePending(pendingDeleteFile()!.kbId, pendingDeleteFile()!.fileId)
            : false
        }
        onConfirm={() => void confirmDeleteFile()}
        onCancel={() => pendingDeleteFile.set(null)}
      />

      <ConfirmDialog
        open={Boolean(pendingReAddFile())}
        title={tr('settings.knowledgeBase.reAddFile.title')}
        description={
          pendingReAddFile()
            ? `${tr('settings.knowledgeBase.reAddFile.content', {
                fileName: pendingReAddFile()!.fileName
              })} (${pendingReAddFile()!.kbName})`
            : ''
        }
        confirmLabel={tr('common.confirm')}
        cancelLabel={tr('common.cancel')}
        onConfirm={() => void confirmReAddFile()}
        onCancel={() => pendingReAddFile.set(null)}
      />
    </SettingsPageShell>
  )
}
