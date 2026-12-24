--!strict
-- chats: /clear, /resume, /rename, /pin and /unpin.
--
-- /clear starts the new chat in the folder of the thread the window shows,
-- not the folder the window started in. /rename with a name names the chat;
-- alone, it opens a field to type one (empty removes the name).

local Input = h7:GetService("Input")
local UI = h7:GetService("UI")
local Chat = h7:GetService("Chat")

-- The window's thread, once it has a chat to name or pin; else it says why.
local function chatOf(inv: Invocation): Session?
	local session = inv.Session
	if not session then
		UI:Toast(inv.Window, "open a chat first", "warn")
		return nil
	end
	-- The thread's chat id, not Chat:Of: a chat the CLI has not stored yet
	-- (no file until it writes one) still takes a name and a pin.
	if not session.ChatId:Get() then
		UI:Toast(inv.Window, "send a message first: the chat has no id yet", "warn")
		return nil
	end
	return session
end

local function rename(win: Window, session: Session, name: string)
	local named = Chat:Rename(session, name)
	UI:Toast(win, if named and named ~= "" then "renamed to " .. named else "name removed")
end

Input:Command({
	Name = "clear",
	Description = "Start a new chat in this thread's folder",
	Run = function(inv: Invocation)
		-- No thread shown: the window is already on a new chat.
		if not inv.Session then
			UI:Toast(inv.Window, "no chat open: your next message starts one")
			return
		end
		-- No folder given: H7 starts it in the thread's own.
		inv.Window:NewChat()
	end,
})

Input:Command({
	Name = "resume",
	Description = "Open another chat",
	Run = function(inv: Invocation)
		inv.Window:Resume()
	end,
})

-- /rename alone: a field for the name, per window.
local typing: { [number]: { session: Session, name: Value<string> } } = {}
local field: Openable
field = UI:Float({
	Id = "rename",
	Anchor = "center",
	Width = 50,
	Title = "Rename this chat",
	Footer = "enter apply · esc cancel",
	Keys = {
		enter = {
			Desc = "apply",
			Run = function(win: Window)
				local open = typing[win.Id]
				field:Close(win)
				if open then
					typing[win.Id] = nil
					rename(win, open.session, open.name:Get())
				end
			end,
		},
	},
	Render = function(_scope: Scope, win: Window, _props: any): Rendered
		local open = typing[win.Id]
		if not open then
			return nil
		end
		local now = Chat:Of(open.session)
		return UI.TextField({
			Label = "Name",
			Value = open.name,
			Placeholder = if now and now.Name then now.Name else "empty removes the name",
		})
	end,
})
-- Esc closed it (signals come later, so check it is still closed).
field.Closed:Connect(function(win: Window)
	if not field:IsOpen(win):Get() then
		typing[win.Id] = nil
	end
end)

Input:Command({
	Name = "rename",
	Description = "Name this chat in H7: /rename <name>, or /rename alone to type it",
	Args = "[name]",
	Run = function(inv: Invocation)
		local session = chatOf(inv)
		if not session then
			return
		end
		if inv.Args ~= "" then
			rename(inv.Window, session, inv.Args)
			return
		end
		typing[inv.Window.Id] = { session = session, name = h7.Root:Value("") }
		field:Open(inv.Window)
	end,
})

local function pin(pinned: boolean)
	return function(inv: Invocation)
		local session = chatOf(inv)
		if session then
			Chat:Pin(session, pinned)
			UI:Toast(inv.Window, if pinned then "pinned" else "unpinned")
		end
	end
end

Input:Command({
	Name = "pin",
	Description = "Pin this chat to the top of the chat list",
	Run = pin(true),
})

Input:Command({
	Name = "unpin",
	Description = "Unpin this chat",
	Run = pin(false),
})
