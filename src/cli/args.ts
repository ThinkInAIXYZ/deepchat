import { ArtifactIdSchema } from '@shared/contracts/routes/artifacts.routes'
import {
  AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES,
  audioTranscribeArtifactRoute,
  audioTranscribeUploadRoute
} from '@shared/contracts/routes/audio.routes'
import {
  OCR_EXTRACTION_MAX_INPUT_BYTES,
  ocrExtractArtifactRoute,
  ocrExtractUploadRoute
} from '@shared/contracts/routes/ocr.routes'
import {
  skillsInstallPublicUrlRoute,
  skillsInstallUploadRoute
} from '@shared/contracts/routes/skills.routes'
import {
  RUN_MAX_MESSAGE_PAGE_SIZE,
  RunEventCursorSchema,
  RunIdSchema
} from '@shared/contracts/routes/runs.routes'
import { MessagePageCursorSchema } from '@shared/contracts/common'
import { PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS } from '@shared/contracts/routes/tools.routes'
import {
  cliCommandKey,
  getCliCommandDefinition,
  type CliRpcContract
} from '@shared/contracts/cliCommands'
import { JsonValueSchema, type JsonValue } from '@shared/contracts/json'
import { LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS } from '@shared/contracts/localControl'
import {
  ATTACHMENT_PDF_OCR_MAX_TOKENS,
  PDF_PAGE_COUNT_SANITY_LIMIT
} from '@shared/types/attachment'
import { SKILL_ARCHIVE_MAX_INPUT_BYTES } from '@shared/types/skill'
import path from 'node:path'
import { CliUsageError } from './errors'

export const CLI_OUTPUT_ENV = 'DEEPCHAT_CLI_OUTPUT'
export const CLI_TIMEOUT_ENV = 'DEEPCHAT_CLI_TIMEOUT_MS'
export const DEFAULT_CLI_TIMEOUT_MS = 30_000
export const MAX_CLI_TIMEOUT_MS = LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS
export const DEFAULT_COMPUTE_TIMEOUT_MS = MAX_CLI_TIMEOUT_MS
export const DEFAULT_MUTATION_TIMEOUT_MS = 10 * 60_000

export type CliOutputMode = 'text' | 'json' | 'jsonl'
export type { CliRpcContract } from '@shared/contracts/cliCommands'

export type CliCommandOperation = 'rpc' | 'stream' | 'upload' | 'download'

export type ParsedCliArguments = Readonly<{
  domain: string
  verb: string
  contract: CliRpcContract | null
  outputMode: CliOutputMode
  timeoutMs: number
  helpRequested: boolean
  operation: CliCommandOperation
  params: JsonValue
  inputPath?: string
  uploadMaxBytes?: number
  outputPath?: string
  overwrite: boolean
  readStdin: boolean
}>

function parseBoolean(value: string, source: string): boolean {
  if (value === 'true') return true
  if (value === 'false') return false
  throw new CliUsageError(`${source} must be true or false`)
}

function parseNumberInRange(
  value: string,
  source: string,
  minimum: number,
  maximum: number,
  integer = false
): number {
  const parsed = Number(value)
  if (
    !Number.isFinite(parsed) ||
    (integer && !Number.isSafeInteger(parsed)) ||
    parsed < minimum ||
    parsed > maximum
  ) {
    const qualifier = integer ? 'an integer' : 'a number'
    throw new CliUsageError(`${source} must be ${qualifier} between ${minimum} and ${maximum}`)
  }
  return parsed
}

type DomainOptionValue = JsonValue
type DomainValueParser = (value: string) => DomainOptionValue

