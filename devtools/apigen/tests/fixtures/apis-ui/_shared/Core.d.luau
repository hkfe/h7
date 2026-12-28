--!strict
--- @since 2.0
export type ReadValue<T> = { read Now: (self: any) -> T }
--- @since 2.0
export type Value<T> = ReadValue<T> & { read Set: (self: any, value: T) -> () }
--- @since 2.0
export type CanBeState<T> = T | ReadValue<T>
