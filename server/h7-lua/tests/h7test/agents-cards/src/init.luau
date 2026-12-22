--!strict
-- Subagent cards: each Task/Agent row in the chat becomes a live card while
-- the subagent runs, and folds to one line when it ends.
--
--   ╭─ Task · fix flaky lexer test ──────────────────────── agent 3 ─╮
--   │ ⠹ running 1:12 · Read crates/parser/src/lexer.rs               │
--   │ 14 tools · 8.2k tokens   todos ▰▰▱▱▱ 2/5                       │
--   ╰─────────────────────────────────────────────────── enter open ─╯
--   ✓ Task fix flaky lexer test · 3:40 · 31 tools · Fixed: lexer reset
--
-- Enter on the focused row (transcript mode) or a click opens the subagent's
-- transcript.

local UI = h7:GetService("UI")
local Agents = h7:GetService("Agents")
local Card = require("./card")

UI:Decorate({
	Id = "subagent-card",
	Rows = "tool",
	ToolKinds = { "agent" },
	Place = "replace",
	Render = function(scope: Scope, row: ChatRow, _win: Window): Rendered
		local id = row.AgentId
		if not id then
			return nil
		end
		-- The row can show before H7 has registered the subagent: Watch is nil
		-- until then.
		local agent = Agents:Watch(row.Session, id)
		return scope:Computed(function(use: Use, inner: Scope): Node?
			local found = use(agent)
			if not found then
				return nil -- the base row shows meanwhile
			end
			return use(Card.render(inner, found))
		end)
	end,
	OnActivate = function(row: ChatRow, win: Window)
		if row.AgentId then
			win:OpenAgent(row.Session, row.AgentId)
		end
	end,
})
