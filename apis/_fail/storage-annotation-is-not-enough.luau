--!strict
-- expect: Record<unknown>
-- An annotation on the local does not type a store: name T at the call
-- (Storage:GetRecord<<TitleState>>), as storage/examples/typed.luau does.
local Storage = h7:GetService("Storage")
type TitleState = { title: string }
local _titles: Record<TitleState> = Storage:GetRecord("titles")
