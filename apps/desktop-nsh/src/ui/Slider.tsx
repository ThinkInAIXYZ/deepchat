import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Slider as BaseSlider } from 'nsh/base'

export interface SliderProps {
  value: number
  min?: number
  max?: number
  step?: number
  disabled?: boolean
  label?: string
  showValue?: boolean
  formatValue?: (value: number) => string
  testID?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (value: number) => void
}

export function Slider(props: SliderProps) {
  return (
    <View class={`gap-1.5 ${props.class ?? ''}`} style={props.style}>
      <If when={Boolean(props.label || props.showValue)}>
        <View class="flex-row items-center justify-between">
          <Text class="text-xs font-medium text-foreground">{props.label ?? ''}</Text>
          <If when={Boolean(props.showValue)}>
            <Text class="text-xs text-muted-foreground">
              {props.formatValue ? props.formatValue(props.value) : String(props.value)}
            </Text>
          </If>
        </View>
      </If>
      <BaseSlider
        value={props.value}
        min={props.min ?? 0}
        max={props.max ?? 100}
        step={props.step ?? 1}
        disabled={props.disabled}
        accessibilityLabel={props.label}
        testID={props.testID}
        class="h-5 justify-center"
        trackClass="h-1.5 rounded-full bg-muted"
        rangeClass="h-1.5 rounded-full bg-primary"
        thumbClass="w-4 h-4 rounded-full bg-background border border-primary"
        onChange={(e) => {
          const v = Array.isArray(e.value) ? e.value[0] : e.value
          props.onChange?.(v)
        }}
      />
    </View>
  )
}
