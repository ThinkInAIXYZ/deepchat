import { createMinimalProcessEnvironment } from '@/mcp/processEnvironment'
import type {
  UserPluginHook,
  UserPluginHookDiagnostic,
  UserPluginHookSource
} from '@shared/types/userPlugin'

interface HookOwner {
  pluginId: string
  digest: string
  root: string
  data: string
  hooks: UserPluginHook[]
  verify?: (signal: AbortSignal) => Promise<void>
  controller: AbortController
}

export interface UserPluginHookLease {
  isCurrent(): boolean
  revalidate(signal: AbortSignal): Promise<boolean>
}

export class UserPluginHooks {
  private readonly owners = new Map<string, HookOwner>()
  private readonly admitted = new WeakMap<UserPluginHookSource, HookOwner>()
  private activeRuns = new Map<string, number>()
  private updating = false
  private native?: {
    diagnostics(pluginId: string): Promise<UserPluginHookDiagnostic[]>
    retry(pluginId: string, invocationId: string): Promise<void>
  }

  useNative(runtime: NonNullable<UserPluginHooks['native']>): void {
    this.native = runtime
  }

  async readDiagnostics(pluginId: string): Promise<UserPluginHookDiagnostic[]> {
    return this.native ? this.native.diagnostics(pluginId) : []
  }

  beginRun(sessionId: string): void {
    if (this.updating) throw new Error('A plugin update is being applied; retry after it completes')
    this.activeRuns.set(sessionId, (this.activeRuns.get(sessionId) ?? 0) + 1)
  }

  endRun(sessionId: string): void {
    const count = (this.activeRuns.get(sessionId) ?? 1) - 1
    if (count > 0) this.activeRuns.set(sessionId, count)
    else this.activeRuns.delete(sessionId)
  }

  beginUpdate(): () => void {
    if (this.updating || this.activeRuns.size)
      throw new Error('Finish or stop active DeepChat turns before updating a plugin')
    this.updating = true
    return () => {
      this.updating = false
    }
  }

  constructor(
    private readonly environment: () => Record<string, string> = () =>
      createMinimalProcessEnvironment(process.env, process.platform)
  ) {}

  register(input: Omit<HookOwner, 'controller'>): void {
    this.unregister(input.pluginId)
    this.owners.set(input.pluginId, {
      ...input,
      hooks: input.hooks.map((hook) => ({ ...hook })),
      controller: new AbortController()
    })
  }

  unregister(pluginId: string): void {
    const owner = this.owners.get(pluginId)
    if (!owner) return
    owner.controller.abort(new Error('Plugin hook registration revoked'))
    this.owners.delete(pluginId)
  }

  /** A lease is tied to the registration instance, not just its digest. */
  lease(source: Pick<UserPluginHookSource, 'pluginId' | 'digest'>, hook: UserPluginHook) {
    const owner = this.owners.get(source.pluginId)
    const admitted = this.admitted.get(source as UserPluginHookSource)
    if (!owner || owner.digest !== source.digest || (admitted && admitted !== owner))
      return undefined
    if (!owner.hooks.some((item) => item.id === hook.id && item.event === hook.event))
      return undefined
    const isCurrent = () =>
      this.owners.get(source.pluginId) === owner &&
      !owner.controller.signal.aborted &&
      owner.digest === source.digest &&
      owner.hooks.some((item) => item.id === hook.id && item.event === hook.event)
    if (!isCurrent()) return undefined
    return {
      isCurrent,
      revalidate: async (signal: AbortSignal): Promise<boolean> => {
        if (!isCurrent()) return false
        signal.throwIfAborted()
        const active = AbortSignal.any([signal, owner.controller.signal])
        try {
          await owner.verify?.(active)
        } catch (error) {
          signal.throwIfAborted()
          if (
            this.owners.get(source.pluginId) !== owner &&
            error === owner.controller.signal.reason
          )
            return false
          throw error
        }
        return isCurrent()
      }
    } satisfies UserPluginHookLease
  }

  hasHooks(): boolean {
    return this.owners.size > 0
  }

  /** Snapshot of currently enabled prompt hooks; no filesystem or verification work. */
  promptHookKeys(): ReadonlySet<string> {
    const keys = new Set<string>()
    for (const [pluginId, owner] of this.owners)
      for (const hook of owner.hooks)
        if (hook.event === 'UserPromptSubmit') keys.add(`${pluginId}\0${owner.digest}\0${hook.id}`)
    return keys
  }

  async nativeSources(signal: AbortSignal): Promise<UserPluginHookSource[]> {
    const sources: UserPluginHookSource[] = []
    const owners = [...this.owners.values()]
    for (const owner of owners) {
      const active = AbortSignal.any([signal, owner.controller.signal])
      active.throwIfAborted()
      await owner.verify?.(active)
      active.throwIfAborted()
      if (this.owners.get(owner.pluginId) !== owner)
        throw new Error('Plugin hook configuration changed during admission')
      const source: UserPluginHookSource = {
        pluginId: owner.pluginId,
        digest: owner.digest,
        root: owner.root,
        data: owner.data,
        environment: this.environment(),
        hooks: owner.hooks.map((hook) => ({ ...hook }))
      }
      this.admitted.set(source, owner)
      sources.push(source)
    }
    signal.throwIfAborted()
    return sources
  }

  async retry(pluginId: string, invocationId: string): Promise<void> {
    if (!this.native) throw new Error('Native plugin hooks are unavailable')
    if (this.activeRuns.size || this.updating)
      throw new Error('Finish active turns and plugin updates before retrying a hook')
    return this.native.retry(pluginId, invocationId)
  }
}
