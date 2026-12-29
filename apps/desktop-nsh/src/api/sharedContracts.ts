import { hasDeepchatRouteContract } from '../../../../src/shared/contracts/routes'
import { configGetLanguageRoute } from '../../../../src/shared/contracts/routes/config.routes'

export function validateSampleSharedContract(): {
  routeName: string
  registered: boolean
} {
  return {
    routeName: configGetLanguageRoute.name,
    registered: hasDeepchatRouteContract(configGetLanguageRoute.name)
  }
}
