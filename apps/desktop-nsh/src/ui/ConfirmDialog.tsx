import { Text } from 'nsh'
import { Button } from './Button'
import { Dialog } from './Dialog'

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
      testID={props.testID}
      onClose={props.onCancel}
      footer={
        <>
          <Button
            variant="outline"
            label={props.cancelLabel ?? 'Cancel'}
            onPress={props.onCancel}
          />
          <Button
            variant={props.destructive ? 'destructive' : 'primary'}
            label={props.confirmLabel ?? 'Confirm'}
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
