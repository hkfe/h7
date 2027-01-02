--!strict
-- What an issue says about the chat it came from: its recent events (read
-- from its log), the debug details, and the branch the fix starts from.

local Git = h7:GetService("Git")
local Log = require("./log")
local Prompt = require("./prompt")
local Run = require("./run")
local Shared = require("./shared")

local M = {}

-- Events kept per chat.
M.RECENT = 25

--- The latest events of `thread`'s log, as the issue lists them: kinds,
--- tool names and sizes; with `full` also prompts, commands, paths and
--- error output, scrubbed.
function M.recent(thread: string, full: boolean): { string }
	local lines: { string } = {}
	Log.read(thread, nil, function(entry)
		local event = Run.event(entry)
		local line = if event then Prompt.event(event, full, Shared.redact) else nil
		if line then
			table.insert(lines, line)
			if #lines > M.RECENT then
				table.remove(lines, 1)
			end
		end
	end)
	return lines
end

--- H7's version and the system, as `h7:About()` says.
function M.about(): { [string]: string }
	local about = (h7 :: any).About
	local ok, info = false, nil
	if type(about) == "function" then
		ok, info = pcall(about, h7)
	end
	local a: { [string]: any } = if ok and type(info) == "table" then info else {}
	return {
		version = tostring(a.Version or "?"),
		channel = tostring(a.Channel or "?"),
		os = tostring(a.Os or "?"),
		arch = tostring(a.Arch or "?"),
	}
end

--- The debug details: H7, the system, the base (when known) and the chat.
function M.details(thread: string?, base: string?): string
	local about = M.about()
	local lines = {
		"- H7: " .. about.version .. " (" .. about.channel .. ")",
		"- System: " .. about.os .. " " .. about.arch,
	}
	if base then
		table.insert(lines, "- Base: " .. base)
	end
	if not thread then
		table.insert(lines, "- Chat: none open")
		return table.concat(lines, "\n")
	end
	local created = Log.created(thread)
	table.insert(
		lines,
		"- Chat: backend "
			.. (if created.backend ~= "" then created.backend else "?")
			.. ", model "
			.. (created.model or "default")
	)
	local events = M.recent(thread, Shared.setting("events") == "full")
	if #events > 0 then
		table.insert(lines, "")
		table.insert(lines, "Recent events, oldest first:")
		table.insert(lines, "```")
		for _, line in events do
			table.insert(lines, line)
		end
		table.insert(lines, "```")
	end
	return table.concat(lines, "\n")
end

--- The branch to fix, and where it came from (for the issue's details
--- and the agent).
export type Base = { branch: string, line: string }

local function default(repo: string, folder: string?): Base
	local at = if folder and folder ~= "" then { cwd = folder } else nil
	local branch = Shared.out(Shared.gh({ "api", "repos/" .. repo, "--jq", ".default_branch" }, at))
	if branch and not string.find(branch, "%s") then
		return { branch = branch, line = "`" .. branch .. "`, the repo's default branch" }
	end
	return { branch = "master", line = "`master` (the repo's default branch could not be read)" }
end

local function commits(n: number): string
	return tostring(n) .. (if n == 1 then " commit" else " commits")
end

--- In order: the `base` setting; else, when `folder` is in a clone of the
--- repo, its branch's upstream on origin, if GitHub has it and it may be a
--- base (`Prompt.can_base`), cross-checked against the local HEAD (the work
--- starts from origin/<b>, never from unpushed commits); else the repo's
--- default branch; else master.
function M.base(repo: string, folder: string?): Base
	local configured = Shared.setting("base")
	if configured then
		return { branch = configured, line = "`" .. configured .. "`, from dispatch.base" }
	end
	if not folder or folder == "" then
		return default(repo, folder)
	end
	local remote = Shared.out(Shared.git(folder, { "remote", "get-url", "origin" }))
	if not Prompt.same_repo(remote, repo) then
		return default(repo, folder)
	end
	-- Detached, or no upstream, or one on another remote.
	local upstream =
		Shared.out(Shared.git(folder, { "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}" }))
	local branch = string.match(upstream or "", "^origin/(%S+)$")
	-- A frozen or release branch is never the base.
	if not branch or not Prompt.can_base(repo, branch) then
		return default(repo, folder)
	end
	if not Shared.ok(Shared.gh({ "api", "repos/" .. repo .. "/branches/" .. branch, "--jq", ".name" }, { cwd = folder })) then
		return default(repo, folder)
	end
	local status = Git:Status(folder):Await()
	local head = Shared.out(Shared.git(folder, { "rev-parse", "HEAD" })) or "?"
	local origin = "origin/" .. branch
	local ahead = if status then status.Ahead else 0
	local behind = if status then status.Behind else 0
	local dirty = status ~= nil and status.Staged + status.Unstaged + status.Untracked > 0
	local parts = {}
	if ahead > 0 then
		table.insert(parts, commits(ahead) .. " ahead")
	end
	if behind > 0 then
		table.insert(parts, commits(behind) .. " behind")
	end
	local state = if #parts == 0
		then "matches " .. origin
		else "is " .. table.concat(parts, " and ") .. " of " .. origin .. (if ahead > 0 then " (unpushed)" else "")
	if dirty then
		state ..= ", with uncommitted changes"
	end
	local line = string.format("`%s` from your checkout; HEAD `%s` %s", branch, string.sub(head, 1, 7), state)
	if dirty or ahead > 0 then
		line ..= "; the fix starts from " .. origin
	end
	return { branch = branch, line = line }
end

return M
