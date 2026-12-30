import { Image, token, type StyleProp, type ImageStyle } from 'nsh'
import { ICON_ASSETS, type IconName } from './iconRegistry.generated'

export type { IconName }

export interface IconProps {
  name: IconName
  size?: number
  color?: string
  testID?: string
  class?: string
  style?: StyleProp<ImageStyle>
}

export function Icon(props: IconProps) {
  const size = () => props.size ?? 16
  return (
    <Image
      testID={props.testID}
      src={ICON_ASSETS[props.name]}
      class={props.class}
      style={[
        { width: size(), height: size(), tintColor: props.color ?? token('foreground') },
        props.style
      ]}
    />
  )
}
