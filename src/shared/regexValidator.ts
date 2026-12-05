import { Minimatch } from 'minimatch'
import safeRegex from 'safe-regex2'

const DEFAULT_MAX_PATTERN_LENGTH = 1000

export function validateRegexPattern(
  pattern: string,
  maxLength: number = DEFAULT_MAX_PATTERN_LENGTH
): void {
  if (pattern.length > maxLength) {
    throw new Error(
      `Regular expression pattern exceeds maximum length of ${maxLength} characters. Pattern length: ${pattern.length}`
    )
  }

  if (!safeRegex(pattern)) {
    throw new Error(
      `Regular expression pattern is potentially unsafe and may cause ReDoS (Regular Expression Denial of Service). Please use a simpler, safer pattern.`
    )
  }
}

export function validateGlobPattern(
  pattern: string,
  maxLength: number = DEFAULT_MAX_PATTERN_LENGTH
): void {
  if (pattern.length > maxLength) {
    throw new Error(
      `Glob pattern exceeds maximum length of ${maxLength} characters. Pattern length: ${pattern.length}`
    )
  }

  try {
    new Minimatch(pattern)
  } catch (error) {
    throw new Error(`Invalid glob pattern: ${pattern}. Error: ${error}`)
  }
}

export function isSafeRegexPattern(
  pattern: string,
  maxLength: number = DEFAULT_MAX_PATTERN_LENGTH
): boolean {
  if (pattern.length > maxLength) {
    return false
  }

  return safeRegex(pattern)
}
