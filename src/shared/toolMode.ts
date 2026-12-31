export type ToolMode = 'agent' | 'code' | 'minimal'
export type ToolModeOverride = ToolMode | null
export const AVAILABLE_TOOL_MODES: readonly ToolMode[] = ['agent', 'code', 'minimal']
export type ToolModeResolutionSource = 'session' | 'model-catalog' | 'fallback'

export interface ResolvedToolMode {
  mode: ToolMode
  source: ToolModeResolutionSource
}

export function isToolMode(value: unknown): value is ToolMode {
  return value === 'agent' || value === 'code' || value === 'minimal'
}

export function normalizeToolModeOverride(value: unknown): ToolModeOverride {
  if (value === null || value === undefined || value === '') {
    return null
  }
  return isToolMode(value) ? value : null
}

export function resolveToolMode(
  override: ToolModeOverride,
  catalogDefault: ToolMode | undefined
): ResolvedToolMode {
  if (override !== null) {
    return { mode: override, source: 'session' }
  }
  if (catalogDefault) {
    return { mode: catalogDefault, source: 'model-catalog' }
  }
  return { mode: 'agent', source: 'fallback' }
}
