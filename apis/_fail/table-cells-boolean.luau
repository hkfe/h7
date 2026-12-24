--!strict
-- expect: Expected the indexer result to be `Node | string`, but got `boolean`
-- A cell is text or a Node.
local flags: { [string]: boolean } = { dirty = true }
local _row: TableRow = { Id = "a", Cells = flags }