const stringOption: DomainValueParser = (value) => value
const settingValueOption: DomainValueParser = (value) => {
  const candidate =
    value === 'true' ||
    value === 'false' ||
    value === 'null' ||
    /^-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/.test(value) ||
    value.startsWith('"')
      ? (() => {
          try {
            return JSON.parse(value) as unknown
          } catch {
            throw new CliUsageError('--value contains invalid JSON')
          }
        })()
      : value
  const parsed = JsonValueSchema.safeParse(candidate)
  if (!parsed.success) throw new CliUsageError('--value must be a JSON scalar')
  if (parsed.data !== null && typeof parsed.data === 'object') {
    throw new CliUsageError('--value must be a JSON scalar')
  }
  return parsed.data
}
const VALUE_DOMAIN_OPTIONS: Readonly<Record<string, DomainValueParser>> = {
  id: (value) => {
    const parsed = ArtifactIdSchema.safeParse(value)
    if (!parsed.success) throw new CliUsageError('--id is not a valid artifact identifier')
    return parsed.data
  },
  out: stringOption,
  file: stringOption,
  artifact: (value) => {
    const parsed = ArtifactIdSchema.safeParse(value)
    if (!parsed.success) throw new CliUsageError('--artifact is not a valid artifact identifier')
    return parsed.data
  },
  run: (value) => {
    const parsed = RunIdSchema.safeParse(value)
    if (!parsed.success) throw new CliUsageError('--run is not a valid run identifier')
    return parsed.data
  },
  cursor: (value) => {
    if (value.length > 4_096) throw new CliUsageError('--cursor exceeds its character limit')
    return value
  },
  mime: (value) => {
    const normalized = value.trim().toLowerCase()
    if (!normalized) throw new CliUsageError('--mime must not be empty')
    return normalized
  },
  provider: stringOption,
  model: stringOption,
  prompt: stringOption,
  text: stringOption,
  system: stringOption,
  title: stringOption,
  'project-dir': stringOption,
  skills: stringOption,
  'disable-tools': stringOption,
  'max-turns': (value) => parseNumberInRange(value, '--max-turns', 1, 100, true),
  limit: (value) => parseNumberInRange(value, '--limit', 1, RUN_MAX_MESSAGE_PAGE_SIZE, true),
  temperature: (value) => parseNumberInRange(value, '--temperature', 0, 2),
  'max-tokens': (value) => parseNumberInRange(value, '--max-tokens', 1, 1_000_000, true),
  size: stringOption,
  quality: stringOption,
  format: stringOption,
  compression: (value) => parseNumberInRange(value, '--compression', 0, 100, true),
  background: stringOption,
  moderation: stringOption,
  seconds: stringOption,
  ratio: stringOption,
  duration: (value) => parseNumberInRange(value, '--duration', -1, 3_600, true),
  resolution: stringOption,
  watermark: (value) => parseBoolean(value, '--watermark'),
  audio: (value) => parseBoolean(value, '--audio'),
  voice: stringOption,
  speed: (value) => parseNumberInRange(value, '--speed', 0.25, 4),
  instructions: stringOption,
  agent: stringOption,
  url: stringOption,
  name: stringOption,
  'api-type': stringOption,
  'base-url': stringOption,
  enabled: (value) => parseBoolean(value, '--enabled'),
  key: stringOption,
  keys: stringOption,
  value: settingValueOption,
  backend: stringOption,
  query: stringOption,
  target: stringOption,
  'page-count': (value) =>
    parseNumberInRange(value, '--page-count', 1, PDF_PAGE_COUNT_SANITY_LIMIT, true)
}

const FLAG_DOMAIN_OPTIONS = new Set(['overwrite', 'stdin', 'enabled-only'])
const MEDIA_OPTIONS = {
  'image generate': {
    size: 'size',
    quality: 'quality',
    format: 'outputFormat',
    compression: 'outputCompression',
    background: 'background',
    moderation: 'moderation'
  },
  'video generate': {
    seconds: 'seconds',
    size: 'size',
    ratio: 'ratio',
    duration: 'duration',
    resolution: 'resolution',
    watermark: 'watermark',
    audio: 'generateAudio'
  },
  'audio speak': {
    voice: 'voice',
    format: 'responseFormat',
    speed: 'speed',
    instructions: 'instructions'
  }
}

const PARAMETER_NAMES: Readonly<Record<string, string>> = {
  provider: 'providerId',
  model: 'modelId',
  agent: 'agentId',
  run: 'runId',
  artifact: 'artifactId',
  system: 'systemPrompt',
  'project-dir': 'projectDir',
  'api-type': 'apiType',
  'base-url': 'baseUrl',
  'max-turns': 'maxTurns',
  'max-tokens': 'maxTokens',
  'page-count': 'sourcePageCountHint'
}

type RpcInput = Readonly<{
  required: readonly string[]
  fields?: readonly string[]
  aliases?: Readonly<Record<string, string>>
  constants?: Readonly<Record<string, JsonValue>>
  stdin?: boolean
}>

const providerInput = { required: ['provider'] }
const modelInput = { required: ['provider', 'model'] }
const skillInput = { required: ['name'], fields: ['agent', 'name'] }
const serverInput = { required: ['name'], aliases: { name: 'serverName' } }
const enable = { enabled: true }
const disable = { enabled: false }
const RPC_INPUTS: Readonly<Record<string, RpcInput>> = {
  'provider test': { ...providerInput, fields: modelInput.required },
  'provider remove': providerInput,
  'provider set-credential': {
    ...providerInput,
    stdin: true,
    constants: { action: 'set', kind: 'api-key' }
  },
  'provider clear-credential': {
    ...providerInput,
    constants: { action: 'clear', kind: 'api-key' }
  },
  'model list': providerInput,
  'model config-get': modelInput,
  'model config-set': { ...modelInput, stdin: true },
  'model config-reset': modelInput,
  'model enable': { ...modelInput, constants: enable },
  'model disable': { ...modelInput, constants: disable },
  'skill list': { required: [], fields: ['agent'] },
  'skill enable': { ...skillInput, constants: enable },
  'skill disable': { ...skillInput, constants: disable },
  'skill remove': skillInput,
  'mcp add': { ...serverInput, stdin: true },
  'mcp update': { ...serverInput, stdin: true },
  'mcp enable': { ...serverInput, constants: enable },
  'mcp disable': { ...serverInput, constants: disable },
  'mcp start': serverInput,
  'mcp stop': serverInput,
  'mcp remove': serverInput,
  'tool describe': { required: ['target'] }
}

