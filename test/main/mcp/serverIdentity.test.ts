import { describe, expect, it } from 'vitest'
import { normalizeMcpServerIdentity, sanitizeMcpAuthorizationConfig } from '@/mcp/serverIdentity'

describe('MCP server identity', () => {
  it('canonicalizes authorization binding material without retaining dead fields', () => {
    expect(
      sanitizeMcpAuthorizationConfig({
        mode: 'private_key_jwt',
        protectedResourceUrl: 'https://mcp.example.com',
        authorizationServerIssuer: 'https://auth.example.com',
        clientId: ' client ',
        scopes: ['write', 'read', 'write'],
        keyAlgorithm: 'RS256'
      })
    ).toEqual({
      mode: 'private_key_jwt',
      protectedResourceUrl: 'https://mcp.example.com/',
      authorizationServerIssuer: 'https://auth.example.com/',
      clientMetadataUrl: undefined,
      clientId: 'client',
      scopes: ['read', 'write'],
      identityProfileId: undefined,
      keyAlgorithm: 'RS256'
    })
  })

  it('repairs invalid persisted identities and ignores malformed scope entries', () => {
    const identity = normalizeMcpServerIdentity({
      type: 'http',
      baseUrl: 'https://mcp.example.com/mcp',
      serverId: 'legacy-name',
      authorization: {
        mode: 'interactive',
        scopes: ['read', 42, null] as unknown as string[]
      }
    })

    expect(identity.serverId).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
    )
    expect(
      sanitizeMcpAuthorizationConfig({
        mode: 'interactive',
        scopes: ['read', 42, null] as unknown as string[]
      })
    ).toMatchObject({ scopes: ['read'] })
  })
})
