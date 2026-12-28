export const AUTO_COMPACTION_TRIGGER_THRESHOLD_DEFAULT = 80
export const AUTO_COMPACTION_TRIGGER_THRESHOLD_MIN = 5
export const AUTO_COMPACTION_TRIGGER_THRESHOLD_MAX = 95

/**
 * Resolves a stored trigger threshold to the value the runtime uses. A legal percentage is
 * preserved exactly; missing, malformed and out-of-range legacy values use the system default.
 * 80 means the native default and is never applied as a percentage.
 */
export const resolveAutoCompactionTriggerPercent = (value: unknown): number => {
  if (
    typeof value !== 'number' ||
    !Number.isFinite(value) ||
    value < AUTO_COMPACTION_TRIGGER_THRESHOLD_MIN ||
    value > AUTO_COMPACTION_TRIGGER_THRESHOLD_MAX
  ) {
    return AUTO_COMPACTION_TRIGGER_THRESHOLD_DEFAULT
  }
  return value
}