const PROVIDER_UPDATE_FIELDS = ['name', 'api-type', 'base-url', 'enabled']
const COMMAND_DOMAIN_OPTIONS: Readonly<Record<string, readonly string[]>> = {
  'artifact describe': ['id'],
  'artifact get': ['id', 'out', 'overwrite'],
  'artifact delete': ['id'],
  'model invoke': ['provider', 'model', 'prompt', 'system', 'temperature', 'max-tokens', 'stdin'],
  'image generate': [
    'provider',
    'model',
    'prompt',
    'stdin',
    ...Object.keys(MEDIA_OPTIONS['image generate'])
  ],
  'video generate': [
    'provider',
    'model',
    'prompt',
    'stdin',
    ...Object.keys(MEDIA_OPTIONS['video generate'])
  ],
  'audio speak': [
    'provider',
    'model',
    'text',
    'stdin',
    ...Object.keys(MEDIA_OPTIONS['audio speak'])
  ],
  'audio transcribe': ['provider', 'model', 'file', 'artifact', 'mime'],
  'ocr extract': ['file', 'artifact', 'mime', 'backend', 'page-count', 'max-tokens'],
  'provider list': ['enabled-only'],
  'provider add': PROVIDER_UPDATE_FIELDS,
  'provider update': ['provider', ...PROVIDER_UPDATE_FIELDS],
  'settings get': ['keys'],
  'settings set': ['key', 'value'],
  'skill install': ['agent', 'file', 'url', 'overwrite'],
  'agent run': [
    'prompt',
    'stdin',
    'agent',
    'provider',
    'model',
    'system',
    'title',
    'project-dir',
    'skills',
    'disable-tools',
    'max-turns'
  ],
  'run get': ['run', 'cursor', 'limit'],
  'run watch': ['run', 'cursor', 'limit'],
  'run cancel': ['run'],
  'tool search': ['query', 'limit']
}

const AUDIO_MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  '.aac': 'audio/aac',
  '.amr': 'audio/amr',
  '.flac': 'audio/flac',
  '.m4a': 'audio/mp4',
  '.mp3': 'audio/mpeg',
  '.mp4': 'audio/mp4',
  '.ogg': 'audio/ogg',
  '.opus': 'audio/ogg',
  '.wav': 'audio/wav',
  '.webm': 'audio/webm'
}

const OCR_MIME_BY_EXTENSION: Readonly<Record<string, string>> = {
  '.bmp': 'image/bmp',
  '.gif': 'image/gif',
  '.jpeg': 'image/jpeg',
  '.jpg': 'image/jpeg',
  '.pdf': 'application/pdf',
  '.png': 'image/png',
  '.tif': 'image/tiff',
  '.tiff': 'image/tiff',
  '.webp': 'image/webp'
}

function resolveInputMimeType(
  filePath: string,
  explicitMimeType: string | undefined,
  mimeTypesByExtension: Readonly<Record<string, string>>
): string {
  if (explicitMimeType) return explicitMimeType
  const inferred = mimeTypesByExtension[path.extname(filePath).toLowerCase()]
  if (!inferred) {
    throw new CliUsageError('Cannot infer input MIME type; provide --mime <type>')
  }
  return inferred
}

function parseOutputMode(value: string | undefined): CliOutputMode {
  if (value === undefined || value.trim() === '') return 'text'
  const normalized = value.trim().toLowerCase()
  if (normalized === 'text' || normalized === 'json' || normalized === 'jsonl') return normalized
  throw new CliUsageError(`${CLI_OUTPUT_ENV} must be text, json, or jsonl`)
}

export function inferCliOutputMode(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env
): CliOutputMode {
  if (!argv[0] || !argv[1] || argv[0].startsWith('-') || argv[1].startsWith('-')) return 'text'
  const explicit = argv.slice(2).find((argument) => argument === '--json' || argument === '--jsonl')
  if (explicit) return explicit.slice(2) as CliOutputMode
  try {
    return parseOutputMode(env[CLI_OUTPUT_ENV])
  } catch {
    return 'text'
  }
}

