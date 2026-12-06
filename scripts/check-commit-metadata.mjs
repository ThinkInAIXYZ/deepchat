import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import commitlintConfig from '../commitlint.config.js'

const subjectLimit = commitlintConfig.rules['subject-max-length'][2]
const autosquashPrefix = /^(?:(?:amend|fixup|squash)!\s*)+/

const agentNames = [
  /^claude (?:code|(?:opus|sonnet|haiku)(?: [\d.]+)?)$/i,
  /^(?:(?:openai )?codex|chatgpt|(?:github )?copilot(?:\[bot\])?|cursor(?: agent)?)$/i,
  /^(?:gemini cli|devin ai|aider)$/i
]
const agentEmails = [
  /^(?:noreply@anthropic\.com|(?:codex|noreply)@openai\.com|cursoragent@cursor\.com)$/i,
  /^(?:\d+\+)?(?:copilot(?:-swe-agent)?|claude|cursoragent|gemini-code-assist|devin-ai-integration)\[bot\]@users\.noreply\.github\.com$/i
]

function checkSubject(lines) {
  const header = lines[0]
  if (!autosquashPrefix.test(header)) return

  let target = header
  if (header.startsWith('amend!')) {
    // Git puts the replacement message after the autosquash target paragraph.
    const separator = lines.findIndex((line) => !line.trim())
    if (separator >= 0) target = lines.slice(separator + 1).find((line) => line.trim()) ?? target
  }

  const subject = target.replace(autosquashPrefix, '').replace(/^\w+(?:\(.*\))?!?: /, '')
  if (subject.length > subjectLimit) {
    console.error(`Autosquash subject must be at most ${subjectLimit} characters`)
    process.exitCode = 1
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
  const subjectMessage = message.startsWith('amend!')
    ? execFileSync('git', ['stripspace', '--strip-comments'], { input: message, encoding: 'utf8' })
    : message
  checkSubject(subjectMessage.split(/\r?\n/))
  trailers.split('\n').forEach(checkTrailer)
} else if (mode === '--range' && first && last) {
  // %B preserves the first physical line and the replacement message of amend! commits.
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
  let message = []
  createInterface({ input: git.stdout, crlfDelay: Infinity }).on('line', (line) => {
    if (line.startsWith('\0S')) {
      message = [line.slice(2)]
    } else if (line.startsWith('\0T')) {
      if (message.length) checkSubject(message)
      message = []
      checkTrailer(line.slice(2))
    } else if (message[0]?.startsWith('amend!')) {
      message.push(line)
    }
  })
  const [code] = await once(git, 'close')
  if (code !== 0) process.exitCode = code ?? 1
} else {
  throw new Error('Expected --edit <message-file> or --range <base> <head>')
}
