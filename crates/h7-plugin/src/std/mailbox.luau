-- @h7/mailbox: inboxes over the memory store, for agents and plugins that
-- cooperate. Library code embedded in H7, not a plugin: it registers nothing
-- and runs with the grants of the plugin that calls it (posting to a project
-- mailbox needs memory = ["project"]).
--
-- An inbox is the memory key h7/mailbox/<name>/<to>, value
-- { next = n, messages = [ { id, from, body, at } ] }. Every change is an
-- h7.memory.update, atomic against every other writer.
local h7 = ...

local NAME = "^[a-z0-9][a-z0-9_-]*$"
local ADDRESS = "^[%w_.:-]+$"
local DEFAULT_MAX, MOST = 100, 1000
local DEFAULT_TIMEOUT, DEFAULT_POLL = 60000, 200

local function invalid(message)
    error({ code = "invalid_argument", message = "h7.mailbox: " .. message }, 0)
end

local function whole(n, low, high)
    return type(n) == "number" and n % 1 == 0 and n >= low and n <= high
end

local function address(to)
    if type(to) ~= "string" or #to == 0 or #to > 64 or not string.match(to, ADDRESS) then
        invalid("an address is 1 to 64 letters, digits, '_', '.', ':' or '-'")
    end
    return to
end

local Box = {}
Box.__index = Box

function Box:key(to)
    return "h7/mailbox/" .. self.name .. "/" .. address(to)
end

function Box:inbox(to)
    return h7.memory.get(self.scope, self:key(to), self.opts)
end

function Box:post(to, body, opts)
    local key = self:key(to)
    local from = opts and opts.from
    if from ~= nil then
        address(from)
    end
    local max, id = self.max, nil
    h7.memory.update(self.scope, key, function(inbox)
        inbox = inbox or { next = 1, messages = {} }
        if #inbox.messages >= max then
            error({ code = "limit", message = "h7.mailbox: the inbox of " .. to .. " is full (" .. max .. " messages)" }, 0)
        end
        id = inbox.next
        local messages = h7.json.array(inbox.messages)
        table.insert(messages, { id = id, from = from, body = body, at = h7.now() })
        return { next = id + 1, messages = messages }
    end, self.opts)
    return id
end

function Box:take(to, n)
    if n ~= nil and not whole(n, 1, MOST) then
        invalid("take(to, n?): n is a whole number from 1 to 1000")
    end
    local inbox = self:inbox(to)
    if inbox == nil or #inbox.messages == 0 then
        return {}
    end
    local taken = {}
    h7.memory.update(self.scope, self:key(to), function(current)
        -- update may call this more than once: start over each time.
        taken = {}
        local rest = h7.json.array({})
        local messages = current and current.messages or {}
        local count = math.min(n or #messages, #messages)
        for i, m in messages do
            table.insert(i <= count and taken or rest, m)
        end
        return { next = current and current.next or 1, messages = rest }
    end, self.opts)
    return taken
end

function Box:peek(to)
    local inbox = self:inbox(to)
    return inbox and inbox.messages or {}
end

function Box:count(to)
    return #self:peek(to)
end

function Box:wait(to, opts)
    local timeout = opts and opts.timeout or DEFAULT_TIMEOUT
    local poll = opts and opts.poll or DEFAULT_POLL
    if not whole(timeout, 1, 4 * 3600 * 1000) or not whole(poll, 10, 60000) then
        invalid("wait(to, { timeout, poll }?): whole milliseconds; poll at least 10")
    end
    local deadline = h7.now() + timeout
    while true do
        local got = self:take(to)
        if #got > 0 then
            return got
        end
        if h7.now() >= deadline then
            error({ code = "timeout", message = "h7.mailbox: nothing arrived for " .. to }, 0)
        end
        h7.sleep(poll)
    end
end

table.freeze(Box)

local function open(name, opts)
    if type(name) ~= "string" or #name > 32 or not string.match(name, NAME) then
        invalid("a mailbox name matches [a-z0-9][a-z0-9_-]* (at most 32 characters)")
    end
    if opts ~= nil and type(opts) ~= "table" then
        invalid("open(name, opts?): opts must be a table")
    end
    opts = opts or {}
    local scope = opts.scope or "project"
    if scope ~= "global" and scope ~= "project" and scope ~= "session" then
        invalid("scope is global, project or session")
    end
    local max = opts.max or DEFAULT_MAX
    if not whole(max, 1, MOST) then
        invalid("max is a whole number from 1 to 1000")
    end
    return setmetatable({
        name = name,
        scope = scope,
        max = max,
        opts = opts.session and { session = opts.session } or nil,
    }, Box)
end

return table.freeze({ open = open })