function parseTimeout(value: string, source: string): number {
  if (!/^[1-9][0-9]*$/.test(value)) {
    throw new CliUsageError(`${source} must be a positive integer in milliseconds`)
  }
  const timeoutMs = Number(value)
  if (!Number.isSafeInteger(timeoutMs) || timeoutMs > MAX_CLI_TIMEOUT_MS) {
    throw new CliUsageError(`${source} must not exceed ${MAX_CLI_TIMEOUT_MS}`)
  }
  return timeoutMs
}

function parseIdentifierList(value: string, source: string): string[] {
  const items = value
    .split(',')
    .map((item) => item.trim())
    .filter(Boolean)
  if (items.length === 0) throw new CliUsageError(`${source} must contain at least one identifier`)
  if (items.length > 128) throw new CliUsageError(`${source} accepts at most 128 identifiers`)
  if (new Set(items).size !== items.length) {
    throw new CliUsageError(`${source} must not contain duplicate identifiers`)
  }
  return items
}

function parseMessagePageCursor(value: string): JsonValue {
  let candidate: unknown
  try {
    candidate = JSON.parse(value) as unknown
  } catch {
    throw new CliUsageError('--cursor must be a JSON message cursor')
  }
  const parsed = MessagePageCursorSchema.safeParse(candidate)
  if (!parsed.success) throw new CliUsageError('--cursor must be a JSON message cursor')
  return parsed.data
}

