import { describe, expect, it } from 'vitest'
import {
  findForbiddenAlertDialogClickModifiers,
  findNonSynchronousAlertDialogClickHandlers
} from '../../../scripts/alert-dialog-contract-guard.mjs'

describe('alert dialog contract guard', () => {
  it('rejects lifecycle modifiers across multiline Action and Cancel tags', () => {
    expect(
      findForbiddenAlertDialogClickModifiers(`
        <AlertDialogAction
          :aria-label="value > 0 ? 'positive' : 'empty'"
          @click.prevent.once="confirm"
        >
          Confirm
        </AlertDialogAction>
        <AlertDialogCancel v-on:click.stop.prevent="cancel">
          Cancel
        </AlertDialogCancel>
      `)
    ).toEqual([
      {
        component: 'AlertDialogAction',
        modifier: 'prevent',
        line: 4
      },
      {
        component: 'AlertDialogCancel',
        modifier: 'stop',
        line: 8
      },
      {
        component: 'AlertDialogCancel',
        modifier: 'prevent',
        line: 8
      }
    ])
  })

})

describe('alert dialog synchronous-handler guard', () => {
  it('rejects direct, bound, and inline async handlers', () => {
    expect(
      findNonSynchronousAlertDialogClickHandlers(`
        <template>
          <AlertDialogAction @click="confirm(item.id)">Confirm</AlertDialogAction>
          <AlertDialogCancel :onClick="cancel">Cancel</AlertDialogCancel>
          <AlertDialogAction @click="async () => submit()">Submit</AlertDialogAction>
        </template>
        <script setup lang="ts">
        async function confirm(): Promise<void> {}
        const cancel = async () => undefined
        </script>
      `)
    ).toEqual([
      {
        component: 'AlertDialogAction',
        reason: 'async-handler',
        handler: 'confirm',
        line: 3
      },
      {
        component: 'AlertDialogCancel',
        reason: 'async-handler',
        handler: 'cancel',
        line: 4
      },
      {
        component: 'AlertDialogAction',
        reason: 'async-handler',
        handler: '<inline>',
        line: 5
      }
    ])
  })

  it('rejects async methods and dynamic click expressions in render-function props', () => {
    expect(
      findNonSynchronousAlertDialogClickHandlers(`
        <script setup lang="ts">
        import { h } from 'vue'
        const asyncMethod = () => h(AlertDialogAction, { async onClick() {} })
        const dynamicHandler = () => h(AlertDialogCancel, { onClick: resolveHandler() })
        </script>
      `)
    ).toEqual([
      {
        component: 'AlertDialogAction',
        reason: 'async-handler',
        handler: '<inline>',
        line: 4
      },
      {
        component: 'AlertDialogCancel',
        reason: 'dynamic-render-handler',
        line: 5
      }
    ])
  })
})
