import { View, type StyleProp, type ViewStyle } from 'nsh'

export interface SkeletonProps {
  width?: number | string
  height?: number
  class?: string
  style?: StyleProp<ViewStyle>
}

export function Skeleton(props: SkeletonProps) {
  return (
    <View
      class={`rounded-md bg-foreground/10 animate-pulse ${props.class ?? ''}`}
      style={[
        {
          height: props.height ?? 14,
          ...(props.width !== undefined ? { width: props.width as number } : {})
        },
        props.style
      ]}
    />
  )
}
