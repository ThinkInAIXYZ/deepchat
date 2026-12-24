import { cleanup, effect, Scroll, signal, Text, View } from 'nsh'
import type {
  MemoryCommandRejectionReason,
  MemoryConflictItem,
  MemoryImpactPage,
  MemoryItem,
  MemoryLifecycle,
  MemoryLineageCursor,
  MemoryLineagePage,
  MemorySearchResult,
  MemorySourceSpan
} from '@shared/contracts/routes'
import { AGENT_MEMORY_CATEGORIES, type AgentMemoryCategory } from '@shared/types/agent-memory'
import { coreStatus, createMemoryClient } from '../../../api'
import {
  Badge,
  Button,
  Checkbox,
  ConfirmDialog,
  Dialog,
  InlineError,
  Input,
  pushToast,
  Select,
  TextArea,
  tr
} from '../../../ui'

const IMPORTANCE_VALUES = {
  low: 0.3,
  medium: 0.6,
  high: 0.9
} as const

type ImportanceChoice = keyof typeof IMPORTANCE_VALUES

function importanceChoiceFromNumber(val: number): ImportanceChoice {
  if (val >= 0.75) return 'high'
  if (val <= 0.45) return 'low'
  return 'medium'
}

function formatScore(val: number): string {
  return Number.isFinite(val) ? val.toFixed(2) : '—'
}

const COMMAND_REJECTION_KEYS: Record<MemoryCommandRejectionReason, string> = {
  unavailable: 'settings.deepchatAgents.memoryManager.commandRejected.unavailable',
  'not-found': 'settings.deepchatAgents.memoryManager.commandRejected.notFound',
  'invalid-state': 'settings.deepchatAgents.memoryManager.commandRejected.invalidState',
  conflict: 'settings.deepchatAgents.memoryManager.commandRejected.conflict',
  stale: 'settings.deepchatAgents.memoryManager.commandRejected.stale',
  anchored: 'settings.deepchatAgents.memoryManager.commandRejected.anchored'
}

function formatCommandRejection(reason: string | undefined): string {
  if (reason && reason in COMMAND_REJECTION_KEYS) {
    return tr(COMMAND_REJECTION_KEYS[reason as MemoryCommandRejectionReason])
  }
  return tr('settings.deepchatAgents.memoryManager.actionFailed')
}

function formatCategoryLabel(category: AgentMemoryCategory | null | undefined): string {
  if (!category) return tr('settings.deepchatAgents.memoryManager.categoryUncategorized')
  return tr(`settings.deepchatAgents.memoryManager.category.${category}`)
}

function formatKindLabel(kind: string): string {
  switch (kind) {
    case 'semantic':
      return tr('settings.deepchatAgents.memoryManager.kindSemantic')
    case 'episodic':
      return tr('settings.deepchatAgents.memoryManager.kindEpisodic')
    case 'reflection':
      return tr('settings.deepchatAgents.memoryManager.health.kind.reflection')
    case 'persona':
      return tr('settings.deepchatAgents.memoryManager.health.kind.persona')
    case 'working':
      return tr('settings.deepchatAgents.memoryManager.health.kind.working')
    default:
      return kind
  }
}

const MEMORY_STATUS_KEYS = new Set([
  'pending_embedding',
  'embedded',
  'error',
  'fts_only',
  'archived',
  'conflicted'
])

function formatStatusLabel(status: string): string {
  if (MEMORY_STATUS_KEYS.has(status)) {
    return tr(`settings.deepchatAgents.memoryManager.status.${status}`)
  }
  return status
}

function formatShortDate(ts: number): string {
  try {
    return new Date(ts).toLocaleString()
  } catch {
    return String(ts)
  }
}

function canEditMemoryItem(item: MemoryItem): boolean {
  return (
    item.status !== 'archived' &&
    item.status !== 'conflicted' &&
    item.conflictState !== 'challenged' &&
    (item.kind === 'episodic' || item.kind === 'semantic')
  )
}

