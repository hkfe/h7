--!strict
-- One job at a time, plugin-wide, in the order asked. H7 runs at most a
-- few model calls at once for every plugin together and refuses the rest
-- (h7/too_many): a title can wait, so autotitle never asks for two at
-- once, even when many chats are due together (those open as it loads,
-- the every-N-minutes check).

local M = {}

export type Job = (done: () -> ()) -> ()

export type Queue = {
	--- Queues job under key, unless one for key waits: true when queued.
	--- One that comes while key's job runs is queued once that is over, as
	--- the running one may have looked too early. A job calls done once it
	--- is over; the next starts then.
	push: (key: string, job: Job) -> boolean,
	--- The key of the job running now, if any.
	running: () -> string?,
	--- How many wait, the running one left out.
	waiting: () -> number,
}

type Item = { key: string, job: Job }

function M.new(): Queue
	local list: { Item } = {}
	local keys: { [string]: boolean } = {}
	local current: string? = nil
	-- A job for the key that runs now, to queue once that is over.
	local again: Item? = nil

	local function nextJob()
		while current == nil and #list > 0 do
			local item = table.remove(list, 1) :: Item
			current = item.key
			local over, sync, finishedNow = false, true, false
			item.job(function()
				if over then
					return
				end
				over = true
				keys[item.key] = nil
				current = nil
				if again then
					keys[item.key] = true
					table.insert(list, again)
					again = nil
				end
				if sync then
					-- Done before job returned: the loop starts the next.
					finishedNow = true
				else
					nextJob()
				end
			end)
			sync = false
			if not finishedNow then
				return
			end
		end
	end

	local function push(key: string, job: Job): boolean
		if key == current and again == nil then
			again = { key = key, job = job }
			return true
		end
		if keys[key] then
			return false
		end
		keys[key] = true
		table.insert(list, { key = key, job = job })
		nextJob()
		return true
	end

	return {
		push = push,
		running = function(): string?
			return current
		end,
		waiting = function(): number
			return #list
		end,
	}
end

return M
