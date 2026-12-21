import { Text, View, type JSX, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton, Dialog as BaseDialog } from 'nsh/base'
import { Icon } from './Icon'

export interface DialogProps {
  open: boolean
  title: string
  description?: string
  width?: number
  testID?: string
  closeOnEscape?: boolean
  closeOnBackdropPress?: boolean
  onClose?: () => void
  footer?: JSX.Element
  style?: StyleProp<ViewStyle>
  children?: JSX.Element | JSX.Element[]
}

export function Dialog(props: DialogProps) {
  return (
    <BaseDialog
      open={props.open}
      animation="fade"
      accessibilityLabel={props.title}
      accessibilityDescription={props.description}
      closeOnEscape={props.closeOnEscape ?? true}
      closeOnBackdropPress={props.closeOnBackdropPress ?? true}
      testID={props.testID}
      onClose={() => props.onClose?.()}
    >
      <View class="flex-1 items-center justify-center p-6">
        <View
          class="rounded-xl border border-border bg-card p-5 gap-4"
          style={[{ width: props.width ?? 460, maxWidth: '92%' }, props.style]}
        >
          <View class="flex-row items-start justify-between gap-3">
            <View class="flex-1 gap-1">
              <Text class="text-base font-semibold text-card-foreground">{props.title}</Text>
              <If when={() => Boolean(props.description)}>
                <Text class="text-xs text-muted-foreground">{props.description}</Text>
              </If>
            </View>
            <If when={() => Boolean(props.onClose)}>
              <BaseButton
                accessibilityLabel="Close dialog"
                onPress={() => props.onClose?.()}
                class="p-1 rounded hover:bg-accent"
              >
                <Icon name="x" size={16} />
              </BaseButton>
            </If>
          </View>
          <View class="gap-3">{props.children}</View>
          <If when={() => Boolean(props.footer)}>
            <View class="flex-row items-center justify-end gap-2 pt-2 border-t border-border">
              {props.footer}
            </View>
          </If>
        </View>
      </View>
    </BaseDialog>
  )
}
