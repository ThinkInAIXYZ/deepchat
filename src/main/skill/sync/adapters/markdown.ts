export function nameFromMarkdownPath(filePath: string): string {
  const filename = filePath.split('/').pop() || ''
  return filename.replace('.md', '')
}

export function titleToName(title: string): string {
  return title
    .toLowerCase()
    .replace(/[^a-z0-9\s-]/g, '')
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-|-$/g, '')
}

export function nameToTitle(name: string): string {
  return name
    .split('-')
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1))
    .join(' ')
}

export function formatWorkflowSteps(instructions: string): string {
  const patterns = [/^## Steps/m, /^### \d+\./m, /^### Step \d+/im]
  if (patterns.some((pattern) => pattern.test(instructions))) return instructions
  return `## Steps\n\n### 1. Execute\n\n${instructions}`
}
