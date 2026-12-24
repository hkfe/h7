--!strict
-- What an issue says about the chat it came from: its recent events, the
-- debug details, and the branch the fix starts from.

local Agents = h7:GetService("Agents")
local Git = h7:GetService("Git")
local Prompt = require("./prompt")
local Shared = require("./shared")

local M = {}

-- Events kept per chat.
M.RECENT = 25

type Line = { plain: string, full: string }

-- The latest events of each chat, by thread id: `plain` (kinds, tool
-- names and sizes, nothing the chat said) and `full` (with prompts,
-- commands, paths and error output), for `events = "full"`.
local recent: { [string]: { Line } } = {}

--- Keeps one event of `session`'s, if the issue would list its kind.
function M.record(session: Session, event: Prompt.Event)
	local plain = Prompt.event(event, false)
	if not plain then
		return
	end
	-- Scrubbed before it is cut: a cut key fails the scrubber's length check.
	local line: Line = { plain = plain, full = Prompt.event(event, true, Shared.redact) :: string }
	local list = recent[session.Id] or {}
	table.insert(list, line)
	while #list > M.RECENT do
		table.remove(list, 1)
	end
	recent[session.Id] = list
end

--- A closed chat takes its events with it.
function M.forget(session: Session)
	recent[session.Id] = nil
end

--- The debug details: H7, the system, the base (when known) and the chat.
function M.details(session: Session?, base: string?): string
	local about = h7:About()
	local lines = {
		"- H7: " .. about.Version .. " (" .. about.Channel .. ")",
		"- System: " .. about.Os .. " " .. about.Arch,
	}
	if base then
		table.insert(lines, "- Base: " .. base)
	end
	if not session then
		table.insert(lines, "- Chat: none open")
		return table.concat(lines, "\n")
	end
	local context = ""
	local use = session.Context:Get()
	if use.Window > 0 then
		context = string.format(", context %d%%", math.floor(100 * use.Used / use.Window))
	end
	local effort = session.Effort:Get()
	table.insert(
		lines,
		"- Model: "
			.. (session.Model:Get() or "default")
			.. ", mode "
			.. session.Mode:Get()
			.. (if effort then ", effort " .. effort else "")
	)
	local state = session.State:Get()
	table.insert(
		lines,
		string.format(
			"- Chat: %s%s, cost $%.2f, %d subagents",
			if state == "busy" then "working" else state,
			context,
			session.CostUsd:Get(),
			#Agents:For(session):Get()
		)
	)
	local events = recent[session.Id] or {}
	if #events > 0 then
		local full = Shared.setting("events") == "full"
		table.insert(lines, "")
		table.insert(lines, "Recent events, oldest first:")
		table.insert(lines, "```")
		for _, line in events do
			table.insert(lines, if full then line.full else line.plain)
		end
		table.insert(lines, "```")
	end
	return table.concat(lines, "\n")
end

--- The branch to fix, and where it came from (for the issue's details
--- and the agent).
export type Base = { branch: string, line: string }

local function default(repo: string): Base
	local branch = Shared.out(Shared.gh({ "api", "repos/" .. repo, "--jq", ".default_branch" }))
	if branch and not string.find(branch, "%s") then
		return { branch = branch, line = "`" .. branch .. "`, the repo's default branch" }
	end
	return { branch = "master", line = "`master` (the repo's default branch could not be read)" }
end

local function commits(n: number): string
	return tostring(n) .. (if n == 1 then " commit" else " commits")
end

--- In order: the `base` setting; else, when the chat's folder is a clone
--- of the repo, its branch's upstream on origin, if GitHub has it and it
--- may be a base (`Prompt.can_base`: for hkfe/h7, not master or the
--- frozen preview-iteration02), cross-checked against the local HEAD (the
--- work starts from origin/<b>, never from unpushed commits); else the
--- repo's default branch; else master.
function M.base(repo: string, session: Session?): Base
	local configured = Shared.setting("base")
	if configured then
		return { branch = configured, line = "`" .. configured .. "`, from dispatch.base" }
	end
	local status = if session then Git:Status(session):Await() else nil
	if not status or not Prompt.same_repo(status.Remote, repo) then
		return default(repo)
	end
	-- Detached, or no upstream, or one on another remote.
	local branch = string.match(status.Upstream or "", "^origin/(%S+)$")
	-- A frozen or release branch is never the base.
	if not branch or not Prompt.can_base(repo, branch) then
		return default(repo)
	end
	if not Shared.ok(Shared.gh({ "api", "repos/" .. repo .. "/branches/" .. branch, "--jq", ".name" })) then
		return default(repo)
	end
	local origin = "origin/" .. branch
	local parts = {}
	if status.Ahead > 0 then
		table.insert(parts, commits(status.Ahead) .. " ahead")
	end
	if status.Behind > 0 then
		table.insert(parts, commits(status.Behind) .. " behind")
	end
	local state = if #parts == 0
		then "matches " .. origin
		else "is " .. table.concat(parts, " and ") .. " of " .. origin .. (if status.Ahead > 0
			then " (unpushed)"
			else "")
	if status.Dirty then
		state ..= ", with uncommitted changes"
	end
	local line = string.format("`%s` from your checkout; HEAD `%s` %s", branch, string.sub(status.Head, 1, 7), state)
	if status.Dirty or status.Ahead > 0 then
		line ..= "; the fix starts from " .. origin
	end
	return { branch = branch, line = line }
end

return M
