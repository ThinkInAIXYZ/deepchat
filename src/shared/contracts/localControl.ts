import type { JsonValue, TimestampMs } from './json'

export const LOCAL_CONTROL_PROTOCOL_VERSION = 1 as const
export const LOCAL_CONTROL_SURFACE_VERSION = 2 as const
export const LOCAL_CONTROL_PUBLIC_ROUTE_SURFACE_VERSION = LOCAL_CONTROL_SURFACE_VERSION
export const LOCAL_CONTROL_PROGRAMMATIC_ROUTE_SURFACE_VERSION = 3 as const
export const LOCAL_CONTROL_ROUTE_SURFACE_VERSIONS = [
  LOCAL_CONTROL_PUBLIC_ROUTE_SURFACE_VERSION,
  LOCAL_CONTROL_PROGRAMMATIC_ROUTE_SURFACE_VERSION
] as const
export const LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS = 30 * 60_000
export const LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES = 16 * 1024 * 1024
export const LOCAL_CONTROL_MAX_STREAM_RECORD_BYTES = 20 * 1024 * 1024
export const LOCAL_CONTROL_DESCRIPTOR_FILENAME = 'local-control.json'
export const LOCAL_CONTROL_RPC_PATH = '/v1/rpc'
export const LOCAL_CONTROL_STREAM_PATH = '/v1/stream'
export const LOCAL_CONTROL_UPLOAD_PATH = '/v1/upload'
export const LOCAL_CONTROL_METHOD_HEADER = 'x-deepchat-method'
export const LOCAL_CONTROL_UPLOAD_REQUEST_HEADER = 'x-deepchat-upload-request'
export const LOCAL_CONTROL_MAX_UPLOAD_REQUEST_HEADER_BYTES = 4 * 1024
export const LOCAL_CONTROL_ARTIFACT_PATH_PREFIX = '/v1/artifacts/'
export const LOCAL_CONTROL_AGENT_TOKEN_ENV = 'DEEPCHAT_CLI_AGENT_TOKEN'

export const LOCAL_CONTROL_EFFECTS = [
  'read',
  'compute',
  'local-maintenance',
  'preference-write',
  'security-config',
  'execution-config',
  'supply-chain',
  'credential',
  'destructive'
] as const

export const LOCAL_CONTROL_SCOPES = [
  'system:read',
  'models:read',
  'models:invoke',
  'media:generate',
  'audio:transcribe',
  'ocr:read',
  'ocr:extract',
  'ocr:manage',
  'sessions:run',
  'runs:read',
  'runs:cancel',
  'artifacts:read',
  'artifacts:manage',
  'settings:read',
  'settings:write',
  'providers:read',
  'providers:write',
  'providers:credential',
  'skills:read',
  'skills:write',
  'mcp:read',
  'mcp:write'
] as const

export const LOCAL_CONTROL_ERROR_CODES = [
  'invalid_request',
  'unsupported_version',
  'authentication_failed',
  'permission_denied',
  'approval_denied',
  'approval_timeout',
  'not_found',
  'conflict',
  'rate_limited',
  'body_too_large',
  'result_too_large',
  'unavailable',
  'cancelled',
  'timeout',
  'internal_error'
] as const

export type LocalControlEffect = (typeof LOCAL_CONTROL_EFFECTS)[number]
export type LocalControlScope = (typeof LOCAL_CONTROL_SCOPES)[number]
export type LocalControlPrincipal = 'human' | 'agent'
export type LocalControlRouteSurfaceVersion = (typeof LOCAL_CONTROL_ROUTE_SURFACE_VERSIONS)[number]

export type LocalControlEndpoint = { kind: 'unix'; path: string } | { kind: 'pipe'; name: string }

export interface LocalControlDescriptor {
  protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
  surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
  appVersion: string
  endpoint: LocalControlEndpoint
  pid: number
  token: string
  startedAt: TimestampMs
}

export interface LocalControlRpcRequest {
  protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
  surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
  id: string
  method: string
  params: JsonValue
}

export interface LocalControlUploadBinding {
  size: number
  sha256: string
}

export interface LocalControlUploadRequest extends LocalControlRpcRequest {
  upload: LocalControlUploadBinding
}

export type LocalControlErrorCode = (typeof LOCAL_CONTROL_ERROR_CODES)[number]

export interface LocalControlError {
  code: LocalControlErrorCode
  message: string
  retriable: boolean
  details?: Record<string, JsonValue>
}

export type LocalControlRpcResponse =
  | {
      protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
      surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
      id: string
      ok: true
      result: JsonValue
    }
  | {
      protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
      surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
      id: string
      ok: false
      error: LocalControlError
    }

export interface LocalControlEventEnvelope {
  protocolVersion: typeof LOCAL_CONTROL_PROTOCOL_VERSION
  surfaceVersion: typeof LOCAL_CONTROL_SURFACE_VERSION
  sequence: number
  timestamp: TimestampMs
  requestId?: string
  runId?: string
  cursor?: string
  event: string
  data: JsonValue
}

export type LocalControlStreamRecord = LocalControlEventEnvelope | LocalControlRpcResponse

export function createLocalControlSuccess(id: string, result: JsonValue): LocalControlRpcResponse {
  return {
    protocolVersion: LOCAL_CONTROL_PROTOCOL_VERSION,
    surfaceVersion: LOCAL_CONTROL_SURFACE_VERSION,
    id,
    ok: true,
    result
  }
}

export function createLocalControlFailure(
  id: string,
  error: LocalControlError
): LocalControlRpcResponse {
  return {
    protocolVersion: LOCAL_CONTROL_PROTOCOL_VERSION,
    surfaceVersion: LOCAL_CONTROL_SURFACE_VERSION,
    id,
    ok: false,
    error
  }
}
