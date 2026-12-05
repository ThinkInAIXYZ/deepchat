import type { IFormatAdapter } from '@shared/types/skillSync'
import { ClaudeCodeAdapter } from './claudeCodeAdapter'
import { CodexAdapter } from './codexAdapter'
import { CursorAdapter } from './cursorAdapter'
import { WindsurfAdapter } from './windsurfAdapter'
import { CopilotAdapter } from './copilotAdapter'
import { KiroAdapter } from './kiroAdapter'
import { AntigravityAdapter } from './antigravityAdapter'
import { OpenCodeAdapter } from './openCodeAdapter'
import { GooseAdapter } from './gooseAdapter'
import { KiloCodeAdapter } from './kiloCodeAdapter'
import { CopilotUserAdapter } from './copilotUserAdapter'
import { AgentsAdapter } from './agentsAdapter'

const adapters: Map<string, IFormatAdapter> = new Map()

function registerBuiltinAdapters(): void {
  const builtinAdapters: IFormatAdapter[] = [
    new ClaudeCodeAdapter(),
    new CodexAdapter(),
    new CursorAdapter(),
    new WindsurfAdapter(),
    new CopilotAdapter(),
    new KiroAdapter(),
    new AntigravityAdapter(),
    new OpenCodeAdapter(),
    new GooseAdapter(),
    new KiloCodeAdapter(),
    new CopilotUserAdapter(),
    new AgentsAdapter()
  ]

  for (const adapter of builtinAdapters) {
    adapters.set(adapter.id, adapter)
  }
}

registerBuiltinAdapters()

export function getAdapter(id: string): IFormatAdapter | undefined {
  return adapters.get(id)
}

export function getAllAdapters(): IFormatAdapter[] {
  return Array.from(adapters.values())
}

export function registerAdapter(adapter: IFormatAdapter): void {
  adapters.set(adapter.id, adapter)
}

export function detectAdapter(content: string): IFormatAdapter | undefined {
  for (const adapter of adapters.values()) {
    if (adapter.detect(content)) {
      return adapter
    }
  }
  return undefined
}

export {
  ClaudeCodeAdapter,
  CodexAdapter,
  CursorAdapter,
  WindsurfAdapter,
  CopilotAdapter,
  KiroAdapter,
  AntigravityAdapter,
  OpenCodeAdapter,
  GooseAdapter,
  KiloCodeAdapter,
  CopilotUserAdapter,
  AgentsAdapter
}
