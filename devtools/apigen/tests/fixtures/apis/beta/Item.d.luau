--!strict

--- How an item sorts, by mode:
---   name    by its Name, then
---           by its Size
---   newest  last added first
--- Ties keep their order. A sort is one of:
---   - stable, which keeps ties;
---   - fast, which may not.
--- Annotate the local:
---   local item: Item = { Name = "a" }
--- @since 2.0
export type Item = { Name: string, Size: number? }
