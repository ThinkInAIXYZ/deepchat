import { computed, signal } from 'nsh'
import { coreStatus, createConfigClient, createProjectClient, createSessionClient } from '../api'

export interface UIProject {
  name: string
  path: string
  icon: string | null
  exists: boolean
  sessionCount?: number
}

export interface UIAgent {
  id: string
  name: string
  type: 'deepchat' | 'acp'
  enabled: boolean
}

export const environments = signal<UIProject[]>([])
export const archivedProjectPaths = signal<string[]>([])
export const projects = signal<UIProject[]>([])
export const defaultProjectPath = signal<string | null>(null)
export const defaultChatWorkspacePath = signal<string | null>(null)
export const selectedProjectPath = signal<string | null>(null)
export const selectedProjectExists = signal<boolean>(true)
export const projectsLoading = signal<boolean>(false)
export const projectsLoaded = signal<boolean>(false)

export const agents = signal<UIAgent[]>([
  { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true }
])
export const selectedAgentId = signal<string>('deepchat')
export const filterAgentId = signal<string | null>(null)

export function basenameOfPath(input: string): string {
  const cleaned = input.replace(/[/\\]+$/, '')
  const parts = cleaned.split(/[/\\]/)
  return parts[parts.length - 1] || input
}

export const enabledAgents = computed(() => agents().filter((a) => a.enabled))

export const selectedAgent = computed(
  () =>
    enabledAgents().find((a) => a.id === selectedAgentId()) ??
    enabledAgents()[0] ?? {
      id: 'deepchat',
      name: 'DeepChat',
      type: 'deepchat' as const,
      enabled: true
    }
)

export const selectedProject = computed(() => {
  const path = selectedProjectPath()
  if (!path) return null
  return (
    projects().find((p) => p.path === path) ?? {
      name: basenameOfPath(path),
      path,
      icon: null,
      exists: selectedProjectExists()
    }
  )
})

export const isSelectedProjectUnavailable = computed(() => {
  const path = selectedProjectPath()
  if (!path) return false
  const found = projects().find((p) => p.path === path)
  if (found) return !found.exists
  return !selectedProjectExists()
})

export function selectProject(path: string | null): void {
  const normalized = path?.trim() || null
  selectedProjectPath.set(normalized)
  if (!normalized) {
    selectedProjectExists.set(true)
    return
  }
  const found = projects().find((p) => p.path === normalized)
  if (found) {
    selectedProjectExists.set(found.exists)
  } else if (coreStatus().state === 'ready') {
    void createProjectClient()
      .pathExists(normalized)
      .then((exists) => {
        if (selectedProjectPath() === normalized) {
          selectedProjectExists.set(exists)
        }
      })
      .catch(() => {})
  } else {
    selectedProjectExists.set(true)
  }
}

let agentsLoadSeq = 0
let agentsEventsUnsub: (() => void) | null = null
let agentsEventsRefCount = 0

function applyLoadedAgents(
  rawAgents: ReadonlyArray<{
    id: string
    name?: string | null
    type?: string
    agentType?: string
    enabled?: boolean
  }>
): void {
  const mapped: UIAgent[] = []
  const seen = new Set<string>()
  for (const raw of rawAgents) {
    const id = raw?.id?.trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    const isAcp = raw.type === 'acp' || raw.agentType === 'acp'
    mapped.push({
      id,
      name: raw.name?.trim() || id,
      type: isAcp ? 'acp' : 'deepchat',
      enabled: raw.enabled !== false
    })
  }
  if (mapped.length === 0) return
  agents.set(mapped)
  if (!mapped.some((a) => a.enabled && a.id === selectedAgentId())) {
    selectedAgentId.set(mapped.find((a) => a.enabled)?.id ?? 'deepchat')
  }
}

export async function refreshAgents(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  const seq = ++agentsLoadSeq
  try {
    const rawAgents = await createSessionClient().getAgents()
    if (seq !== agentsLoadSeq || !Array.isArray(rawAgents)) return
    applyLoadedAgents(rawAgents)
  } catch (error) {
    console.warn('[ProjectStore] refreshAgents failed:', error)
  }
}

function ensureAgentsChangedListener(): boolean {
  if (agentsEventsUnsub) return true
  try {
    const configClient = createConfigClient()
    if (typeof configClient.onAgentsChanged !== 'function') return false
    agentsEventsUnsub = configClient.onAgentsChanged(() => {
      if (coreStatus().state !== 'ready') return
      void refreshAgents()
    })
    return true
  } catch {
    return false
  }
}

