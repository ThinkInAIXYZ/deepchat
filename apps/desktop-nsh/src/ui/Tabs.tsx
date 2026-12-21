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
  class?: string
  style?: StyleProp<ViewStyle>
  onChange?: (id: string) => void
}

export function Tabs(props: TabsProps) {
  return (
    <BaseTabs
      orientation={props.orientation ?? 'horizontal'}
      class={`${
        props.orientation === 'vertical'
          ? 'gap-1 p-1 rounded-lg bg-muted'
          : 'flex-row gap-1 p-1 rounded-lg bg-muted'
      } ${props.class ?? ''}`}
      style={props.style}
    >
      <Each of={props.items}>
        {(item) => (
          <BaseTab
            selected={props.value === item().id}
            disabled={item().disabled}
            onPress={() => props.onChange?.(item().id)}
            class="px-3 py-1.5 rounded-md flex-row items-center gap-1.5 selected:bg-background hover:bg-accent/60"
          >
            <View class="flex-row items-center gap-1.5">
              <If when={() => Boolean(item().icon)}>
                <Icon name={item().icon!} size={14} />
              </If>
              <Text
                class={
                  props.value === item().id
                    ? 'text-xs font-medium text-foreground'
                    : 'text-xs text-muted-foreground'
                }
              >
                {item().label}
              </Text>
            </View>
          </BaseTab>
        )}
      </Each>
    </BaseTabs>
  )
}
