--!strict
-- The titles store, with what it refuses kept in memory for this run. A full
-- store (h7/store_quota) then does not stop titling: titles only stop
-- surviving a restart, and refused is told once.

local Title = require("./title")

type State = Title.State

local M = {}

export type Keep = {
	get: (session: Session) -> State?,
	set: (session: Session, state: State) -> (),
}

function M.new(record: Record<State>, refused: (err: H7Error) -> ()): Keep
	-- States the store refused, by session id.
	local held: { [string]: State } = {}
	local told = false
	local function get(session: Session): State?
		return held[session.Id] or record:Get(session)
	end
	local function set(session: Session, state: State)
		local ok, err = record:Set(session, state)
		if ok then
			held[session.Id] = nil
			return
		end
		held[session.Id] = state
		if err and not told then
			told = true
			refused(err)
		end
	end
	return { get = get, set = set }
end

return M