export function parseCliArguments(
  argv: readonly string[],
  env: NodeJS.ProcessEnv = process.env
): ParsedCliArguments {
  if (argv[0] === 'help') {
    if (argv.length !== 1) throw new CliUsageError('Expected: deepchat help')
    return {
      domain: 'help',
      verb: '',
      contract: null,
      outputMode: parseOutputMode(env[CLI_OUTPUT_ENV]),
      timeoutMs: DEFAULT_CLI_TIMEOUT_MS,
      helpRequested: true,
      operation: 'rpc',
      params: {},
      overwrite: false,
      readStdin: false
    }
  }

  const domain = argv[0]
  const verb = argv[1]
  if (!domain || !verb || domain.startsWith('-') || verb.startsWith('-')) {
    throw new CliUsageError('Expected: deepchat <domain> <verb> [options]')
  }

  const commandKey = cliCommandKey(domain, verb)
  const commandDefinition = getCliCommandDefinition(domain, verb)
  let contract = commandDefinition?.contract ?? null
  if (!contract) {
    throw new CliUsageError(`Unknown command: deepchat ${domain} ${verb}`)
  }

  let outputMode = parseOutputMode(env[CLI_OUTPUT_ENV])
  let explicitOutputMode: CliOutputMode | undefined
  let timeoutMs = env[CLI_TIMEOUT_ENV]
    ? parseTimeout(env[CLI_TIMEOUT_ENV], CLI_TIMEOUT_ENV)
    : commandDefinition?.timeoutClass === 'long-running'
      ? DEFAULT_COMPUTE_TIMEOUT_MS
      : commandDefinition?.timeoutClass === 'approved-mutation'
        ? DEFAULT_MUTATION_TIMEOUT_MS
        : DEFAULT_CLI_TIMEOUT_MS
  let timeoutSeen = false
  let helpRequested = false
  const domainValues = new Map<string, DomainOptionValue>()

  const readOptionValue = (
    argument: string,
    index: number
  ): { value: string; nextIndex: number } => {
    const equalsIndex = argument.indexOf('=')
    if (equalsIndex >= 0) {
      const value = argument.slice(equalsIndex + 1)
      if (!value) throw new CliUsageError(`Missing value for ${argument.slice(0, equalsIndex)}`)
      return { value, nextIndex: index }
    }
    const value = argv[index + 1]
    if (!value || value.startsWith('--')) {
      throw new CliUsageError(`Missing value for ${argument}`)
    }
    return { value, nextIndex: index + 1 }
  }

  for (let index = 2; index < argv.length; index += 1) {
    const argument = argv[index]
    if (argument === '--json' || argument === '--jsonl') {
      const nextMode = argument.slice(2) as CliOutputMode
      if (explicitOutputMode && explicitOutputMode !== nextMode) {
        throw new CliUsageError('--json and --jsonl are mutually exclusive')
      }
      explicitOutputMode = nextMode
      outputMode = nextMode
      continue
    }
    if (argument === '--help') {
      if (helpRequested) throw new CliUsageError('--help may be specified only once')
      helpRequested = true
      continue
    }
    if (argument === '--timeout') {
      if (timeoutSeen) throw new CliUsageError('--timeout may be specified only once')
      const value = argv[index + 1]
      if (!value || value.startsWith('--')) {
        throw new CliUsageError('Missing value for --timeout')
      }
      timeoutMs = parseTimeout(value, '--timeout')
      timeoutSeen = true
      index += 1
      continue
    }
    if (argument.startsWith('--timeout=')) {
      if (timeoutSeen) throw new CliUsageError('--timeout may be specified only once')
      timeoutMs = parseTimeout(argument.slice('--timeout='.length), '--timeout')
      timeoutSeen = true
      continue
    }
    if (argument.startsWith('--')) {
      const equalsIndex = argument.indexOf('=')
      const optionName = argument.slice(2, equalsIndex >= 0 ? equalsIndex : undefined)
      if (FLAG_DOMAIN_OPTIONS.has(optionName) && equalsIndex < 0) {
        if (domainValues.has(optionName)) {
          throw new CliUsageError(`--${optionName} may be specified only once`)
        }
        domainValues.set(optionName, true)
        continue
      }
      const parseValue = VALUE_DOMAIN_OPTIONS[optionName]
      if (parseValue) {
        if (domainValues.has(optionName)) {
          throw new CliUsageError(`--${optionName} may be specified only once`)
        }
        const parsedOption = readOptionValue(argument, index)
        domainValues.set(optionName, parseValue(parsedOption.value))
        index = parsedOption.nextIndex
        continue
      }
    }
    throw new CliUsageError(`Unknown option after ${domain} ${verb}: ${argument}`)
  }

  const getString = (name: string): string | undefined => {
    const value = domainValues.get(name)
    return typeof value === 'string' ? value : undefined
  }
  const inputPath = getString('file')
  const outputPath = getString('out')
  const overwrite = domainValues.has('overwrite')
  const readStdin =
    domainValues.has('stdin') || commandKey === 'tool call' || commandKey === 'tool batch'
  const requires = (valid: boolean, requirement: string): boolean => {
    if (!valid && !helpRequested)
      throw new CliUsageError(`deepchat ${commandKey} requires ${requirement}`)
    return valid
  }
  const requireAll = (...names: string[]) =>
    requires(
      names.every((name) => domainValues.has(name)),
      names.map((name) => `--${name}`).join(' and ')
    )
  const requireOne = (left: string, right: string) =>
    requires(
      domainValues.has(left) !== domainValues.has(right),
      `exactly one of --${left} or --${right}`
    )
  const project = (names: readonly string[], aliases = PARAMETER_NAMES) => {
    const selected: Record<string, JsonValue> = {}
    for (const name of names) {
      const value = domainValues.get(name)
      if (value !== undefined) selected[aliases[name] ?? name] = value
    }
    return selected
  }
  const fields = (...names: string[]) => project(names)

  if (domain === 'artifact') {
    requires(domainValues.has('id'), '--id <artifact-id>')
    if (verb === 'get') requires(!!outputPath, '--out <path>')
  } else if (domainValues.has('id') || outputPath !== undefined) {
    throw new CliUsageError(`Artifact options are not valid for deepchat ${commandKey}`)
  }
  if (overwrite && commandKey !== 'artifact get' && commandKey !== 'skill install') {
    throw new CliUsageError(`--overwrite is not valid for deepchat ${commandKey}`)
  }
  if (domain === 'artifact' && verb !== 'get' && (outputPath !== undefined || overwrite)) {
    throw new CliUsageError('--out and --overwrite are only valid for deepchat artifact get')
  }
  const rpcInput = RPC_INPUTS[commandKey]
  const allowed = rpcInput?.fields ?? rpcInput?.required ?? COMMAND_DOMAIN_OPTIONS[commandKey] ?? []
  for (const name of domainValues.keys()) {
    if (!allowed.includes(name) && !(name === 'stdin' && rpcInput?.stdin)) {
      throw new CliUsageError(`--${name} is not valid for deepchat ${commandKey}`)
    }
  }

  let operation: CliCommandOperation = 'rpc'
  let uploadMaxBytes: number | undefined
  let params: Record<string, JsonValue> = {}
  switch (commandKey) {
    case 'artifact get':
      operation = 'download'
      params = fields('id')
      break
    case 'artifact describe':
    case 'artifact delete':
      params = fields('id')
      break
    case 'provider list':
      params = { enabledOnly: domainValues.has('enabled-only') }
      break
    case 'provider add':
      if (
        requires(
          ['name', 'api-type', 'base-url'].every((key) => domainValues.has(key)),
          '--name, --api-type, and --base-url'
        )
      ) {
        params = project(PROVIDER_UPDATE_FIELDS)
      }
      break
    case 'provider update': {
      const updates = project(PROVIDER_UPDATE_FIELDS)
      requires(
        domainValues.has('provider') && Object.keys(updates).length > 0,
        '--provider and at least one update'
      )
      if (domainValues.has('provider')) params = { ...fields('provider'), updates }
      break
    }
    case 'settings get': {
      const keys = getString('keys')
        ?.split(',')
        .map((key) => key.trim())
        .filter(Boolean)
      if (keys) {
        if (!helpRequested && !keys.length)
          throw new CliUsageError('--keys must contain at least one setting key')
        params = { keys }
      }
      break
    }
    case 'settings set':
      if (requireAll('key', 'value')) params = { changes: [fields('key', 'value')] }
      break
    case 'skill install': {
      requireOne('file', 'url')
      if (inputPath) {
        contract = skillsInstallUploadRoute
        operation = 'upload'
        uploadMaxBytes = SKILL_ARCHIVE_MAX_INPUT_BYTES
        params = { ...fields('agent'), filename: path.basename(inputPath), overwrite }
      } else if (domainValues.has('url')) {
        contract = skillsInstallPublicUrlRoute
        params = { ...fields('agent', 'url'), overwrite }
      }
      break
    }
    case 'agent run':
      requireOne('prompt', 'stdin')
      params = fields('prompt', 'agent', 'title', 'project-dir', 'provider', 'model', 'system')
      for (const [name, key] of [
        ['skills', 'activeSkills'],
        ['disable-tools', 'disabledAgentTools']
      ]) {
        const value = getString(name)
        if (value) params[key] = parseIdentifierList(value, `--${name}`)
      }
      Object.assign(params, fields('max-turns'))
      break
    case 'run get':
    case 'run watch':
    case 'run cancel': {
      const watch = verb === 'watch'
      if (watch) operation = 'stream'
      const hasRun = requires(domainValues.has('run'), '--run <run-id>')
      const cursor = getString('cursor')
      params = fields('run')
      if (cursor) {
        if (watch) {
          const parsed = RunEventCursorSchema.safeParse(cursor)
          if (!parsed.success) throw new CliUsageError('--cursor is not a valid event cursor')
          params.cursor = parsed.data
        } else {
          params.cursor = parseMessagePageCursor(cursor)
        }
      }
      const limit = domainValues.get('limit')
      if (limit !== undefined) params[watch ? 'messageLimit' : 'limit'] = limit
      if (!hasRun) params = {}
      break
    }
    case 'tool search': {
      const hasQuery = requireAll('query')
      const limit = domainValues.get('limit')
      if (
        !helpRequested &&
        typeof limit === 'number' &&
        limit > PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS
      ) {
        throw new CliUsageError(
          `deepchat tool search --limit must not exceed ${PROGRAMMATIC_TOOL_SEARCH_MAX_RESULTS}`
        )
      }
      if (hasQuery) params = fields('query', 'limit')
      break
    }
    case 'model invoke':
    case 'image generate':
    case 'video generate':
    case 'audio speak': {
      operation = 'stream'
      const hasModel = requireAll('provider', 'model')
      const promptFlag = verb === 'speak' ? 'text' : 'prompt'
      requireOne(promptFlag, 'stdin')
      if (!hasModel) break
      if (commandKey === 'model invoke') {
        const system = getString('system')
        const prompt = getString('prompt')
        params = {
          ...fields('provider', 'model'),
          messages: [
            ...(system ? [{ role: 'system', content: system }] : []),
            ...(prompt ? [{ role: 'user', content: prompt }] : [])
          ],
          ...fields('temperature', 'max-tokens')
        }
      } else {
        params = fields('provider', 'model', promptFlag)
        const aliases = MEDIA_OPTIONS[commandKey]
        const options = project(Object.keys(aliases), aliases)
        if (Object.keys(options).length) params.options = options
      }
      break
    }
    case 'audio transcribe':
    case 'ocr extract': {
      const audio = domain === 'audio'
      const hasModel = !audio || requireAll('provider', 'model')
      requireOne('file', 'artifact')
      const mimeType = getString('mime')
      if (!helpRequested && mimeType && domainValues.has('artifact')) {
        throw new CliUsageError('--mime is only valid together with --file')
      }
      const backend = getString('backend')
      if (backend !== undefined && backend !== 'auto' && backend !== 'cpu') {
        throw new CliUsageError('--backend must be auto or cpu')
      }
      const maxTokens = domainValues.get('max-tokens')
      if (typeof maxTokens === 'number' && maxTokens > ATTACHMENT_PDF_OCR_MAX_TOKENS) {
        throw new CliUsageError(`--max-tokens must not exceed ${ATTACHMENT_PDF_OCR_MAX_TOKENS}`)
      }
      if (inputPath) {
        operation = 'upload'
        uploadMaxBytes = audio
          ? AUDIO_TRANSCRIPTION_MAX_INPUT_BYTES
          : OCR_EXTRACTION_MAX_INPUT_BYTES
      }
      if (!hasModel || (!inputPath && !domainValues.has('artifact'))) break
      params = audio ? fields('provider', 'model') : fields('backend', 'page-count')
      if (maxTokens !== undefined) params.generationTokenLimit = maxTokens
      if (inputPath) {
        contract = audio ? audioTranscribeUploadRoute : ocrExtractUploadRoute
        params.mimeType = resolveInputMimeType(
          inputPath,
          mimeType,
          audio ? AUDIO_MIME_BY_EXTENSION : OCR_MIME_BY_EXTENSION
        )
        if (audio) {
          params.filename = path.basename(inputPath)
        } else if (
          params.mimeType !== 'application/pdf' &&
          (domainValues.has('page-count') || maxTokens !== undefined)
        ) {
          throw new CliUsageError('--page-count and --max-tokens are only valid for PDF input')
        }
      } else {
        contract = audio ? audioTranscribeArtifactRoute : ocrExtractArtifactRoute
        Object.assign(params, fields('artifact'))
      }
      break
    }
    default:
      if (rpcInput) {
        if (requireAll(...rpcInput.required)) {
          params = { ...project(allowed, rpcInput.aliases), ...rpcInput.constants }
        }
        if (rpcInput.stdin) requireAll('stdin')
      }
  }

  return {
    domain,
    verb,
    contract,
    outputMode,
    timeoutMs,
    helpRequested,
    operation,
    params,
    ...(inputPath ? { inputPath } : {}),
    ...(uploadMaxBytes !== undefined ? { uploadMaxBytes } : {}),
    ...(outputPath ? { outputPath } : {}),
    overwrite,
    readStdin
  }
}

