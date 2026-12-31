import { Text } from 'nsh'
import { Button } from './Button'
import { Dialog } from './Dialog'
import { tr } from './i18n'

export interface ConfirmDialogProps {
  open: boolean
  title: string
  description: string
  confirmLabel?: string
  cancelLabel?: string
  destructive?: boolean
  loading?: boolean
  testID?: string
  onConfirm: () => void
  onCancel: () => void
}

export function ConfirmDialog(props: ConfirmDialogProps) {
  return (
    <Dialog
      open={props.open}
      title={props.title}
      role="alertdialog"
      width={420}
      testID={props.testID}
      onClose={props.onCancel}
      footer={
        <>
          <Button
            variant="outline"
            label={props.cancelLabel ?? tr('common.cancel')}
            onPress={props.onCancel}
          />
          <Button
            variant={props.destructive ? 'destructive' : 'primary'}
            label={props.confirmLabel ?? tr('common.confirm')}
            loading={props.loading}
            onPress={props.onConfirm}
          />
        </>
      }
    >
      <Text class="text-sm text-muted-foreground">{props.description}</Text>
    </Dialog>
  )
}
