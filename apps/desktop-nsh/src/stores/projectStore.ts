import { computed, Picker, signal } from 'nsh'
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

export async function loadProjectsAndAgents(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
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

    if (agentsRes.status === 'fulfilled' && Array.isArray(agentsRes.value)) {
      const mapped: UIAgent[] = agentsRes.value.map((a) => ({
        id: a.id,
        name: a.name || a.id,
        type: a.type === 'acp' ? 'acp' : 'deepchat',
        enabled: a.enabled !== false
      }))
      if (mapped.length > 0) {
        agents.set(mapped)
        if (!mapped.some((a) => a.enabled && a.id === selectedAgentId())) {
          selectedAgentId.set(mapped.find((a) => a.enabled)?.id ?? 'deepchat')
        }
      }
    }
  } finally {
    projectsLoading.set(false)
    projectsLoaded.set(true)
  }
}

export async function pickWorkspaceFolder(): Promise<string | null> {
  try {
    if (coreStatus().state === 'ready') {
      const picked = await createProjectClient().selectDirectory()
      if (picked) {
        selectProject(picked)
        void loadProjectsAndAgents()
        return picked
      }
      return null
    }
  } catch {
    // Fallback to native NSH folder picker
  }
  try {
    const folder = await Picker.pickFolder()
    if (folder) {
      const folderPath = typeof folder === 'string' ? folder : (folder as { path?: string }).path
      if (folderPath) {
        selectProject(folderPath)
        return folderPath
      }
    }
  } catch {
    // Cancelled
  }
  return null
}

export async function openWorkspaceDirectory(dirPath: string): Promise<void> {
  if (coreStatus().state !== 'ready' || !dirPath) return
  try {
    await createProjectClient().openDirectory(dirPath)
  } catch (error) {
    console.warn('[ProjectStore] openDirectory failed:', error)
  }
}
