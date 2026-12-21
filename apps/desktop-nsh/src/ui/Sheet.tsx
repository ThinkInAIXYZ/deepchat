import { Text, View, type JSX, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton, Sheet as BaseSheet } from 'nsh/base'
import { Icon } from './Icon'

export interface SheetProps {
  open: boolean
  title?: string
  side?: 'left' | 'right' | 'top' | 'bottom'
  width?: number
  footer?: JSX.Element
  onClose?: () => void
  style?: StyleProp<ViewStyle>
  children?: JSX.Element | JSX.Element[]
}

export function Sheet(props: SheetProps) {
  return (
    <BaseSheet
      open={props.open}
      side={props.side ?? 'right'}
      accessibilityLabel={props.title}
      popupClass="bg-card border-l border-border"
      popupStyle={[{ width: props.width ?? 420 }, props.style]}
      backdropClass="bg-black/40"
      footer={props.footer}
      onOpenChange={(e) => {
        if (!e.open) {
          props.onClose?.()
        }
      }}
    >
      <View class="flex-1 p-4 gap-3">
        <If when={() => Boolean(props.title)}>
          <View class="flex-row items-center justify-between pb-2 border-b border-border">
            <Text class="text-base font-semibold text-card-foreground">{props.title}</Text>
            <If when={() => Boolean(props.onClose)}>
              <BaseButton
                accessibilityLabel="Close panel"
                onPress={() => props.onClose?.()}
                class="p-1 rounded hover:bg-accent"
              >
                <Icon name="x" size={16} />
              </BaseButton>
            </If>
          </View>
        </If>
        <View class="flex-1">{props.children}</View>
      </View>
    </BaseSheet>
  )
}
