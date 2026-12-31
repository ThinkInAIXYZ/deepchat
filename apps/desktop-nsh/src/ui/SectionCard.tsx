import { Text, View, type JSX, type StyleProp, type ViewStyle } from 'nsh'

export interface SectionCardProps {
  title: string
  description?: string
  action?: JSX.Element
  class?: string
  style?: StyleProp<ViewStyle>
  children?: JSX.Element | JSX.Element[]
}

export function SectionCard(props: SectionCardProps) {
  return (
    <View
      class={`rounded-xl border border-border bg-card p-4 gap-3 ${props.class ?? ''}`}
      style={[{ borderCurve: 'continuous' }, props.style]}
    >
      <View class="flex-row items-start justify-between gap-3">
        <View class="flex-1 gap-0.5">
          <Text class="text-sm font-semibold text-card-foreground">{props.title}</Text>
          <If when={Boolean(props.description)}>
            <Text class="text-xs text-muted-foreground">{props.description}</Text>
          </If>
        </View>
        <If when={Boolean(props.action)}>
          <View>{props.action}</View>
        </If>
      </View>
      <View class="gap-3">{props.children}</View>
    </View>
  )
}