const DOMAIN_USAGE = new Map<string, string>([
  ['artifact', ' --id <artifact-id>'],
  ['model', ' --provider <id> --model <id>'],
  ['image', ' --provider <id> --model <id> (--prompt <text>|--stdin)'],
  ['video', ' --provider <id> --model <id> (--prompt <text>|--stdin)'],
  ['audio', ' --provider <id> --model <id> (--file <path>|--artifact <id>)'],
  ['provider', ' --provider <id>'],
  ['settings', ' --key <key> --value <json-scalar>'],
  ['skill', ' --name <name> [--agent <id>]'],
  ['mcp', ' --name <name>'],
  ['agent', ' (--prompt <text>|--stdin) [--agent <id>] [--provider <id>] [--model <id>]'],
  ['run', ' --run <run-id>'],
  ['tool', ' <request JSON on stdin>']
])

const COMMAND_USAGE: Readonly<Record<string, string>> = {
  'artifact get': ' --id <artifact-id> --out <path> [--overwrite]',
  'model invoke': ' --provider <id> --model <id> (--prompt <text>|--stdin)',
  'audio speak': ' --provider <id> --model <id> (--text <text>|--stdin)',
  'ocr extract': ' (--file <path>|--artifact <id>)',
  'provider list': ' [--enabled-only]',
  'provider test': ' --provider <id> [--model <id>]',
  'provider add': ' --name <name> --api-type <type> --base-url <url> [--enabled <bool>]',
  'provider update':
    ' --provider <id> [--name <name>] [--api-type <type>] [--base-url <url>] [--enabled <bool>]',
  'provider set-credential': ' --provider <id> --stdin',
  'model list': ' --provider <id>',
  'model config-set': ' --provider <id> --model <id> --stdin',
  'settings get': ' [--keys <key,key>]',
  'skill list': ' [--agent <id>]',
  'skill install': ' (--file <archive>|--url <https-url>) [--agent <id>] [--overwrite]',
  'mcp list': '',
  'mcp add': ' --name <name> --stdin',
  'mcp update': ' --name <name> --stdin',
  'run get': ' --run <run-id> [--cursor <json>] [--limit <n>]',
  'run watch': ' --run <run-id> [--cursor <event-cursor>] [--limit <n>]',
  'tool search': ' --query <text> [--limit <n>]',
  'tool describe': ' --target <name>'
}

