export const isNativeSchedulerSubmission = (value: unknown): value is string =>
  typeof value === 'string' && (value.startsWith('wakeup:') || value.startsWith('scheduler:'))

export const isNativeSchedulerBlocks = (blocks: unknown): boolean =>
  Array.isArray(blocks) &&
  blocks.some(
    (block) =>
      !!block &&
      typeof block === 'object' &&
      !Array.isArray(block) &&
      typeof (block as { text?: unknown }).text === 'string' &&
      /^<dim-scheduler(?:>|\s)/.test((block as { text: string }).text)
  )
