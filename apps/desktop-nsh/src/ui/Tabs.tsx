import { Text, View, type StyleProp, type ViewStyle } from 'nsh'
import { Tab as BaseTab, Tabs as BaseTabs } from 'nsh/base'
import { Icon, type IconName } from './Icon'

export interface TabItem {
  id: string
  label: string
  icon?: IconName
  disabled?: boolean
}

export interface TabsProps {
  items: TabItem[]
  value: string
  orientation?: 'horizontal' | 'vertical'
  compact?: boolean | 'tight'
  hideIcons?: boolean
  testIdPrefix?: string
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (id: string) => void
}

export function Tabs(props: TabsProps) {
  const isTight = () => props.compact === 'tight'
  const isCompact = () => Boolean(props.compact)

  const containerClass = () => {
    const isVertical = props.orientation === 'vertical'
    const base = isTight()
      ? isVertical
        ? 'gap-0 p-0.5 rounded-lg bg-muted'
        : 'flex-row gap-0 p-0.5 rounded-lg bg-muted'
      : isCompact()
        ? isVertical
          ? 'gap-0.5 p-0.5 rounded-lg bg-muted'
          : 'flex-row gap-0.5 p-0.5 rounded-lg bg-muted'
        : isVertical
          ? 'gap-1 p-1 rounded-lg bg-muted'
          : 'flex-row gap-1 p-1 rounded-lg bg-muted'
    return props.class ? `${base} ${props.class}` : base
  }

  const tabClass = () =>
    isTight()
      ? 'px-1 py-1 rounded-md flex-row items-center gap-0.5 shrink-0 selected:bg-background hover:bg-accent/60'
      : isCompact()
        ? 'px-1.5 py-1 rounded-md flex-row items-center gap-1 shrink-0 selected:bg-background hover:bg-accent/60'
        : 'px-3 py-1.5 rounded-md flex-row items-center gap-1.5 selected:bg-background hover:bg-accent/60'

  const labelClass = (selected: boolean) => {
    const size = isTight() ? 'text-[11px]' : 'text-xs'
    return selected ? `${size} font-medium text-foreground` : `${size} text-muted-foreground`
  }

  return (
    <BaseTabs
      orientation={props.orientation ?? 'horizontal'}
      class={containerClass()}
      style={props.style}
    >
      <Each of={props.items}>
        {(item) => (
          <BaseTab
            testID={props.testIdPrefix ? `${props.testIdPrefix}-${item().id}` : undefined}
            selected={props.value === item().id}
            disabled={item().disabled}
            onPress={() => props.onChange?.(item().id)}
            class={tabClass()}
          >
            <View
              class={
                isTight()
                  ? 'flex-row items-center gap-0.5'
                  : isCompact()
                    ? 'flex-row items-center gap-1'
                    : 'flex-row items-center gap-1.5'
              }
            >
              <If when={!props.hideIcons && Boolean(item().icon)}>
                <Icon name={item().icon!} size={isCompact() ? 12 : 14} />
              </If>
              <Text class={labelClass(props.value === item().id)}>{item().label}</Text>
            </View>
          </BaseTab>
        )}
      </Each>
    </BaseTabs>
  )
}