/**
 * Subscribes to `config.agents.changed` bridge events so enabling, adding, editing,
 * or disabling ACP/DeepChat agents refreshes NewThreadView and Sidebar live without restart.
 */
export function subscribeAgentsChangedEvents(): () => void {
  if (!ensureAgentsChangedListener()) {
    return () => {}
  }
  agentsEventsRefCount += 1
  let disposed = false
  return () => {
    if (disposed) return
    disposed = true
    agentsEventsRefCount = Math.max(0, agentsEventsRefCount - 1)
    if (agentsEventsRefCount === 0 && agentsEventsUnsub) {
      try {
        agentsEventsUnsub()
      } catch {
        // ignore
      }
      agentsEventsUnsub = null
    }
  }
}

export async function loadProjectsAndAgents(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  const agentsSeq = ++agentsLoadSeq
  projectsLoading.set(true)
  try {
    const projectClient = createProjectClient()
    const sessionClient = createSessionClient()

    const [snapshotRes, agentsRes, agentCfgRes] = await Promise.allSettled([
      projectClient.getSnapshot(),
      sessionClient.getAgents(),
      createConfigClient().resolveDeepChatAgentConfig(selectedAgentId())
    ])

    if (snapshotRes.status === 'fulfilled' && snapshotRes.value) {
      const snap = snapshotRes.value
      const defPath = snap.defaultProjectPath?.trim() || null
      const defChatPath = snap.defaultChatWorkspacePath?.trim() || null
      defaultProjectPath.set(defPath)
      defaultChatWorkspacePath.set(defChatPath)

      const mappedEnvs: UIProject[] = []
      const mappedProjects: UIProject[] = []
      const seen = new Set<string>()
      for (const env of snap.environments ?? []) {
        const p = env.path?.trim()
        if (!p || seen.has(p)) continue
        seen.add(p)
        const envExtra = env as { sessionCount?: number }
        const item: UIProject = {
          name: env.name || basenameOfPath(p),
          path: p,
          icon: null,
          exists: env.exists !== false,
          sessionCount:
            typeof envExtra.sessionCount === 'number' ? envExtra.sessionCount : undefined
        }
        mappedEnvs.push(item)
        mappedProjects.push(item)
      }
      for (const proj of snap.projects ?? []) {
        const p = proj.path?.trim()
        if (!p || seen.has(p)) continue
        seen.add(p)
        mappedProjects.push({
          name: proj.name || basenameOfPath(p),
          path: p,
          icon: proj.icon ?? null,
          exists: proj.exists !== false
        })
      }
      environments.set(mappedEnvs)
      projects.set(mappedProjects)
      archivedProjectPaths.set(
        [...(snap.archivedEnvironments ?? []), ...(snap.removedEnvironments ?? [])]
          .map((e) => e.path?.trim())
          .filter((p): p is string => Boolean(p))
      )

      const agentCfg = agentCfgRes.status === 'fulfilled' ? agentCfgRes.value : undefined
      const resolvedDefaultPath = agentCfg?.defaultProjectPath?.trim() || defPath

      if (!selectedProjectPath() && resolvedDefaultPath) {
        selectProject(resolvedDefaultPath)
      } else if (selectedProjectPath()) {
        selectProject(selectedProjectPath())
      }
    }

    if (
      agentsSeq === agentsLoadSeq &&
      agentsRes.status === 'fulfilled' &&
      Array.isArray(agentsRes.value)
    ) {
      applyLoadedAgents(agentsRes.value)
    }
  } finally {
    projectsLoading.set(false)
    projectsLoaded.set(true)
  }
}

export async function pickWorkspaceFolder(): Promise<string | null> {
  if (coreStatus().state !== 'ready') {
    return null
  }
  try {
    const picked = await createProjectClient().selectDirectory()
    if (picked) {
      selectProject(picked)
      void loadProjectsAndAgents()
      return picked
    }
    return null
  } catch (error) {
    console.warn('[ProjectStore] selectDirectory failed:', error)
    return null
  }
}

export async function openWorkspaceDirectory(dirPath: string): Promise<void> {
  if (coreStatus().state !== 'ready' || !dirPath) return
  try {
    await createProjectClient().openDirectory(dirPath)
  } catch (error) {
    console.warn('[ProjectStore] openDirectory failed:', error)
  }
}
