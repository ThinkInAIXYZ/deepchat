import { getHostPorts } from '@/host/runtime'
import type { StoreLike } from '@/config/storeLike'
import type { PluginToolPolicyDecision } from '@shared/types/plugin'

type StoredToolPolicy = {
  pluginId: string
  serverId: string
  tools: Record<string, PluginToolPolicyDecision>
  enabled: boolean
}

type ToolPolicySettings = {
  policies: StoredToolPolicy[]
}

export type PluginToolPolicyLookup = {
  managed: boolean
  decision: PluginToolPolicyDecision | null
}

let cachedStore: StoreLike<ToolPolicySettings> | null = null

function getStore(): StoreLike<ToolPolicySettings> {
  if (!cachedStore) {
    cachedStore = getHostPorts().stores.createStore<ToolPolicySettings>({
      name: 'plugin-tool-policies',
      defaults: {
        policies: []
      }
    })
  }
  return cachedStore
}

export function registerPluginToolPolicy(policy: StoredToolPolicy): void {
  const store = getStore()
  const policies = store.get<StoredToolPolicy[]>('policies') ?? []
  const filtered = policies.filter(
    (item) => !(item.pluginId === policy.pluginId && item.serverId === policy.serverId)
  )
  store.set('policies', [...filtered, policy])
}

export function unregisterPluginToolPolicies(pluginId: string): void {
  const store = getStore()
  const policies = store.get<StoredToolPolicy[]>('policies') ?? []
  store.set(
    'policies',
    policies.filter((policy) => policy.pluginId !== pluginId)
  )
}

export function getPluginToolPolicy(
  serverId: string,
  toolName: string
): PluginToolPolicyDecision | null {
  return resolvePluginToolPolicy(serverId, toolName).decision
}

function getEnabledServerPolicies(serverId: string): StoredToolPolicy[] {
  const policies = getStore().get<StoredToolPolicy[]>('policies') ?? []
  return policies.filter((policy) => policy.enabled && policy.serverId === serverId)
}

export function getExplicitlyDeniedPluginTools(serverId: string): string[] {
  const matches = getEnabledServerPolicies(serverId)
  if (matches.length !== 1) {
    return []
  }
  return Object.entries(matches[0].tools)
    .filter(([, decision]) => decision === 'deny')
    .map(([toolName]) => toolName)
}

export function resolvePluginToolPolicy(
  serverId: string,
  toolName: string
): PluginToolPolicyLookup {
  const matches = getEnabledServerPolicies(serverId)
  if (matches.length === 0) {
    return { managed: false, decision: null }
  }

  if (matches.length !== 1) {
    return { managed: true, decision: null }
  }

  const decision = matches[0].tools[toolName]
  return {
    managed: true,
    decision: decision === 'allow' || decision === 'ask' || decision === 'deny' ? decision : null
  }
}
