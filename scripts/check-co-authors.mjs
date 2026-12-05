import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

const [mode, first, last] = process.argv.slice(2)
let trailers
if (mode === '--edit' && first && !last) {
  trailers = execFileSync('git', ['interpret-trailers', '--parse'], {
    input: readFileSync(first),
    encoding: 'utf8'
  })
} else if (mode === '--range' && first && last) {
  trailers = execFileSync(
    'git',
    [
      'log',
      '--format=%(trailers:key=Co-authored-by,unfold)',
      '--end-of-options',
      `${first}..${last}`,
      '--'
    ],
    { encoding: 'utf8' }
  )
} else {
  throw new Error('Expected --edit <message-file> or --range <base> <head>')
}

const agentNames = [
  /^claude(?: code| (?:opus|sonnet|haiku)(?: [\d.]+)?)?$/i,
  /^(?:(?:openai )?codex|chatgpt|(?:github )?copilot(?:\[bot\])?|cursor(?: agent)?)$/i,
  /^(?:gemini(?: cli)?|devin(?: ai)?|aider)$/i
]
const agentEmails = [
  /^(?:noreply@anthropic\.com|(?:codex|noreply)@openai\.com|cursoragent@cursor\.com)$/i,
  /^(?:\d+\+)?(?:copilot(?:-swe-agent)?|claude|cursoragent|gemini-code-assist|devin-ai-integration)\[bot\]@users\.noreply\.github\.com$/i
]

for (const line of trailers.split('\n')) {
  const match = /^Co-authored-by:\s*([^<>]*?)(?:\s*<([^<>]+)>)?\s*$/i.exec(line)
  if (!match) continue
  const [, name, email = ''] = match
  if (
    agentNames.some((pattern) => pattern.test(name)) ||
    agentEmails.some((pattern) => pattern.test(email))
  ) {
    console.error(`Remove the AI co-author trailer: ${line}`)
    process.exitCode = 1
  }
}
