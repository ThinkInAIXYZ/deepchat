type MessageShape<T> = T extends readonly unknown[]
  ? string
  : T extends object
    ? { [K in keyof T]: MessageShape<T[K]> }
    : string

type Merge<Previous, Next> = Previous extends object
  ? Next extends object
    ? Omit<Previous, keyof Next> & {
        [K in keyof Next]: K extends keyof Previous ? Merge<Previous[K], Next[K]> : Next[K]
      }
    : Next
  : Next

export type MergeLocaleMessages<Files extends unknown[], Previous = {}> = Files extends [
  infer First,
  ...infer Rest
]
  ? MergeLocaleMessages<Rest, Merge<Previous, MessageShape<First>>>
  : Previous
