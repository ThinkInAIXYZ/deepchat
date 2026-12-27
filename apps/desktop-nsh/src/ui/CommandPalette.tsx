import { Text, token, View } from 'nsh'
import {
  Button as BaseButton,
  Command as BaseCommand,
  Dialog as BaseDialog,
  type CommandItem
} from 'nsh/base'
import { nativeMaterialEnabled, nativePopoverGlassStyle, nativePopoverMacos } from '../stores/app'
import { Icon } from './Icon'
import { Spinner } from './Spinner'
import { tr } from './i18n'

export type { CommandItem }

export interface CommandPaletteProps {
  open: boolean
  items: CommandItem[]
  query?: string
  filterable?: boolean
  loading?: boolean
  placeholder?: string
  testID?: string
  onQueryChange?: (query: string) => void
  onSelect: (id: string) => void
  onClose: () => void
}

export function CommandPalette(props: CommandPaletteProps) {
  return (
    <BaseDialog
      open={props.open}
      animation="fade"
      accessibilityLabel={tr('chat.spotlight.placeholder')}
      closeOnEscape
      closeOnBackdropPress
      backdropClass="bg-black/25"
      backdropTestID={props.testID ? `${props.testID}-backdrop` : undefined}
      class={
        nativeMaterialEnabled()
          ? 'rounded-2xl overflow-hidden shadow-lg'
          : 'rounded-xl border border-border bg-popover overflow-hidden shadow-lg'
      }
      style={{
        width: 640,
        maxWidth: '92%',
        alignSelf: 'center',
        marginTop: 88,
        borderCurve: 'continuous',
        ...(nativeMaterialEnabled() ? { backgroundColor: 'transparent', borderRadius: 16 } : {})
      }}
      testID={props.testID}
      onOpenChange={(ev) => {
        if (!ev.open) props.onClose()
      }}
    >
      <View
        class={nativeMaterialEnabled() ? 'w-full overflow-hidden border' : 'w-full'}
        macos={nativePopoverMacos()}
        style={nativeMaterialEnabled() ? nativePopoverGlassStyle(16) : undefined}
      >
        <BaseCommand
          items={props.items}
          query={props.query}
          filterable={props.filterable}
          loading={props.loading}
          placeholder={props.placeholder ?? tr('chat.spotlight.placeholder')}
          autoFocus
          searchBarClass="h-11 px-3.5 border-b border-border flex-row items-center gap-2.5"
          searchPrefix={<Icon name="search" size={16} color={token('muted-foreground')} />}
          searchSuffix={
            <View class="flex-row items-center gap-1.5">
              <If when={Boolean(props.loading)}>
                <Spinner size={14} color={token('muted-foreground')} />
              </If>
              <BaseButton
                accessibilityLabel={tr('common.close')}
                onPress={props.onClose}
                class="h-7 w-7 rounded-md items-center justify-center hover:bg-accent"
              >
                <Icon name="x" size={15} color={token('muted-foreground')} />
              </BaseButton>
            </View>
          }
          searchClass="flex-1 text-sm text-popover-foreground"
          listClass="p-2"
          listStyle={{ maxHeight: 380 }}
          itemClass="px-3 py-2 rounded-md text-sm text-popover-foreground hover:bg-accent focus:bg-accent"
          groupClass="px-3 pt-2 pb-1 text-xs font-medium text-muted-foreground"
          empty={
            <View class="py-10 px-6 items-center gap-1.5">
              <Icon name="search" size={20} color={token('muted-foreground')} />
              <Text class="text-sm font-medium text-muted-foreground">
                {tr('chat.spotlight.emptyTitle')}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {tr('chat.spotlight.emptyDescription')}
              </Text>
            </View>
          }
          onQueryChange={(e) => props.onQueryChange?.(e.query)}
          onSelect={(e) => {
            props.onSelect(e.id)
            props.onClose()
          }}
          onCancel={props.onClose}
        />
        <View
          class={
            nativeMaterialEnabled()
              ? 'border-t border-border/60 px-4 py-2'
              : 'border-t border-border px-4 py-2 bg-popover'
          }
        >
          <Text class="text-xs text-muted-foreground">{tr('chat.spotlight.hints')}</Text>
        </View>
      </View>
    </BaseDialog>
  )
}
