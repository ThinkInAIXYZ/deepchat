import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import commitlintConfig from '../commitlint.config.js'

const subjectLimit = commitlintConfig.rules['subject-max-length'][2]

const agentNames = [
  /^claude (?:code|(?:opus|sonnet|haiku)(?: [\d.]+)?)$/i,
  /^(?:(?:openai )?codex|chatgpt|(?:github )?copilot(?:\[bot\])?|cursor(?: agent)?)$/i,
  /^(?:gemini cli|devin ai|aider)$/i
]
const agentEmails = [
  /^(?:noreply@anthropic\.com|(?:codex|noreply)@openai\.com|cursoragent@cursor\.com)$/i,
  /^(?:\d+\+)?(?:copilot(?:-swe-agent)?|claude|cursoragent|gemini-code-assist|devin-ai-integration)\[bot\]@users\.noreply\.github\.com$/i
]

function checkSubject(header) {
  const target = header.replace(/^(?:(?:amend|fixup|squash)!\s*)+/, '')
  if (target !== header) {
    const subject = target.replace(/^\w+(?:\(.*\))?!?: /, '')
    if (subject.length > subjectLimit) {
      console.error(`Autosquash subject must be at most ${subjectLimit} characters`)
      process.exitCode = 1
    }
  }
}

function checkTrailer(line) {
  const match = /^Co-authored-by:\s*([^<>]*?)(?:\s*<([^<>]+)>)?\s*$/i.exec(line)
  if (!match) return
  const [, name, email = ''] = match
  if (
    agentNames.some((pattern) => pattern.test(name)) ||
    agentEmails.some((pattern) => pattern.test(email))
  ) {
    console.error(`Remove the AI co-author trailer: ${line}`)
    process.exitCode = 1
  }
}

const [mode, first, last] = process.argv.slice(2)
if (mode === '--edit' && first && !last) {
  const message = readFileSync(first, 'utf8')
  const trailers = execFileSync('git', ['interpret-trailers', '--parse'], {
    input: message,
    encoding: 'utf8'
  })
  checkSubject(message.split(/\r?\n/, 1)[0])
  trailers.split('\n').forEach(checkTrailer)
} else if (mode === '--range' && first && last) {
  // Mark only the first physical line and Git-parsed trailers. %s would fold body lines
  // into the subject when the author omitted the blank line after the header.
  const git = spawn(
    'git',
    [
      'log',
      '--format=%x00S%B%n%x00T%(trailers:key=Co-authored-by,unfold,separator=%x0a%x00T)',
      '--end-of-options',
      `${first}..${last}`,
      '--'
    ],
    { stdio: ['ignore', 'pipe', 'inherit'] }
  )
  createInterface({ input: git.stdout, crlfDelay: Infinity }).on('line', (line) => {
    if (line.startsWith('\0S')) checkSubject(line.slice(2))
    if (line.startsWith('\0T')) checkTrailer(line.slice(2))
  })
  const [code] = await once(git, 'close')
  if (code !== 0) process.exitCode = code ?? 1
} else {
  throw new Error('Expected --edit <message-file> or --range <base> <head>')
}
