import { View } from 'nsh'
import { Command as BaseCommand, Dialog as BaseDialog, type CommandItem } from 'nsh/base'

export type { CommandItem }

export interface CommandPaletteProps {
  open: boolean
  items: CommandItem[]
  placeholder?: string
  testID?: string
  onSelect: (id: string) => void
  onClose: () => void
}

export function CommandPalette(props: CommandPaletteProps) {
  return (
    <BaseDialog
      open={props.open}
      animation="fade"
      accessibilityLabel="Command palette"
      closeOnEscape
      closeOnBackdropPress
      testID={props.testID}
      onClose={props.onClose}
    >
      <View class="flex-1 items-center pt-20 px-4">
        <View class="w-[540px] max-w-full rounded-xl border border-border bg-popover overflow-hidden">
          <BaseCommand
            items={props.items}
            placeholder={props.placeholder ?? 'Type a command or search...'}
            autoFocus
            searchBarClass="px-3 py-2 border-b border-border"
            searchClass="text-sm text-popover-foreground"
            listClass="max-h-80 p-1"
            itemClass="px-3 py-2 rounded-md text-sm text-popover-foreground hover:bg-accent"
            groupClass="px-2 py-1 text-xs font-medium text-muted-foreground"
            onSelect={(e) => {
              props.onSelect(e.id)
              props.onClose()
            }}
            onCancel={props.onClose}
          />
        </View>
      </View>
    </BaseDialog>
  )
}