const COMMAND_HELP_LINES: Readonly<Record<string, readonly string[]>> = {
  'model invoke': [
    '  --system <text>       Add a system message',
    '  --temperature <n>     Set sampling temperature (0..2)',
    '  --max-tokens <n>      Set the output-token limit'
  ],
  'image generate': [
    '  --size <value>       Set output dimensions',
    '  --quality <value>    Set low, medium, high, or auto quality',
    '  --format <value>     Set png, jpeg, or webp output',
    '  --compression <n>    Set jpeg/webp compression (0..100)',
    '  --background <value> Set auto or opaque background',
    '  --moderation <value> Set auto or low moderation'
  ],
  'video generate': [
    '  --seconds <value>    Set provider-specific clip seconds',
    '  --size <value>       Set provider-specific dimensions',
    '  --ratio <value>      Set aspect ratio',
    '  --duration <n>       Set duration (-1..3600)',
    '  --resolution <value> Set output resolution',
    '  --watermark <bool>   Enable or disable watermarking',
    '  --audio <bool>       Enable or disable generated audio'
  ],
  'audio speak': [
    '  --voice <value>      Select a voice',
    '  --format <value>     Set mp3, opus, aac, flac, wav, or pcm',
    '  --speed <n>          Set playback speed (0.25..4)',
    '  --instructions <text> Add provider-supported speech guidance'
  ],
  'audio transcribe': ['  --mime <type>        Override the MIME type inferred from --file'],
  'ocr extract': [
    '  --mime <type>        Override the MIME type inferred from --file',
    '  --backend <value>    Select auto or cpu',
    '  --page-count <n>     Provide a PDF page-count hint',
    '  --max-tokens <n>     Limit PDF OCR output tokens'
  ],
  'agent run': [
    '  --system <text>         Override the Agent system prompt',
    '  --title <text>          Set the durable session title',
    '  --project-dir <path>    Set the Agent working directory',
    '  --skills <id,id>        Activate selected Skills',
    '  --disable-tools <id,id> Disable selected Agent tools',
    '  --max-turns <n>         Limit provider rounds (1..100)'
  ],
  'run get': ['  --cursor <json>        Read the next older message page'],
  'run watch': ['  --cursor <value>       Resume after an event cursor']
}

