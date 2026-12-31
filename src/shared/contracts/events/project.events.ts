import { type Revision, defineEventContract, type } from '../common'

export const projectEnvironmentsChangedEvent = defineEventContract({
  name: 'project:environments-changed',
  payload: type<{
    action: 'reorder' | 'archive' | 'restore' | 'remove' | 'select'
    path: string | null
    version: Revision
  }>()
})
