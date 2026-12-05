type FrontmatterFormat = 'skill-md' | 'copilot' | 'kiro'

export function formatYamlValue(value: string, format?: FrontmatterFormat): string {
  if (
    value.includes(':') ||
    value.includes('#') ||
    value.includes("'") ||
    value.includes('"') ||
    value.includes('\n') ||
    value.startsWith(' ') ||
    value.endsWith(' ') ||
    (format === 'skill-md' &&
      (value.startsWith('-') ||
        value.startsWith('[') ||
        value.startsWith('{') ||
        /^[0-9]/.test(value) ||
        ['true', 'false', 'null', 'yes', 'no'].includes(value.toLowerCase())))
  ) {
    return `"${value.replace(/\\/g, '\\\\').replace(/"/g, '\\"').replace(/\n/g, '\\n')}"`
  }
  return value
}

export function serializeFrontmatter(
  data: Record<string, unknown>,
  format: FrontmatterFormat
): string {
  const lines: string[] = []
  for (const [key, value] of Object.entries(data)) {
    if (value === undefined || value === null) continue

    if (Array.isArray(value)) {
      if (!value.length && format !== 'copilot') continue
      if (format === 'skill-md') {
        lines.push(`${key}:`)
        for (const item of value) {
          lines.push(`  - ${formatYamlValue(String(item), format)}`)
        }
      } else {
        const quote = format === 'kiro' ? '"' : "'"
        const items = value.map((item) => `${quote}${item}${quote}`).join(', ')
        lines.push(`${key}: [${items}]`)
      }
    } else {
      lines.push(`${key}: ${typeof value === 'string' ? formatYamlValue(value, format) : value}`)
    }
  }
  return `---\n${lines.join('\n')}\n---\n\n`
}
