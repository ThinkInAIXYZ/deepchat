import type { SessionDatabase } from '@/session/data/database'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import type { DimContent } from './content'
import {
  dimContextFinalize,
  type DimProductContextRequest,
  type DimProductContextReply
} from './productGateway'
import { dimSequence } from './sessionConnection'
import type { DimAuthorizedScope } from './scopes'

type AuthorizedSettings = Pick<DimProductContextReply, 'autoCompactionTriggerPercent'>
interface ProductContextOptions {
  database: SessionDatabase
  content: Pick<DimContent, 'latest'>
  resolve?(request: DimProductContextRequest, signal: AbortSignal): Promise<DimAuthorizedScope>
  /** Read-only prompt-hook snapshot taken before the first asynchronous preparation step. */
  promptHooks?(): ReadonlySet<string>
  authorize(
    binding: Readonly<DimSessionBinding>,
    signal: AbortSignal
  ): void | AuthorizedSettings | Promise<void | AuthorizedSettings>
  /** Skill, hook and other non-memory contributions of this request. */
  prepare(
    binding: Readonly<DimSessionBinding>,
    request: DimProductContextRequest,
    signal: AbortSignal,
    resolved?: DimAuthorizedScope,
    allowedPromptHooks?: ReadonlySet<string>
  ): Promise<DimProductContextReply>
  /**
   * The memory contribution. It is assembled after every asynchronous read of this preparation,
   * so a memory that was closed or archived while one was in flight is not returned.
   */
  memory?(
    binding: Readonly<DimSessionBinding>,
    request: DimProductContextRequest,
    signal: AbortSignal
  ): Promise<DimProductContextReply>
  ownedPaths?(sessionId: string, signal: AbortSignal): Promise<string[]>
}

export class DimProductContext {
  constructor(private readonly options: ProductContextOptions) {}

  readonly prepare = async (
    request: DimProductContextRequest,
    signal: AbortSignal
  ): Promise<DimProductContextReply> => {
    const allowedPromptHooks = this.options.promptHooks?.() ?? new Set<string>()
    signal.throwIfAborted()
    const resolved = await this.options.resolve?.(request, signal)
    if (resolved?.acceptedInput) request = { ...request, ...resolved.acceptedInput }
    const binding =
      resolved?.binding ??
      this.options.database.dimSessionBindingsTable.getByNative(request.sessionId)
    if (!binding) throw new Error('Native context has no current desktop binding')
    const scope = Object.freeze({ ...binding })
    // The native branch this model call belongs to: the outbound anchor keeps one position per
    // branch, so two lines of one session never overwrite each other.
    const branchId = resolved?.ref.branchId ?? binding.branchId
    const check = () => {
      resolved?.assertCurrent()
      signal.throwIfAborted()
      const current = this.options.database.dimSessionBindingsTable.get(binding.sessionId)
      if (
        !current ||
        current.dimSessionId !== scope.dimSessionId ||
        current.branchId !== scope.branchId ||
        current.generation !== scope.generation ||
        this.options.database.dimScopeChangesTable.get(binding.sessionId)
      )
        throw new Error('Native context belongs to a replaced session scope')
    }
    check()
    await this.options.authorize(scope, signal)
    check()
    const current = await this.options.content.latest(
      resolved?.ref ?? {
        sessionId: scope.dimSessionId,
        branchId: scope.branchId
      },
      ['step/model-start']
    )
    check()
    if (
      current.event?.data.request_id !== request.requestId ||
      current.event.data.turn_id !== request.turnId ||
      dimSequence(current.through) < dimSequence(request.through)
    )
      throw new Error('Native context request is no longer current')
    if (resolved?.maxProviderRoundsReached !== undefined)
      return { messages: [], maxProviderRoundsReached: resolved.maxProviderRoundsReached }
    const prepared = await this.options.prepare(
      scope,
      request,
      signal,
      resolved,
      allowedPromptHooks
    )
    check()
    await this.options.authorize(scope, signal)
    check()
    // Read the owned roots after the skill catalog publication: a root these contributions just
    // created must already be part of the same turn's roots, otherwise the roots message changes
    // between tool steps of one turn.
    const ownedPaths = this.options.ownedPaths
      ? await this.options.ownedPaths(request.sessionId, signal)
      : (resolved?.description.ownedPaths ?? [])
    check()
    await this.options.authorize(scope, signal)
    check()
    // Memory comes last: every asynchronous read above has settled, so the contribution reflects
    // the store as it is now, including a memory the user closed or archived meanwhile.
    const memory = await this.options.memory?.(scope, request, signal)
    check()
    const settings = await this.options.authorize(scope, signal)
    check()
    // No asynchronous step may follow this synchronous finalization: a plugin disabled or
    // replaced during the owned-root/memory reads must not contribute a stale cached result.
    const finalized = prepared[dimContextFinalize]?.() ?? prepared
    const messages = [...finalized.messages, ...(memory?.messages ?? [])]
    const receipts = [...(finalized.receipts ?? []), ...(memory?.receipts ?? [])]
    const roots = [
      ...new Set(
        ownedPaths.flatMap((value) => {
          if (/[\\/]dimcode\.sqlite\.session-files[\\/][a-f0-9-]{36}$/.test(value))
            return [value.slice(0, Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\')))]
          const normalized = value.replaceAll('\\', '/')
          const marker = '/command-output/'
          const position = normalized.lastIndexOf(marker)
          return position >= 0 &&
            /^[a-f0-9-]{36}\//.test(normalized.slice(position + marker.length))
            ? [value.slice(0, position + marker.length - 1)]
            : []
        })
      )
    ]
    return {
      branchId,
      ...(settings && { autoCompactionTriggerPercent: settings.autoCompactionTriggerPercent }),
      ...(receipts.length ? { receipts } : {}),
      messages: roots.length
        ? [
            ...messages,
            {
              role: 'user' as const,
              content: `Native session-owned file roots: ${JSON.stringify(roots)}. Resolve archived paths under the current root using the original file-ID/name or command-session-ID/output-name suffix.`
            }
          ]
        : messages
    }
  }
}
