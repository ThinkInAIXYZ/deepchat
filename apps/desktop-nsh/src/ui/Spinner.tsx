import { cleanup, createMotion, token, View } from 'nsh'
import { Icon } from './Icon'

export interface SpinnerProps {
  size?: number
  color?: string
}

/**
 * Native UI-thread 60fps spinning indicator using NSH's `spin` motion preset
 * (respects system reduced-motion preferences automatically).
 */
export function Spinner(props: SpinnerProps = {}) {
  const size = () => props.size ?? 14
  const spin = createMotion({ enter: 'spin', duration: 900 })
  cleanup(() => spin.stop())
  return (
    <View
      style={[
        { width: size(), height: size(), alignItems: 'center', justifyContent: 'center' },
        spin.style
      ]}
    >
      <Icon name="loader-2" size={size()} color={props.color ?? token('muted-foreground')} />
    </View>
  )
}