export function MemoryListBrowserSection(props: {
  agentId: () => string
  memoryEnabled: () => boolean
  refreshTick: () => number
  onMutated: () => void
}) {
  const memories = signal<MemoryItem[]>([])
  const nextCursor = signal<string | null>(null)
  const loading = signal(false)
  const loadingMore = signal(false)
  const loadError = signal<string | null>(null)

  const searchQuery = signal('')
  const appliedSearchQuery = signal('')
  const searchResults = signal<MemorySearchResult[]>([])
  const searchLoading = signal(false)
  const searchError = signal<string | null>(null)
  const categoryFilter = signal<string>('all')
  const includeArchived = signal(false)

  // Expanded inline memory (keeps user at exact list position!)
  const expandedMemory = signal<MemoryItem | null>(null)
  const navigationStack = signal<MemoryItem[]>([])
  const editingInline = signal(false)
  const editContent = signal('')
  const editCategory = signal('__none__')
  const editImportance = signal<ImportanceChoice>('medium')
  const savingEdit = signal(false)
  const inlineError = signal<string | null>(null)
  const mutatingId = signal<string | null>(null)

  // Create dialog
  const createOpen = signal(false)
  const createContent = signal('')
  const createCategory = signal('__none__')
  const createImportance = signal<ImportanceChoice>('medium')
  const creating = signal(false)
  const createError = signal<string | null>(null)

  // Source span state
  const sourceOpen = signal(false)
  const sourceLoading = signal(false)
  const sourceError = signal<string | null>(null)
  const sourceSpan = signal<MemorySourceSpan>(null)

  // Lineage state
  const parentsOpen = signal(false)
  const parentsLoading = signal(false)
  const parentsError = signal<string | null>(null)
  const parentsUnavailable = signal(false)
  const parentsItems = signal<MemoryLineagePage['items']>([])
  const parentsCursor = signal<MemoryLineageCursor | null>(null)

  const childrenOpen = signal(false)
  const childrenLoading = signal(false)
  const childrenError = signal<string | null>(null)
  const childrenUnavailable = signal(false)
  const childrenItems = signal<MemoryLineagePage['items']>([])
  const childrenCursor = signal<MemoryLineageCursor | null>(null)

  // Lifecycle state
  const lifecycleOpen = signal(false)
  const lifecycleLoading = signal(false)
  const lifecycleError = signal<string | null>(null)
  const lifecycle = signal<MemoryLifecycle | null>(null)

  // Permanent delete + derived impact state
  const pendingDelete = signal<MemoryItem | null>(null)
  const deleting = signal(false)
  const impactLoading = signal(false)
  const impactItems = signal<MemoryImpactPage['items']>([])
  const selectedImpactIds = signal<string[]>([])
  const archivingImpact = signal(false)
  const deleteError = signal<string | null>(null)

  let pageSeq = 0
  let searchSeq = 0
  let detailSeq = 0
  let lastAgent = ''
  let searchTimer: ReturnType<typeof setTimeout> | null = null
  let disposed = false

  const clearSearchTimer = () => {
    if (searchTimer !== null) {
      clearTimeout(searchTimer)
      searchTimer = null
    }
  }

  cleanup(() => {
    disposed = true
    clearSearchTimer()
    searchSeq += 1
  })

  const clearExpandedDetails = () => {
    detailSeq += 1
    sourceOpen.set(false)
    sourceLoading.set(false)
    sourceError.set(null)
    sourceSpan.set(null)

    parentsOpen.set(false)
    parentsLoading.set(false)
    parentsError.set(null)
    parentsUnavailable.set(false)
    parentsItems.set([])
    parentsCursor.set(null)

    childrenOpen.set(false)
    childrenLoading.set(false)
    childrenError.set(null)
    childrenUnavailable.set(false)
    childrenItems.set([])
    childrenCursor.set(null)

    lifecycleOpen.set(false)
    lifecycleLoading.set(false)
    lifecycleError.set(null)
    lifecycle.set(null)
    inlineError.set(null)
  }

  const loadMemories = async (append = false) => {
    if (coreStatus().state !== 'ready') return
    const aid = props.agentId()
    if (!aid) return
    const cursor = append ? (nextCursor() ?? undefined) : undefined
    if (append && !cursor) return

    const seq = ++pageSeq
    if (append) {
      loadingMore.set(true)
    } else {
      loading.set(true)
      loadError.set(null)
    }
    try {
      const page = await createMemoryClient().page(aid, { cursor, limit: 50 })
      if (seq !== pageSeq || props.agentId() !== aid) return
      if (append) {
        const seen = new Set(memories().map((m) => m.id))
        const extra = page.items.filter((item) => !seen.has(item.id))
        memories.update((list) => [...list, ...extra])
      } else {
        memories.set(page.items)
      }
      nextCursor.set(page.nextCursor)
      const currentExp = expandedMemory()
      if (currentExp) {
        const refreshed = page.items.find((m) => m.id === currentExp.id)
        if (refreshed) expandedMemory.set(refreshed)
      }
    } catch (error) {
      if (seq !== pageSeq || props.agentId() !== aid) return
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      if (seq === pageSeq && props.agentId() === aid) {
        loading.set(false)
        loadingMore.set(false)
      }
    }
  }

  const isCurrentSearch = (aid: string, query: string, seq: number): boolean =>
    !disposed && seq === searchSeq && props.agentId() === aid && searchQuery().trim() === query

  const executeSearch = async (aid: string, query: string, seq: number) => {
    if (!isCurrentSearch(aid, query, seq)) return
    if (coreStatus().state !== 'ready') {
      searchLoading.set(false)
      return
    }
    searchLoading.set(true)
    searchError.set(null)
    try {
      const res = await createMemoryClient().search(aid, query, { limit: 50 })
      if (!isCurrentSearch(aid, query, seq)) return
      searchResults.set(Array.isArray(res) ? res : [])
      appliedSearchQuery.set(query)
    } catch (error) {
      if (!isCurrentSearch(aid, query, seq)) return
      searchResults.set([])
      appliedSearchQuery.set('')
      searchError.set(
        error instanceof Error
          ? error.message
          : tr('settings.deepchatAgents.memoryManager.searchFailed')
      )
    } finally {
      if (isCurrentSearch(aid, query, seq)) {
        searchLoading.set(false)
      }
    }
  }

  const queueSearch = (value: string, options?: { immediate?: boolean }) => {
    clearSearchTimer()
    const query = value.trim()
    const seq = ++searchSeq
    searchError.set(null)
    if (!query) {
      appliedSearchQuery.set('')
      searchResults.set([])
      searchLoading.set(false)
      return
    }
    if (appliedSearchQuery() !== query) {
      appliedSearchQuery.set('')
      searchResults.set([])
    }
    if (coreStatus().state !== 'ready') {
      searchLoading.set(false)
      return
    }
    const aid = props.agentId()
    if (!aid) {
      searchLoading.set(false)
      return
    }
    if (options?.immediate) {
      void executeSearch(aid, query, seq)
      return
    }
    searchLoading.set(true)
    searchTimer = setTimeout(() => {
      searchTimer = null
      void executeSearch(aid, query, seq)
    }, 200)
  }

  effect(() => {
    const aid = props.agentId()
    const _tick = props.refreshTick()
    void _tick
    if (coreStatus().state !== 'ready') return
    const agentChanged = lastAgent !== aid
    if (agentChanged) {
      lastAgent = aid
      clearSearchTimer()
      searchSeq += 1
    }
    queueMicrotask(() => {
      if (disposed || props.agentId() !== aid) return
      if (agentChanged) {
        searchQuery.set('')
        appliedSearchQuery.set('')
        searchResults.set([])
        searchError.set(null)
        searchLoading.set(false)
        categoryFilter.set('all')
        expandedMemory.set(null)
        navigationStack.set([])
        editingInline.set(false)
        clearExpandedDetails()
      }
      void loadMemories(false)
      if (!agentChanged && searchQuery().trim()) {
        queueSearch(searchQuery(), { immediate: true })
      }
    })
  })

  const selectMemory = (item: MemoryItem, pushHistory = false) => {
    const current = expandedMemory()
    if (!pushHistory && current?.id === item.id) {
      expandedMemory.set(null)
      editingInline.set(false)
      navigationStack.set([])
      clearExpandedDetails()
      return
    }
    if (pushHistory && current && current.id !== item.id) {
      navigationStack.update((stack) => [...stack, current])
    } else if (!pushHistory) {
      navigationStack.set([])
    }
    clearExpandedDetails()
    editingInline.set(false)
    expandedMemory.set(item)
  }

  const goBackMemory = () => {
    const stack = navigationStack()
    if (stack.length === 0) return
    const prev = stack[stack.length - 1]
    navigationStack.set(stack.slice(0, -1))
    clearExpandedDetails()
    editingInline.set(false)
    expandedMemory.set(prev)
  }

  const startInlineEdit = (item: MemoryItem) => {
    expandedMemory.set(item)
    editContent.set(item.content)
    editCategory.set(item.category ?? '__none__')
    editImportance.set(importanceChoiceFromNumber(item.importance))
    inlineError.set(null)
    editingInline.set(true)
  }

  const saveInlineEdit = async () => {
    const item = expandedMemory()
    if (!item || savingEdit() || coreStatus().state !== 'ready') return
    const content = editContent().trim()
    if (!content) {
      inlineError.set(tr('settings.memory.redesign.contentPlaceholder'))
      return
    }
    savingEdit.set(true)
    inlineError.set(null)
    try {
      const category =
        editCategory() === '__none__' ? null : (editCategory() as AgentMemoryCategory)
      const importance = IMPORTANCE_VALUES[editImportance()]
      const res = await createMemoryClient().update(props.agentId(), item.id, {
        content,
        category,
        importance
      })
      if (res.action === 'noop') {
        inlineError.set(
          res.reason === 'conflict'
            ? tr('settings.deepchatAgents.memoryManager.commandRejected.conflict')
            : res.reason === 'duplicate'
              ? tr('settings.deepchatAgents.memoryManager.addDuplicate')
              : tr('settings.memory.redesign.editRejected')
        )
        return
      }
      editingInline.set(false)
      await loadMemories(false)
      if (searchQuery().trim()) queueSearch(searchQuery(), { immediate: true })
      props.onMutated()
      pushToast({ title: tr('common.saved'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      inlineError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      savingEdit.set(false)
    }
  }

  const submitCreateMemory = async () => {
    const content = createContent().trim()
    if (!content || creating()) return
    if (coreStatus().state !== 'ready') {
      createError.set(tr('settings.deepchatAgents.memoryManager.commandRejected.unavailable'))
      return
    }
    creating.set(true)
    createError.set(null)
    try {
      const cat =
        createCategory() === '__none__' ? undefined : (createCategory() as AgentMemoryCategory)
      const res = await createMemoryClient().add(props.agentId(), {
        content,
        ...(cat ? { category: cat } : { kind: 'semantic' }),
        importance: IMPORTANCE_VALUES[createImportance()]
      })
      if (res.action === 'noop') {
        createError.set(
          res.reason === 'duplicate'
            ? tr('settings.deepchatAgents.memoryManager.addDuplicate')
            : tr('settings.deepchatAgents.memoryManager.addSkipped')
        )
        return
      }
      createOpen.set(false)
      createContent.set('')
      await loadMemories(false)
      if (searchQuery().trim()) queueSearch(searchQuery(), { immediate: true })
      props.onMutated()
      pushToast({ title: tr('settings.memory.redesign.addMemory'), tone: 'success' })
    } catch (error) {
      createError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      creating.set(false)
    }
  }

  const loadSourceSpan = async (item: MemoryItem) => {
    if (coreStatus().state !== 'ready') return
    const seq = detailSeq
    sourceLoading.set(true)
    sourceError.set(null)
    try {
      const span = await createMemoryClient().getSourceSpan(props.agentId(), item.id)
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      sourceSpan.set(span)
    } catch (error) {
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      sourceError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      if (seq === detailSeq) sourceLoading.set(false)
    }
  }

  const loadLineageDirection = async (
    item: MemoryItem,
    direction: 'parents' | 'children',
    append = false
  ) => {
    if (coreStatus().state !== 'ready') return
    const seq = detailSeq
    const isParents = direction === 'parents'
    const setLoad = isParents ? parentsLoading : childrenLoading
    const setErr = isParents ? parentsError : childrenError
    const setUnavail = isParents ? parentsUnavailable : childrenUnavailable
    const setItems = isParents ? parentsItems : childrenItems
    const cursorSig = isParents ? parentsCursor : childrenCursor

    const cursor = append ? cursorSig() : null
    if (append && !cursor) return
    setLoad.set(true)
    setErr.set(null)
    try {
      const page = await createMemoryClient().getLineage(props.agentId(), item.id, direction, {
        cursor,
        limit: 20
      })
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      if (!page) {
        setUnavail.set(true)
        setItems.set([])
        cursorSig.set(null)
        return
      }
      setUnavail.set(false)
      setItems.set(append ? [...setItems(), ...page.items] : page.items)
      cursorSig.set(page.nextCursor)
    } catch (error) {
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      setErr.set(
        error instanceof Error ? error.message : tr('settings.memory.redesign.lineageLoadFailed')
      )
    } finally {
      if (seq === detailSeq) setLoad.set(false)
    }
  }

  const loadLifecycleDetails = async (item: MemoryItem) => {
    if (coreStatus().state !== 'ready') return
    const seq = detailSeq
    lifecycleLoading.set(true)
    lifecycleError.set(null)
    try {
      const lc = await createMemoryClient().getLifecycle(props.agentId(), item.id)
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      lifecycle.set(lc)
    } catch (error) {
      if (seq !== detailSeq || expandedMemory()?.id !== item.id) return
      lifecycleError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      if (seq === detailSeq) lifecycleLoading.set(false)
    }
  }

  const archiveOrRestore = async (item: MemoryItem, mode: 'archive' | 'restore') => {
    if (mutatingId() || coreStatus().state !== 'ready') return
    mutatingId.set(item.id)
    inlineError.set(null)
    try {
      const client = createMemoryClient()
      const res =
        mode === 'archive'
          ? await client.archive(props.agentId(), item.id)
          : await client.restore(props.agentId(), item.id)
      if (res.action === 'rejected') {
        inlineError.set(formatCommandRejection(res.reason))
        return
      }
      await loadMemories(false)
      if (searchQuery().trim()) queueSearch(searchQuery(), { immediate: true })
      props.onMutated()
      pushToast({
        title:
          mode === 'archive'
            ? tr('settings.memory.redesign.archive')
            : tr('settings.deepchatAgents.memoryManager.restore'),
        tone: 'success',
        durationMs: 1800
      })
    } catch (error) {
      inlineError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      mutatingId.set(null)
    }
  }

  const openDeleteConfirm = (item: MemoryItem) => {
    pendingDelete.set(item)
    deleteError.set(null)
    impactItems.set([])
    selectedImpactIds.set([])
    if (coreStatus().state === 'ready') {
      impactLoading.set(true)
      void createMemoryClient()
        .getImpact(props.agentId(), item.id, { limit: 20 })
        .then((page) => {
          if (pendingDelete()?.id === item.id) {
            impactItems.set(page?.items ?? [])
          }
        })
        .catch(() => {
          if (pendingDelete()?.id === item.id) impactItems.set([])
        })
        .finally(() => {
          if (pendingDelete()?.id === item.id) impactLoading.set(false)
        })
    }
  }

  const archiveSelectedImpacts = async () => {
    const target = pendingDelete()
    if (!target || archivingImpact() || coreStatus().state !== 'ready') return
    const selected = impactItems().filter((entry) => selectedImpactIds().includes(entry.memory.id))
    if (selected.length === 0) return
    archivingImpact.set(true)
    deleteError.set(null)
    try {
      const client = createMemoryClient()
      for (const entry of selected) {
        const res = await client.archiveImpact(
          props.agentId(),
          target.id,
          entry.memory.id,
          entry.revision
        )
        if (res.action === 'rejected') {
          deleteError.set(tr('settings.memory.redesign.impactStatusRejected'))
        }
      }
      const refreshed = await client.getImpact(props.agentId(), target.id, { limit: 20 })
      impactItems.set(refreshed?.items ?? [])
      selectedImpactIds.set([])
      await loadMemories(false)
      if (searchQuery().trim()) queueSearch(searchQuery(), { immediate: true })
      props.onMutated()
    } catch (error) {
      deleteError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      archivingImpact.set(false)
    }
  }

  const confirmPermanentDelete = async () => {
    const target = pendingDelete()
    if (!target || deleting() || coreStatus().state !== 'ready') return
    deleting.set(true)
    deleteError.set(null)
    try {
      const res = await createMemoryClient().remove(props.agentId(), target.id)
      if (res.action === 'rejected') {
        deleteError.set(formatCommandRejection(res.reason))
        return
      }
      if (expandedMemory()?.id === target.id) {
        expandedMemory.set(null)
        clearExpandedDetails()
      }
      pendingDelete.set(null)
      await loadMemories(false)
      if (searchQuery().trim()) queueSearch(searchQuery(), { immediate: true })
      props.onMutated()
      pushToast({ title: tr('common.delete'), tone: 'success', durationMs: 1800 })
    } catch (error) {
      deleteError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      deleting.set(false)
    }
  }

  const hasActiveSearchQuery = () => searchQuery().trim().length > 0

  const visibleRows = (): MemoryItem[] => {
    const q = searchQuery().trim()
    const base: MemoryItem[] = q ? (appliedSearchQuery() === q ? searchResults() : []) : memories()
    const cat = categoryFilter()
    const showArch = includeArchived()
    const filtered = base.filter((m) => {
      if (!showArch && m.status === 'archived') return false
      if (cat === 'uncategorized') return m.category === null
      if (cat !== 'all') return m.category === cat
      return true
    })
    // Keep currently inspected memory visible when editing or navigating via lineage
    const exp = expandedMemory()
    if (
      exp &&
      !filtered.some((m) => m.id === exp.id) &&
      (!q || editingInline() || navigationStack().length > 0)
    ) {
      return [exp, ...filtered]
    }
    return filtered
  }

  const emptyMessage = () => {
    if (hasActiveSearchQuery()) {
      return tr('settings.deepchatAgents.memoryManager.noSearchResults')
    }
    if (categoryFilter() !== 'all') {
      return tr('settings.deepchatAgents.memoryManager.noCategoryResults')
    }
    return tr('settings.deepchatAgents.memoryManager.emptyMemories')
  }

  const categoryItems = () => [
    { value: 'all', title: tr('settings.deepchatAgents.memoryManager.categoryFilterAll') },
    ...AGENT_MEMORY_CATEGORIES.map((c) => ({ value: c, title: formatCategoryLabel(c) })),
    {
      value: 'uncategorized',
      title: tr('settings.deepchatAgents.memoryManager.categoryUncategorized')
    }
  ]

  const formCategoryItems = () => [
    {
      value: '__none__',
      title: tr('settings.deepchatAgents.memoryManager.categoryUncategorized')
    },
    ...AGENT_MEMORY_CATEGORIES.map((c) => ({ value: c, title: formatCategoryLabel(c) }))
  ]

  const importanceItems = () => [
    { value: 'low', title: tr('settings.deepchatAgents.memoryManager.importanceLow') },
    { value: 'medium', title: tr('settings.deepchatAgents.memoryManager.importanceMedium') },
    { value: 'high', title: tr('settings.deepchatAgents.memoryManager.importanceHigh') }
  ]

  return (
    <View class="gap-3">
      <View class="flex-row flex-wrap items-center gap-2">
        <View class="flex-1 min-w-44">
          <Input
            testID="memory-search-input"
            value={searchQuery()}
            placeholder={tr('settings.deepchatAgents.memoryManager.searchPlaceholder')}
            onChange={(v) => {
              searchQuery.set(v)
              queueSearch(v)
            }}
            onSubmit={(val) => {
              searchQuery.set(val)
              queueSearch(val, { immediate: true })
            }}
          />
        </View>
        <Button
          testID="memory-search-btn"
          variant="outline"
          size="sm"
          icon="search"
          loading={searchLoading()}
          label={tr('settings.deepchatAgents.memoryManager.searchPlaceholder')}
          onPress={() => queueSearch(searchQuery(), { immediate: true })}
        />
        <View class="w-36">
          <Select
            value={categoryFilter()}
            items={categoryItems()}
            onChange={(v) => {
              if (v) categoryFilter.set(v)
            }}
          />
        </View>
        <Checkbox
          checked={includeArchived()}
          label={tr('settings.memory.redesign.includeArchived')}
          onChange={(checked) => includeArchived.set(checked)}
        />
        <Button
          testID="memory-add-btn"
          variant="primary"
          size="sm"
          icon="plus"
          disabled={!props.memoryEnabled()}
          label={tr('settings.memory.redesign.addMemory')}
          onPress={() => {
            createContent.set('')
            createCategory.set('__none__')
            createImportance.set('medium')
            createError.set(null)
            createOpen.set(true)
          }}
        />
      </View>

      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void loadMemories(false)} />
      </If>
      <If when={Boolean(searchError())}>
        <InlineError
          message={searchError()!}
          onRetry={() => queueSearch(searchQuery(), { immediate: true })}
        />
      </If>

      <If
        when={(loading() && memories().length === 0) || (hasActiveSearchQuery() && searchLoading())}
      >
        <Text class="text-xs text-muted-foreground py-4 text-center">{tr('common.loading')}</Text>
      </If>

      <If
        when={
          !loading() &&
          !(hasActiveSearchQuery() && searchLoading()) &&
          !searchError() &&
          visibleRows().length === 0
        }
      >
        <Text class="text-xs text-muted-foreground py-4 text-center">{emptyMessage()}</Text>
      </If>

      <View class="gap-2">
        <Each of={visibleRows()}>
          {(mem) => {
            const isExpanded = () => expandedMemory()?.id === mem().id
            const isBusy = () => mutatingId() === mem().id
            return (
              <View
                testID={`memory-item-${mem().id}`}
                class="rounded-lg border border-border bg-background p-3 gap-2"
              >
                <View class="flex-row items-start justify-between gap-2">
                  <View class="flex-1 min-w-0 gap-1">
                    <Text class="text-xs text-foreground">{mem().content}</Text>
                    <View class="flex-row flex-wrap items-center gap-1.5">
                      <Badge label={formatKindLabel(mem().kind)} variant="outline" />
                      <If when={Boolean(mem().category)}>
                        <Badge label={formatCategoryLabel(mem().category)} variant="secondary" />
                      </If>
                      <Badge
                        label={formatStatusLabel(mem().status)}
                        variant={
                          mem().status === 'archived'
                            ? 'warning'
                            : mem().status === 'conflicted'
                              ? 'destructive'
                              : 'success'
                        }
                      />
                      <Text class="text-xs text-muted-foreground">
                        {formatShortDate(mem().createdAt)}
                      </Text>
                    </View>
                  </View>
                  <View class="flex-row items-center gap-1 shrink-0">
                    <Button
                      testID={`memory-inspect-${mem().id}`}
                      variant="outline"
                      size="sm"
                      icon={isExpanded() ? 'chevron-up' : 'chevron-down'}
                      label={
                        isExpanded()
                          ? tr('common.close')
                          : tr('settings.memory.redesign.detailTitle')
                      }
                      onPress={() => selectMemory(mem())}
                    />
                    <If when={canEditMemoryItem(mem())}>
                      <Button
                        variant="ghost"
                        size="icon"
                        icon="edit-3"
                        disabled={isBusy()}
                        accessibilityLabel={tr('common.edit')}
                        onPress={() => startInlineEdit(mem())}
                      />
                    </If>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={isBusy()}
                      label={
                        mem().status === 'archived'
                          ? tr('settings.deepchatAgents.memoryManager.restore')
                          : tr('settings.memory.redesign.archive')
                      }
                      onPress={() =>
                        void archiveOrRestore(
                          mem(),
                          mem().status === 'archived' ? 'restore' : 'archive'
                        )
                      }
                    />
                    <Button
                      variant="ghost"
                      size="icon"
                      icon="trash-2"
                      disabled={isBusy()}
                      accessibilityLabel={tr(
                        'settings.deepchatAgents.memoryManager.deletePermanent'
                      )}
                      onPress={() => openDeleteConfirm(mem())}
                    />
                  </View>
                </View>

                <If when={isExpanded()}>
                  <View
                    testID="memory-inline-detail"
                    class="rounded-md border border-border bg-card p-3 gap-3 mt-1"
                  >
                    <If when={navigationStack().length > 0}>
                      <View class="flex-row items-center gap-2">
                        <Button
                          variant="outline"
                          size="sm"
                          icon="arrow-left"
                          label={tr('common.back')}
                          onPress={goBackMemory}
                        />
                      </View>
                    </If>

                    <If when={Boolean(inlineError())}>
                      <InlineError message={inlineError()!} />
                    </If>

                    <If when={editingInline()}>
                      <View class="gap-2">
                        <TextArea
                          label={tr('settings.memory.redesign.contentLabel')}
                          value={editContent()}
                          minHeight={80}
                          onChange={(v) => editContent.set(v)}
                        />
                        <View class="flex-row gap-2">
                          <View class="flex-1">
                            <Select
                              label={tr('settings.memory.redesign.categoryLabel')}
                              value={editCategory()}
                              items={formCategoryItems()}
                              onChange={(v) => {
                                if (v) editCategory.set(v)
                              }}
                            />
                          </View>
                          <View class="flex-1">
                            <Select
                              label={tr('settings.memory.redesign.importanceLabel')}
                              value={editImportance()}
                              items={importanceItems()}
                              onChange={(v) => {
                                if (v === 'low' || v === 'medium' || v === 'high') {
                                  editImportance.set(v)
                                }
                              }}
                            />
                          </View>
                        </View>
                        <View class="flex-row justify-end gap-2">
                          <Button
                            variant="outline"
                            size="sm"
                            label={tr('common.cancel')}
                            disabled={savingEdit()}
                            onPress={() => editingInline.set(false)}
                          />
                          <Button
                            variant="primary"
                            size="sm"
                            label={tr('common.save')}
                            loading={savingEdit()}
                            onPress={() => void saveInlineEdit()}
                          />
                        </View>
                      </View>
                    </If>

                    <View class="flex-row flex-wrap gap-2 text-xs text-muted-foreground">
                      <Badge label={`ID: ${mem().id.slice(0, 12)}`} variant="outline" />
                      <Badge
                        label={tr('settings.memory.redesign.kindLine', {
                          kind: formatKindLabel(mem().kind)
                        })}
                        variant="outline"
                      />
                      <Badge
                        label={`${tr('settings.memory.redesign.importanceLabel')}: ${formatScore(mem().importance)}`}
                        variant="secondary"
                      />
                      <If when={Boolean(mem().sourceSession)}>
                        <Badge
                          label={`${tr('settings.memory.redesign.sourceConversation')}: ${mem().sourceSession!.slice(0, 10)}`}
                          variant="outline"
                        />
                      </If>
                    </View>

                    {/* Source Conversation Span */}
                    <If when={Boolean(mem().sourceSession)}>
                      <View class="rounded-md border border-border bg-background p-2.5 gap-2">
                        <View class="flex-row items-center justify-between gap-2">
                          <Text class="text-xs font-medium text-foreground">
                            {tr('settings.memory.redesign.sourceConversation')}
                          </Text>
                          <Button
                            variant="ghost"
                            size="sm"
                            icon={sourceOpen() ? 'chevron-up' : 'chevron-down'}
                            label={sourceOpen() ? tr('common.close') : tr('common.open')}
                            onPress={() => {
                              const next = !sourceOpen()
                              sourceOpen.set(next)
                              if (next && !sourceSpan() && !sourceLoading()) {
                                void loadSourceSpan(mem())
                              }
                            }}
                          />
                        </View>
                        <If when={sourceOpen()}>
                          <If when={sourceLoading()}>
                            <Text class="text-xs text-muted-foreground">
                              {tr('common.loading')}
                            </Text>
                          </If>
                          <If when={Boolean(sourceError())}>
                            <InlineError
                              message={sourceError()!}
                              onRetry={() => void loadSourceSpan(mem())}
                            />
                          </If>
                          <If when={!sourceLoading() && !sourceError() && !sourceSpan()}>
                            <Text class="text-xs text-muted-foreground">
                              {tr('settings.deepchatAgents.memoryManager.sourceDialogEmpty')}
                            </Text>
                          </If>
                          <If when={Boolean(sourceSpan())}>
                            <View class="gap-1.5">
                              <Each of={sourceSpan()!.entries}>
                                {(entry) => (
                                  <View class="rounded border border-border/60 p-2 gap-0.5">
                                    <Text class="text-xs font-medium text-muted-foreground">
                                      {entry().role} · #{entry().orderSeq}
                                    </Text>
                                    <Text class="text-xs text-foreground">{entry().content}</Text>
                                  </View>
                                )}
                              </Each>
                            </View>
                          </If>
                        </If>
                      </View>
                    </If>

                    {/* Lineage Parents */}
                    <View class="rounded-md border border-border bg-background p-2.5 gap-2">
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs font-medium text-foreground">
                          {tr('settings.memory.redesign.lineageParents')}
                        </Text>
                        <Button
                          variant="ghost"
                          size="sm"
                          icon={parentsOpen() ? 'chevron-up' : 'chevron-down'}
                          label={parentsOpen() ? tr('common.close') : tr('common.open')}
                          onPress={() => {
                            const next = !parentsOpen()
                            parentsOpen.set(next)
                            if (next && parentsItems().length === 0 && !parentsUnavailable()) {
                              void loadLineageDirection(mem(), 'parents', false)
                            }
                          }}
                        />
                      </View>
                      <If when={parentsOpen()}>
                        <If when={parentsLoading() && parentsItems().length === 0}>
                          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                        </If>
                        <If when={Boolean(parentsError())}>
                          <InlineError
                            message={parentsError()!}
                            onRetry={() => void loadLineageDirection(mem(), 'parents', false)}
                          />
                        </If>
                        <If when={parentsUnavailable()}>
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.memory.redesign.lineageUnavailable')}
                          </Text>
                        </If>
                        <If
                          when={
                            !parentsLoading() &&
                            !parentsError() &&
                            !parentsUnavailable() &&
                            parentsItems().length === 0
                          }
                        >
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.memory.redesign.lineageEmpty')}
                          </Text>
                        </If>
                        <Each of={parentsItems()}>
                          {(edge) => (
                            <View class="rounded border border-border/60 p-2 gap-1">
                              <View class="flex-row items-center justify-between gap-2">
                                <Badge label={edge().derivationKind} variant="outline" />
                                <If when={Boolean(edge().memory)}>
                                  <Button
                                    variant="ghost"
                                    size="sm"
                                    label={tr('common.open')}
                                    onPress={() => selectMemory(edge().memory!, true)}
                                  />
                                </If>
                              </View>
                              <Text class="text-xs text-foreground">
                                {edge().memory?.content ?? edge().memoryId}
                              </Text>
                            </View>
                          )}
                        </Each>
                        <If when={Boolean(parentsCursor())}>
                          <Button
                            variant="outline"
                            size="sm"
                            loading={parentsLoading()}
                            label={tr('settings.memory.redesign.loadMore')}
                            onPress={() => void loadLineageDirection(mem(), 'parents', true)}
                          />
                        </If>
                      </If>
                    </View>

                    {/* Lineage Children */}
                    <View class="rounded-md border border-border bg-background p-2.5 gap-2">
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs font-medium text-foreground">
                          {tr('settings.memory.redesign.lineageChildren')}
                        </Text>
                        <Button
                          variant="ghost"
                          size="sm"
                          icon={childrenOpen() ? 'chevron-up' : 'chevron-down'}
                          label={childrenOpen() ? tr('common.close') : tr('common.open')}
                          onPress={() => {
                            const next = !childrenOpen()
                            childrenOpen.set(next)
                            if (next && childrenItems().length === 0 && !childrenUnavailable()) {
                              void loadLineageDirection(mem(), 'children', false)
                            }
                          }}
                        />
                      </View>
                      <If when={childrenOpen()}>
                        <If when={childrenLoading() && childrenItems().length === 0}>
                          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                        </If>
                        <If when={Boolean(childrenError())}>
                          <InlineError
                            message={childrenError()!}
                            onRetry={() => void loadLineageDirection(mem(), 'children', false)}
                          />
                        </If>
                        <If when={childrenUnavailable()}>
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.memory.redesign.lineageUnavailable')}
                          </Text>
                        </If>
                        <If
                          when={
                            !childrenLoading() &&
                            !childrenError() &&
                            !childrenUnavailable() &&
                            childrenItems().length === 0
                          }
                        >
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.memory.redesign.lineageEmpty')}
                          </Text>
                        </If>
                        <Each of={childrenItems()}>
                          {(edge) => (
                            <View class="rounded border border-border/60 p-2 gap-1">
                              <View class="flex-row items-center justify-between gap-2">
                                <Badge label={edge().derivationKind} variant="outline" />
                                <If when={Boolean(edge().memory)}>
                                  <Button
                                    variant="ghost"
                                    size="sm"
                                    label={tr('common.open')}
                                    onPress={() => selectMemory(edge().memory!, true)}
                                  />
                                </If>
                              </View>
                              <Text class="text-xs text-foreground">
                                {edge().memory?.content ?? edge().memoryId}
                              </Text>
                            </View>
                          )}
                        </Each>
                        <If when={Boolean(childrenCursor())}>
                          <Button
                            variant="outline"
                            size="sm"
                            loading={childrenLoading()}
                            label={tr('settings.memory.redesign.loadMore')}
                            onPress={() => void loadLineageDirection(mem(), 'children', true)}
                          />
                        </If>
                      </If>
                    </View>

                    {/* Lifecycle Panel */}
                    <View class="rounded-md border border-border bg-background p-2.5 gap-2">
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs font-medium text-foreground">
                          {tr('settings.memory.redesign.lifecycleDetails')}
                        </Text>
                        <Button
                          variant="ghost"
                          size="sm"
                          icon={lifecycleOpen() ? 'chevron-up' : 'chevron-down'}
                          label={lifecycleOpen() ? tr('common.close') : tr('common.open')}
                          onPress={() => {
                            const next = !lifecycleOpen()
                            lifecycleOpen.set(next)
                            if (next && !lifecycle() && !lifecycleLoading()) {
                              void loadLifecycleDetails(mem())
                            }
                          }}
                        />
                      </View>
                      <If when={lifecycleOpen()}>
                        <If when={lifecycleLoading()}>
                          <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
                        </If>
                        <If when={Boolean(lifecycleError())}>
                          <InlineError
                            message={lifecycleError()!}
                            onRetry={() => void loadLifecycleDetails(mem())}
                          />
                        </If>
                        <If when={!lifecycleLoading() && !lifecycleError() && !lifecycle()}>
                          <Text class="text-xs text-muted-foreground">
                            {tr('settings.deepchatAgents.memoryManager.lifecycle.empty')}
                          </Text>
                        </If>
                        <If when={Boolean(lifecycle())}>
                          <View class="gap-2">
                            <View class="flex-row flex-wrap gap-1.5">
                              <Badge
                                label={tr(
                                  `settings.deepchatAgents.memoryManager.lifecycle.tier.${lifecycle()!.decayTier}`
                                )}
                                variant={
                                  lifecycle()!.decayTier === 'archive_candidate'
                                    ? 'destructive'
                                    : lifecycle()!.decayTier === 'stale'
                                      ? 'warning'
                                      : 'secondary'
                                }
                              />
                              <Badge
                                label={
                                  lifecycle()!.recallable
                                    ? tr(
                                        'settings.deepchatAgents.memoryManager.lifecycle.recall.title'
                                      )
                                    : tr(
                                        'settings.deepchatAgents.memoryManager.lifecycle.recall.notRecallable'
                                      )
                                }
                                variant="outline"
                              />
                              <Badge
                                label={`${tr('settings.deepchatAgents.memoryManager.lifecycle.forget.score')}: ${formatScore(lifecycle()!.forget.decayScore)}`}
                                variant="outline"
                              />
                              <Badge
                                label={`${tr('settings.deepchatAgents.memoryManager.lifecycle.forget.age')}: ${formatScore(lifecycle()!.forget.ageDays)} · ${tr('settings.deepchatAgents.memoryManager.lifecycle.forget.halfLife')}: ${formatScore(lifecycle()!.forget.halfLifeDays)}`}
                                variant="outline"
                              />
                            </View>
                            <If when={Boolean(lifecycle()!.recall)}>
                              <Text class="text-xs text-muted-foreground">
                                {tr('settings.deepchatAgents.memoryManager.lifecycle.recall.title')}
                                :{' '}
                                {tr('settings.deepchatAgents.memoryManager.lifecycle.recall.final')}{' '}
                                {formatScore(lifecycle()!.recall!.final)} ·{' '}
                                {tr(
                                  'settings.deepchatAgents.memoryManager.lifecycle.recall.similarity'
                                )}{' '}
                                {formatScore(lifecycle()!.recall!.similarity)} ·{' '}
                                {tr(
                                  'settings.deepchatAgents.memoryManager.lifecycle.recall.recency'
                                )}{' '}
                                {formatScore(lifecycle()!.recall!.recency)} ·{' '}
                                {tr(
                                  'settings.deepchatAgents.memoryManager.lifecycle.recall.importance'
                                )}{' '}
                                {formatScore(lifecycle()!.recall!.importance)}
                              </Text>
                            </If>
                            <Text class="text-xs text-muted-foreground">
                              {tr('settings.deepchatAgents.memoryManager.lifecycle.archive.title')}:{' '}
                              {lifecycle()!.archiveEligibility.eligible
                                ? tr(
                                    'settings.deepchatAgents.memoryManager.lifecycle.archive.eligible'
                                  )
                                : [
                                    `${lifecycle()!.archiveEligibility.oldEnough ? '✓' : '✗'} ${tr('settings.deepchatAgents.memoryManager.lifecycle.archive.oldEnough')}`,
                                    `${lifecycle()!.archiveEligibility.decayedEnough ? '✓' : '✗'} ${tr('settings.deepchatAgents.memoryManager.lifecycle.archive.decayedEnough')}`,
                                    `${lifecycle()!.archiveEligibility.active ? '✓' : '✗'} ${tr('settings.deepchatAgents.memoryManager.lifecycle.archive.active')}`,
                                    `${!lifecycle()!.archiveEligibility.exempt ? '✓' : '✗'} ${tr('settings.deepchatAgents.memoryManager.lifecycle.archive.notExempt')}`
                                  ].join(' · ')}
                            </Text>
                          </View>
                        </If>
                      </If>
                    </View>
                  </View>
                </If>
              </View>
            )
          }}
        </Each>
      </View>

      <If when={Boolean(nextCursor()) && !searchQuery().trim()}>
        <View class="flex-row justify-center">
          <Button
            variant="outline"
            size="sm"
            loading={loadingMore()}
            label={tr('settings.memory.redesign.loadMore')}
            onPress={() => void loadMemories(true)}
          />
        </View>
      </If>

      <Dialog
        open={createOpen()}
        width={480}
        title={tr('settings.memory.redesign.addMemory')}
        onClose={() => {
          if (!creating()) createOpen.set(false)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={creating()}
              onPress={() => createOpen.set(false)}
            />
            <Button
              variant="primary"
              label={tr('settings.memory.redesign.addMemory')}
              loading={creating()}
              onPress={() => void submitCreateMemory()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(createError())}>
            <InlineError message={createError()!} />
          </If>
          <TextArea
            label={tr('settings.memory.redesign.contentLabel')}
            value={createContent()}
            placeholder={tr('settings.memory.redesign.contentPlaceholder')}
            minHeight={100}
            onChange={(v) => {
              createContent.set(v)
              createError.set(null)
            }}
          />
          <View class="flex-row gap-2">
            <View class="flex-1">
              <Select
                label={tr('settings.memory.redesign.categoryLabel')}
                value={createCategory()}
                items={formCategoryItems()}
                onChange={(v) => {
                  if (v) createCategory.set(v)
                }}
              />
            </View>
            <View class="flex-1">
              <Select
                label={tr('settings.memory.redesign.importanceLabel')}
                value={createImportance()}
                items={importanceItems()}
                onChange={(v) => {
                  if (v === 'low' || v === 'medium' || v === 'high') createImportance.set(v)
                }}
              />
            </View>
          </View>
        </View>
      </Dialog>

      <Dialog
        open={Boolean(pendingDelete())}
        width={520}
        title={tr('settings.deepchatAgents.memoryManager.deleteConfirmTitle')}
        description={tr('settings.deepchatAgents.memoryManager.deleteConfirmBody')}
        onClose={() => {
          if (!deleting()) pendingDelete.set(null)
        }}
        footer={
          <>
            <Button
              variant="outline"
              label={tr('common.cancel')}
              disabled={deleting() || archivingImpact()}
              onPress={() => pendingDelete.set(null)}
            />
            <Button
              variant="destructive"
              label={tr('settings.deepchatAgents.memoryManager.deletePermanent')}
              loading={deleting()}
              disabled={archivingImpact()}
              onPress={() => void confirmPermanentDelete()}
            />
          </>
        }
      >
        <View class="gap-3">
          <If when={Boolean(deleteError())}>
            <InlineError message={deleteError()!} />
          </If>
          <If when={Boolean(pendingDelete())}>
            <Text class="text-xs rounded-md border border-border bg-background p-2 text-foreground">
              {pendingDelete()!.content}
            </Text>
          </If>
          <If when={impactLoading()}>
            <Text class="text-xs text-muted-foreground">{tr('common.loading')}</Text>
          </If>
          <If when={impactItems().length > 0}>
            <View class="gap-2 rounded-md border border-border bg-background p-2.5">
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-xs font-medium text-foreground">
                  {tr('settings.memory.redesign.impactTitle')} ({impactItems().length})
                </Text>
                <Button
                  variant="outline"
                  size="sm"
                  loading={archivingImpact()}
                  disabled={selectedImpactIds().length === 0}
                  label={tr('settings.memory.redesign.impactArchiveSelected', {
                    count: selectedImpactIds().length
                  })}
                  onPress={() => void archiveSelectedImpacts()}
                />
              </View>
              <Scroll class="max-h-40">
                <View class="gap-1.5">
                  <Each of={impactItems()}>
                    {(entry) => (
                      <Checkbox
                        checked={selectedImpactIds().includes(entry().memory.id)}
                        label={entry().memory.content}
                        onChange={(checked) =>
                          selectedImpactIds.update((list) =>
                            checked
                              ? [...list, entry().memory.id]
                              : list.filter((id) => id !== entry().memory.id)
                          )
                        }
                      />
                    )}
                  </Each>
                </View>
              </Scroll>
            </View>
          </If>
        </View>
      </Dialog>
    </View>
  )
}

export function MemoryPersonaReviewSection(props: {
  agentId: () => string
  personaEvolutionEnabled: () => boolean
  expectedDraftCount: () => number
  refreshTick: () => number
  onMutated: () => void
}) {
  const drafts = signal<MemoryItem[]>([])
  const versions = signal<MemoryItem[]>([])
  const conflicts = signal<MemoryConflictItem[]>([])
  const loading = signal(false)
  const loadError = signal<string | null>(null)
  const busyId = signal<string | null>(null)
  const actionError = signal<string | null>(null)
  const pendingRollback = signal<MemoryItem | null>(null)
  const rollingBack = signal(false)
  let seq = 0

  const loadAll = async () => {
    if (coreStatus().state !== 'ready') return
    const aid = props.agentId()
    if (!aid) return
    const current = ++seq
    loading.set(true)
    loadError.set(null)
    try {
      const client = createMemoryClient()
      const [nextDrafts, nextVersions, nextConflicts] = await Promise.all([
        client.listPersonaDrafts(aid),
        client.listPersonaVersions(aid),
        client.listConflicts(aid)
      ])
      if (current !== seq || props.agentId() !== aid) return
      drafts.set(nextDrafts)
      versions.set(nextVersions)
      conflicts.set(nextConflicts)
    } catch (error) {
      if (current !== seq || props.agentId() !== aid) return
      loadError.set(error instanceof Error ? error.message : tr('common.error.requestFailed'))
    } finally {
      if (current === seq) loading.set(false)
    }
  }

  effect(() => {
    const _aid = props.agentId()
    const _tick = props.refreshTick()
    void _aid
    void _tick
    if (coreStatus().state !== 'ready') return
    queueMicrotask(() => void loadAll())
  })

  const activeVersion = () =>
    versions().find(
      (v) => v.personaState === 'active' || (v.personaState == null && v.supersededBy === null)
    ) ?? null

  const timelineVersions = () =>
    versions().filter((v) => v.personaState !== 'draft' && v.personaState !== 'rejected')

  const reviewDraft = async (draftId: string, decision: 'approve' | 'reject') => {
    if (busyId() || coreStatus().state !== 'ready') return
    const aid = props.agentId()
    busyId.set(draftId)
    actionError.set(null)
    try {
      const client = createMemoryClient()
      const res =
        decision === 'approve'
          ? await client.approvePersonaDraft(aid, draftId)
          : await client.rejectPersonaDraft(aid, draftId)
      if (res.action === 'rejected') {
        actionError.set(formatCommandRejection(res.reason))
        await loadAll()
        return
      }
      await loadAll()
      props.onMutated()
      pushToast({
        title:
          decision === 'approve'
            ? tr('settings.deepchatAgents.memoryManager.approve')
            : tr('settings.deepchatAgents.memoryManager.reject'),
        tone: 'success',
        durationMs: 1800
      })
    } catch (error) {
      actionError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      busyId.set(null)
    }
  }

  const toggleAnchor = async (version: MemoryItem) => {
    if (busyId() || coreStatus().state !== 'ready') return
    busyId.set(version.id)
    actionError.set(null)
    try {
      const res = await createMemoryClient().setPersonaAnchor(
        props.agentId(),
        version.id,
        !version.isAnchor
      )
      if (res.action === 'rejected') {
        actionError.set(formatCommandRejection(res.reason))
      }
      await loadAll()
      props.onMutated()
    } catch (error) {
      actionError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      busyId.set(null)
    }
  }

  const confirmRollback = async () => {
    const target = pendingRollback()
    if (!target || rollingBack() || coreStatus().state !== 'ready') return
    rollingBack.set(true)
    actionError.set(null)
    try {
      const res = await createMemoryClient().rollbackPersona(props.agentId(), target.id)
      if (res.action === 'rejected') {
        actionError.set(formatCommandRejection(res.reason))
        return
      }
      pendingRollback.set(null)
      await loadAll()
      props.onMutated()
      pushToast({
        title: tr('settings.deepchatAgents.memoryManager.rollback'),
        tone: 'success',
        durationMs: 1800
      })
    } catch (error) {
      actionError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      rollingBack.set(false)
    }
  }

  const resolveConflict = async (
    challengerId: string,
    outcome: 'keep_target' | 'keep_challenger' | 'keep_both'
  ) => {
    if (busyId() || coreStatus().state !== 'ready') return
    busyId.set(challengerId)
    actionError.set(null)
    try {
      const res = await createMemoryClient().resolveConflict(props.agentId(), challengerId, outcome)
      if (res.action === 'rejected') {
        actionError.set(formatCommandRejection(res.reason))
      }
      await loadAll()
      props.onMutated()
    } catch (error) {
      actionError.set(error instanceof Error ? error.message : tr('common.error.operationFailed'))
    } finally {
      busyId.set(null)
    }
  }

  return (
    <View class="gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <View class="flex-row items-center gap-2 flex-wrap">
          <Badge
            label={`${tr('settings.deepchatAgents.personaEvolutionTitle')}: ${
              props.personaEvolutionEnabled() ? tr('common.enabled') : tr('common.disabled')
            }`}
            variant={props.personaEvolutionEnabled() ? 'success' : 'outline'}
          />
          <Badge
            label={tr('settings.memory.redesign.personaDraftBadge', { count: drafts().length })}
            variant={drafts().length > 0 ? 'warning' : 'secondary'}
          />
          <If when={conflicts().length > 0}>
            <Badge
              label={tr('settings.memory.redesign.conflictBadge', { count: conflicts().length })}
              variant="destructive"
            />
          </If>
        </View>
        <Button
          variant="outline"
          size="sm"
          icon="refresh-cw"
          loading={loading()}
          label={tr('mcp.tools.refresh')}
          onPress={() => void loadAll()}
        />
      </View>

      <If when={Boolean(loadError())}>
        <InlineError message={loadError()!} onRetry={() => void loadAll()} />
      </If>
      <If when={Boolean(actionError())}>
        <InlineError message={actionError()!} />
      </If>

      {/* Pending Persona Evolution Drafts (I08) */}
      <View class="gap-2">
        <Text class="text-xs font-semibold text-foreground">
          {tr('settings.memory.redesign.personaDraftSectionTitle', { count: drafts().length })}
        </Text>
        <If when={drafts().length === 0 && !loading()}>
          <Text class="text-xs text-muted-foreground">
            {props.expectedDraftCount() > 0
              ? tr('common.loading')
              : props.personaEvolutionEnabled()
                ? tr('settings.deepchatAgents.memoryManager.personaEvolutionOnHint')
                : tr('settings.deepchatAgents.memoryManager.personaEvolutionOffHint')}
          </Text>
        </If>
        <Each of={drafts()}>
          {(draft) => (
            <View
              testID={`persona-draft-${draft().id}`}
              class="rounded-lg border border-border bg-background p-3 gap-2"
            >
              <If when={Boolean(draft().needsReview)}>
                <Badge
                  label={tr('settings.deepchatAgents.memoryManager.largeChange')}
                  variant="destructive"
                />
              </If>
              <View class="gap-2">
                <View class="rounded-md border border-border/60 bg-card p-2 gap-1">
                  <Text class="text-xs font-medium text-muted-foreground">
                    {tr('settings.deepchatAgents.memoryManager.personaCurrent')}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {activeVersion()?.content ||
                      tr('settings.deepchatAgents.memoryManager.personaNone')}
                  </Text>
                </View>
                <View class="rounded-md border border-border bg-card p-2 gap-1">
                  <Text class="text-xs font-medium text-foreground">
                    {tr('settings.deepchatAgents.memoryManager.personaProposed')}
                  </Text>
                  <Text class="text-xs text-foreground">{draft().content}</Text>
                </View>
              </View>
              <View class="flex-row justify-end gap-2">
                <Button
                  testID={`persona-draft-reject-${draft().id}`}
                  variant="outline"
                  size="sm"
                  disabled={busyId() === draft().id}
                  label={tr('settings.deepchatAgents.memoryManager.reject')}
                  onPress={() => void reviewDraft(draft().id, 'reject')}
                />
                <Button
                  testID={`persona-draft-approve-${draft().id}`}
                  variant="primary"
                  size="sm"
                  loading={busyId() === draft().id}
                  label={tr('settings.deepchatAgents.memoryManager.approve')}
                  onPress={() => void reviewDraft(draft().id, 'approve')}
                />
              </View>
            </View>
          )}
        </Each>
      </View>

      {/* Memory Conflicts */}
      <If when={conflicts().length > 0}>
        <View class="gap-2 pt-2 border-t border-border">
          <Text class="text-xs font-semibold text-foreground">
            {tr('settings.memory.redesign.conflictSectionTitle', { count: conflicts().length })}
          </Text>
          <Each of={conflicts()}>
            {(c) => (
              <View class="rounded-lg border border-border bg-background p-3 gap-2">
                <View class="gap-1.5">
                  <Text class="text-xs text-muted-foreground">
                    {tr('settings.memory.redesign.conflictExisting')}: {c().target.content}
                  </Text>
                  <Text class="text-xs text-foreground">
                    {tr('settings.memory.redesign.conflictNew')}: {c().challenger.content}
                  </Text>
                </View>
                <View class="flex-row flex-wrap justify-end gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={busyId() === c().challenger.id}
                    label={tr('settings.deepchatAgents.memoryManager.keepTarget')}
                    onPress={() => void resolveConflict(c().challenger.id, 'keep_target')}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={busyId() === c().challenger.id}
                    label={tr('settings.deepchatAgents.memoryManager.keepChallenger')}
                    onPress={() => void resolveConflict(c().challenger.id, 'keep_challenger')}
                  />
                  <Button
                    variant="primary"
                    size="sm"
                    loading={busyId() === c().challenger.id}
                    label={tr('settings.deepchatAgents.memoryManager.keepBoth')}
                    onPress={() => void resolveConflict(c().challenger.id, 'keep_both')}
                  />
                </View>
              </View>
            )}
          </Each>
        </View>
      </If>

      {/* Persona Version Timeline */}
      <View class="gap-2 pt-2 border-t border-border">
        <Text class="text-xs font-semibold text-foreground">
          {tr('settings.memory.redesign.tabPersona')} ({timelineVersions().length})
        </Text>
        <If when={timelineVersions().length === 0 && !loading()}>
          <Text class="text-xs text-muted-foreground">
            {tr('settings.deepchatAgents.memoryManager.emptyPersona')}
          </Text>
        </If>
        <Each of={timelineVersions()}>
          {(ver) => {
            const isAct = () => activeVersion()?.id === ver().id
            return (
              <View class="rounded-lg border border-border bg-background p-3 gap-2">
                <View class="flex-row items-center justify-between gap-2">
                  <View class="flex-row items-center gap-1.5 flex-wrap">
                    <Badge
                      label={
                        isAct()
                          ? tr('settings.deepchatAgents.memoryManager.personaActive')
                          : formatShortDate(ver().createdAt)
                      }
                      variant={isAct() ? 'success' : 'outline'}
                    />
                    <If when={Boolean(ver().isAnchor)}>
                      <Badge
                        label={tr('settings.deepchatAgents.memoryManager.anchored')}
                        variant="secondary"
                      />
                    </If>
                  </View>
                  <View class="flex-row items-center gap-1.5">
                    <Button
                      variant="ghost"
                      size="sm"
                      icon={ver().isAnchor ? 'unlock' : 'lock'}
                      disabled={busyId() === ver().id}
                      label={
                        ver().isAnchor
                          ? tr('settings.deepchatAgents.memoryManager.unanchor')
                          : tr('settings.deepchatAgents.memoryManager.anchor')
                      }
                      onPress={() => void toggleAnchor(ver())}
                    />
                    <If when={!isAct()}>
                      <Button
                        variant="outline"
                        size="sm"
                        icon="rotate-ccw"
                        disabled={busyId() === ver().id}
                        label={tr('settings.deepchatAgents.memoryManager.rollback')}
                        onPress={() => pendingRollback.set(ver())}
                      />
                    </If>
                  </View>
                </View>
                <Text class="text-xs text-muted-foreground">{ver().content}</Text>
              </View>
            )
          }}
        </Each>
      </View>

      <ConfirmDialog
        open={Boolean(pendingRollback())}
        title={tr('settings.deepchatAgents.memoryManager.rollbackConfirmTitle')}
        description={tr('settings.deepchatAgents.memoryManager.rollbackConfirmBody')}
        confirmLabel={tr('settings.deepchatAgents.memoryManager.rollback')}
        cancelLabel={tr('common.cancel')}
        destructive
        loading={rollingBack()}
        onConfirm={() => void confirmRollback()}
        onCancel={() => {
          if (!rollingBack()) pendingRollback.set(null)
        }}
      />
    </View>
  )
}