export function formatCliHelp(command?: Pick<ParsedCliArguments, 'domain' | 'verb'>): string {
  if (command && command.domain !== 'help') {
    const commandKey = cliCommandKey(command.domain, command.verb)
    const commandOptions = COMMAND_USAGE[commandKey] ?? DOMAIN_USAGE.get(command.domain) ?? ''
    const optionLines = COMMAND_HELP_LINES[commandKey] ?? []
    return [
      `Usage: deepchat ${command.domain} ${command.verb}${commandOptions} [--json|--jsonl] [--timeout <ms>]`,
      '',
      'Global flags must follow the domain and verb.',
      ...(optionLines.length > 0 ? ['', 'Command options:', ...optionLines] : [])
    ].join('\n')
  }

  return [
    'Usage: deepchat <domain> <verb> [options]',
    '',
    'Commands:',
    '  system status        Show local control-plane status',
    '  system version       Show app and protocol versions',
    '  system capabilities  List the exposed CLI surface',
    '  system doctor        Run local transport diagnostics',
    '  artifact describe    Show owned artifact metadata',
    '  artifact get         Download an owned artifact',
    '  artifact delete      Delete an owned artifact',
    '  model invoke         Stream a raw text-model invocation',
    '  image generate       Generate image artifacts',
    '  video generate       Generate video artifacts',
    '  audio speak          Generate a speech artifact',
    '  audio transcribe     Transcribe an audio file or owned artifact',
    '  ocr status           Show offline OCR runtime and cache status',
    '  ocr extract          Extract text from an image or PDF',
    '  ocr clear-cache      Clear derived OCR cache entries',
    '  provider list        List redacted providers and models',
    '  provider test        Test a provider connection',
    '  provider add         Add a credential-free custom provider',
    '  provider update      Update allowlisted provider fields',
    '  provider set-credential  Read and store an API key from stdin',
    '  provider clear-credential  Clear a stored API key',
    '  provider remove      Remove a custom provider',
    '  model list           List runtime models for a provider',
    '  model enable         Enable one model',
    '  model disable        Disable one model',
    '  model config-get     Read effective model configuration',
    '  model config-set     Read full model configuration JSON from stdin',
    '  model config-reset   Reset user model configuration',
    '  settings get         Read allowlisted public settings',
    '  settings set         Update one allowlisted public setting',
    '  skill list           List redacted Skills for one Agent',
    '  skill install        Install a Skill from a ZIP file or HTTPS URL',
    '  skill enable         Enable one Skill',
    '  skill disable        Disable one Skill',
    '  skill remove         Remove one mutable Skill',
    '  mcp list             List redacted MCP server summaries',
    '  mcp add              Read a new MCP server configuration from stdin',
    '  mcp update           Read an MCP server update from stdin',
    '  mcp enable           Enable and start one MCP server',
    '  mcp disable          Disable and stop one MCP server',
    '  mcp start            Start one configured MCP server',
    '  mcp stop             Stop one configured MCP server',
    '  mcp remove           Remove one MCP server',
    '  agent run           Start a durable detached Agent run',
    '  run get             Read an owned run snapshot and messages',
    '  run watch           Stream targeted run events with a resume cursor',
    '  run cancel          Idempotently cancel an owned active run',
    '  help                 Show this help',
    '',
    'Options (after domain and verb):',
    '  --json               Emit one JSON result envelope',
    '  --jsonl              Emit JSONL records',
    '  --timeout <ms>       Set request timeout',
    '  --help               Show command usage and options',
    '',
    'Run deepchat <domain> <verb> --help for command-specific options.'
  ].join('\n')
}
