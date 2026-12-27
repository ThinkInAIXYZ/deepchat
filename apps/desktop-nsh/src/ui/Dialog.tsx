import { cleanup, effect, Text, View, type JSX, type StyleProp, type ViewStyle } from 'nsh'
import { Button as BaseButton, Dialog as BaseDialog } from 'nsh/base'
import { currentWindow } from 'nsh/desktop'
import { nativeMaterialEnabled, nativePopoverGlassStyle, nativePopoverMacos } from '../stores/app'
import { Icon } from './Icon'
import { tr } from './i18n'
import { setModalDialogToastHost, ToastViewport } from './Toast'

let nextDialogHostSeq = 1

export interface DialogProps {
  open: boolean
  title: string
  description?: string
  width?: number
  role?: 'dialog' | 'alertdialog'
  testID?: string
  closeOnEscape?: boolean
  closeOnBackdropPress?: boolean
  onClose?: () => void
  footer?: JSX.Element
  style?: StyleProp<ViewStyle>
  children?: JSX.Element | JSX.Element[]
}

export function Dialog(props: DialogProps) {
  let winId = 'main'
  try {
    winId = currentWindow()?.id?.trim() || 'main'
  } catch {
    winId = 'main'
  }

  const hostId = `dialog-host-${nextDialogHostSeq++}`
  let syncGen = 0

  const syncModalHost = (active: boolean) => {
    const gen = ++syncGen
    queueMicrotask(() => {
      if (gen !== syncGen) return
      setModalDialogToastHost(winId, active, hostId)
    })
  }

  effect(() => {
    if (!props.open) {
      syncModalHost(false)
      return
    }
    syncModalHost(true)
    return () => {
      syncModalHost(false)
    }
  })

  cleanup(() => {
    syncModalHost(false)
  })

  return (
    <BaseDialog
      open={props.open}
      animation="fade"
      role={props.role ?? 'dialog'}
      accessibilityLabel={props.title}
      accessibilityDescription={props.description}
      closeOnEscape={props.closeOnEscape ?? true}
      closeOnBackdropPress={props.closeOnBackdropPress ?? true}
      backdropClass="bg-black/40"
      backdropTestID={props.testID ? `${props.testID}-backdrop` : undefined}
      class={
        nativeMaterialEnabled()
          ? 'rounded-2xl overflow-hidden shadow-lg'
          : 'rounded-xl border border-border bg-card overflow-hidden shadow-lg'
      }
      style={[
        {
          width: props.width ?? 460,
          maxWidth: '92%',
          maxHeight: '88%',
          alignSelf: 'center',
          marginTop: 'auto',
          marginBottom: 'auto',
          borderCurve: 'continuous',
          ...(nativeMaterialEnabled() ? { backgroundColor: 'transparent', borderRadius: 16 } : {})
        },
        props.style
      ]}
      testID={props.testID}
      onOpenChange={(ev) => {
        if (!ev.open) props.onClose?.()
      }}
    >
      <View
        testID={props.testID ? `${props.testID}-card` : undefined}
        class={nativeMaterialEnabled() ? 'w-full p-5 gap-4 border' : 'w-full p-5 gap-4'}
        macos={nativePopoverMacos()}
        style={nativeMaterialEnabled() ? nativePopoverGlassStyle(16) : undefined}
      >
        <View class="flex-row items-start justify-between gap-3">
          <View class="flex-1 gap-1">
            <Text class="text-base font-semibold text-card-foreground">{props.title}</Text>
            <If when={Boolean(props.description)}>
              <Text class="text-xs text-muted-foreground">{props.description}</Text>
            </If>
          </View>
          <If when={Boolean(props.onClose)}>
            <BaseButton
              accessibilityLabel={tr('common.close')}
              onPress={() => props.onClose?.()}
              class="p-1 rounded hover:bg-accent"
            >
              <Icon name="x" size={16} />
            </BaseButton>
          </If>
        </View>
        <View class="gap-3">{props.children}</View>
        <If when={Boolean(props.footer)}>
          <View class="flex-row items-center justify-end gap-2 pt-2 border-t border-border">
            {props.footer}
          </View>
        </If>
      </View>
      <If when={props.open}>
        <ToastViewport windowId={winId} modalLayer modalHostId={hostId} />
      </If>
    </BaseDialog>
  )
}
