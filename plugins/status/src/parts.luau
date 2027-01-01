--!strict
-- What a thread's status segment says, kept apart from the drawing so
-- tests can check it without a window. A thread's State is built from its
-- turn_ended and limits entries, live (Threads.Events) or read back from
-- its log (Threads:Transcript), in any order: each entry counts once.

local M = {}

--- The account's usage limits, as the thread's backend last reported them.
export type Limits = { Session: number?, Weekly: number?, ResetsAtMs: number?, Limited: boolean, PaidExtra: boolean }

--- What a thread's entries said so far.
export type State = {
	--- Tokens in the context after the last turn, of a window of Window
	--- (0 while no turn reported one).
	Context: number,
	Window: number,
	--- What the thread has cost, in millionths of a dollar.
	CostMicro: number,
	Limits: Limits?,
	--- The turn ends already counted, by seq.
	Counted: { [number]: boolean },
	--- The seq of the entry Context and Limits came from.
	ContextSeq: number,
	LimitsSeq: number,
}

--- One piece of the segment: its words and what they mean.
export type Piece = { Text: string, Tone: "normal" | "dim" | "warn" | "error" }

--- Where a thread runs: its backend, and the account there (none: the
--- backend's default login).
export type Route = { Backend: string?, Account: string? }

--- The fields of a turn_ended, limits or route_changed body this plugin
--- reads, as Threads.Events types them.
export type Body = {
	ContextTokens: number?,
	ContextWindow: number?,
	CostUsd: number?,
	Session: number?,
	Weekly: number?,
	ResetsAtMs: number?,
	Limited: boolean?,
	PaidExtra: boolean?,
	Route: Route?,
	From: Route?,
}

--- The log kinds the segment is drawn from.
M.KINDS = { "thread.turn_ended", "thread.limits", "thread.route_changed" }

--- The meter's cells.
M.METER = 6

function M.new(): State
	return { Context = 0, Window = 0, CostMicro = 0, Limits = nil, Counted = {}, ContextSeq = 0, LimitsSeq = 0 }
end

--- A mount id for a thread's segment: one address segment, at most 128 bytes.
function M.id(thread: string): string
	local id = "status-" .. string.gsub(thread, "[^%w]", "-")
	return string.sub(id, 1, 128)
end

--- Of the threads and when each was last drawn, the one drawn least recently.
function M.leastRecent(drawnAt: { [string]: number }): string?
	local oldest: string? = nil
	local oldestAt = math.huge
	for thread, at in drawnAt do
		if at < oldestAt then
			oldest, oldestAt = thread, at
		end
	end
	return oldest
end

-- A JSON number: the log's 64-bit integers are decimal strings.
local function num(v: any): number?
	if type(v) == "number" then
		return v
	elseif type(v) == "string" then
		return tonumber(v)
	end
	return nil
end

local function route(v: any): Route?
	if type(v) ~= "table" then
		return nil
	end
	return {
		Backend = if type(v.backend) == "string" then v.backend else nil,
		Account = if type(v.account) == "string" then v.account else nil,
	}
end

-- Whether a route change went to another backend or account.
local function moved(body: Body): boolean
	local to, from = body.Route or {}, body.From or {}
	return to.Backend ~= from.Backend or (to.Account or "") ~= (from.Account or "")
end

--- A body from an entry's canonical JSON (TranscriptEntry.Json, decoded).
function M.fromJson(data: { [string]: any }): Body
	return {
		ContextTokens = num(data.context_tokens),
		ContextWindow = num(data.context_window),
		CostUsd = num(data.cost_usd),
		Session = num(data.session),
		Weekly = num(data.weekly),
		ResetsAtMs = num(data.resets_at_ms),
		Limited = data.limited == true,
		PaidExtra = data.paid_extra == true,
		Route = route(data.route),
		From = route(data.from),
	}
end

--- Adds entry `seq` of `kind` to the state. A turn's cost counts once;
--- the context and the limits are the latest entry's. A turn that did not
--- report a window keeps the last one, as the Thread node does. A move to
--- another backend or account drops the limits: they were those of the one
--- it left.
function M.apply(s: State, kind: string, seq: number, body: Body)
	if kind == "thread.turn_ended" then
		if s.Counted[seq] then
			return
		end
		s.Counted[seq] = true
		local cost = body.CostUsd
		if cost and cost > 0 and cost < math.huge then
			s.CostMicro += math.floor(cost * 1000000 + 0.5)
		end
		if seq > s.ContextSeq then
			s.ContextSeq = seq
			s.Context = body.ContextTokens or 0
			local window = body.ContextWindow or 0
			if window > 0 then
				s.Window = window
			end
		end
	elseif kind == "thread.limits" then
		if seq > s.LimitsSeq then
			s.LimitsSeq = seq
			s.Limits = {
				Session = body.Session,
				Weekly = body.Weekly,
				ResetsAtMs = body.ResetsAtMs,
				Limited = body.Limited == true,
				PaidExtra = body.PaidExtra == true,
			}
		end
	elseif kind == "thread.route_changed" then
		if seq > s.LimitsSeq and moved(body) then
			s.LimitsSeq = seq
			s.Limits = nil
		end
	end
end

--- Cells of a `cells`-wide meter that are on at `percent`: at least one
--- above 0, all of them at 100.
function M.meterOn(percent: number, cells: number): number
	local on = math.floor(percent / 100 * cells + 0.5)
	if percent > 0 then
		on = math.max(on, 1)
	end
	return math.min(on, cells)
end

--- How full the context is, 0 to 100, or nil when the window is unknown.
function M.percent(used: number?, window: number?): number?
	if not window or window <= 0 then
		return nil
	end
	local u = math.min(used or 0, window)
	return math.floor(u * 100 / window + 0.5)
end

--- 950, 12k.
function M.tokens(n: number): string
	return if n >= 1000 then string.format("%dk", math.floor(n / 1000 + 0.5)) else tostring(math.floor(n))
end

-- A window's share used: dim below 80%, plain to 95%, then warn.
local function share(label: string, used: number): Piece
	local pct = math.floor(math.clamp(used, 0, 1) * 100 + 0.5)
	local tone: "dim" | "normal" | "warn" = if used >= 0.95 then "warn" elseif used >= 0.8 then "normal" else "dim"
	return { Text = label .. " " .. pct .. "%", Tone = tone }
end

--- The meter: `━━────`, its cells on heavy, the rest light.
function M.meter(percent: number): string
	local on = M.meterOn(percent, M.METER)
	return string.rep("━", on) .. string.rep("─", M.METER - on)
end

--- When the limit that refuses turns resets, if the backend said.
function M.resetsAt(s: State): number?
	local l = s.Limits
	return if l and l.Limited then l.ResetsAtMs else nil
end

--- The segment's parts, one Text each (a client draws a Row's children
--- apart): how full the context is (`━───── 21%`, or `12k context` while
--- the window is not known), what the thread has cost (`$1.84`), and the
--- account's usage windows (`5h 42%`, `week 18%`), or `limited · resets
--- 14:05` while the backend refuses turns, or `paid extra usage` once the
--- plan's limit is used up and turns go on with it. `clock` writes a time of
--- day. A limit whose reset is not after `now` is not shown: the report is
--- from before it.
--- Parts with nothing to say are left out.
function M.parts(s: State, clock: (ms: number) -> string, now: number?): { Piece }
	local out: { Piece } = {}
	local percent = M.percent(s.Context, s.Window)
	if percent then
		table.insert(out, { Text = M.meter(percent) .. " " .. percent .. "%", Tone = "normal" })
	elseif s.Context > 0 then
		-- A turn that reported no window: how much, not of how much.
		table.insert(out, { Text = M.tokens(s.Context) .. " context", Tone = "normal" })
	end
	if s.CostMicro > 0 then
		table.insert(out, { Text = string.format("$%.2f", s.CostMicro / 1000000), Tone = "normal" })
	end
	local l = s.Limits
	local resets = M.resetsAt(s)
	if now and resets and resets <= now then
		l = nil
	end
	if l and l.Limited then
		local text = if l.ResetsAtMs then "limited · resets " .. clock(l.ResetsAtMs) else "limited"
		table.insert(out, { Text = text, Tone = "error" })
	elseif l and l.PaidExtra then
		table.insert(out, { Text = "paid extra usage", Tone = "normal" })
	elseif l then
		if l.Session then
			table.insert(out, share("5h", l.Session))
		end
		if l.Weekly then
			table.insert(out, share("week", l.Weekly))
		end
	end
	return out
end

--- The parts' words as a client lays them out, for a test.
function M.text(parts: { Piece }): string
	local words = {}
	for _, piece in parts do
		table.insert(words, piece.Text)
	end
	return table.concat(words, "  ")
end

return M
