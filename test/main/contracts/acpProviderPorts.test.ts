import { describe, expectTypeOf, it } from 'vitest'
import type {
  AcpAsLlmProviderPermissionPort,
  AcpAsLlmProviderSessionControlPort,
  AcpProviderAdminPort
} from '@/provider/ports'

describe('ACP provider ports', () => {
  it('keeps compatibility and admin capabilities on explicit ports', () => {
    expectTypeOf<AcpAsLlmProviderSessionControlPort>().toHaveProperty('setAcpWorkdir')
    expectTypeOf<AcpAsLlmProviderPermissionPort>().toHaveProperty('resolveAgentPermission')
    expectTypeOf<AcpProviderAdminPort>().toHaveProperty('runAcpDebugAction')
  })
})
