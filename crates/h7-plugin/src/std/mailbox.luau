-- @h7/mailbox: inboxes for agents and plugins that cooperate. Library code embedded in H7, not a
-- plugin: it registers nothing and runs with the grants of the plugin that calls it (posting to a
-- project mailbox needs memory = ["project"]).
--
-- An inbox is an AgentTunnel box, box:<scope>/<name>/<to>, kept by the server with every other
-- tunnel inbox (at most 200 messages each). A message is { id, from, body, at }: ids count up per
-- inbox, from a counter in memory (h7/mailbox-seq/<name>/<to>). `wait` waits on the box without
-- polling. Messages left under the old memory key h7/mailbox/<name>/<to> move into the box the
-- first time the inbox is used.
local h7, raw = ...

local NAME = "^[a-z0-9][a-z0-9_-]*$"
local ADDRESS = "^[%w_.:-]+$"
-- `max` may be up to 1000 as before; the tunnel keeps at most 200 per inbox, so more is 200.
local DEFAULT_MAX, MOST, INBOX = 100, 1000, 200
local DEFAULT_TIMEOUT = 60000

local box_of, take, count = raw.tunnel_box, raw.tunnel_take, raw.tunnel_count

local function invalid(message)
    error({ code = "invalid_argument", message = "h7.mailbox: " .. message }, 0)
end

-- A raw host function returns (true, value) or (false, error); raise the error.
local function call(fn, ...)
    local ok, value = fn(...)
    if not ok then
        error(value, 0)
    end
    return value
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

-- A tunnel message as a mailbox message.
local function message(m)
    local data = m.data or {}
    local body = data.body
    if body == nil then
        body = m.body
    end
    return { id = data.n, from = data.from, body = body, at = data.at or m.sent_at_ms }
end

local Box = {}
Box.__index = Box

function Box:box(to)
    address(to)
    local key = self.boxes[to]
    if key == nil then
        key = call(box_of, self.scope, self.name, to, self.session)
        self.boxes[to] = key
        self:migrate(to, key)
    end
    return key
end

function Box:next_id(to)
    local id
    h7.memory.update(self.scope, "h7/mailbox-seq/" .. self.name .. "/" .. to, function(n)
        id = (n or 0) + 1
        return id
    end, self.opts)
    return id
end

function Box:send(key, to, id, from, body, at)
    -- A text body is the message's body; any other value travels as data (its JSON as the text).
    local data = { n = id, from = from }
    local text = body
    if type(body) ~= "string" then
        data.body = body
        text = h7.json.encode(body)
    end
    if at ~= nil then
        data.at = at
    end
    h7.tunnel.send(key, text, { deliver = "inbox", data = data })
end

-- Moves what the memory-based mailbox left for `to` into its box, once.
function Box:migrate(to, key)
    local old = "h7/mailbox/" .. self.name .. "/" .. to
    local inbox = h7.memory.get(self.scope, old, self.opts)
    if inbox == nil then
        return
    end
    for _, m in inbox.messages or {} do
        self:send(key, to, m.id, m.from, m.body, m.at)
    end
    h7.memory.update(self.scope, "h7/mailbox-seq/" .. self.name .. "/" .. to, function(n)
        return math.max(n or 0, (inbox.next or 1) - 1)
    end, self.opts)
    h7.memory.delete(self.scope, old, self.opts)
end

function Box:post(to, body, opts)
    local key = self:box(to)
    local from = opts and opts.from
    if from ~= nil then
        address(from)
    end
    if call(count, key) >= self.max then
        error({ code = "limit", message = "h7.mailbox: the inbox of " .. to .. " is full (" .. self.max .. " messages)" }, 0)
    end
    local id = self:next_id(to)
    self:send(key, to, id, from, body)
    return id
end

function Box:take(to, n)
    if n ~= nil and not whole(n, 1, 1000) then
        invalid("take(to, n?): n is a whole number from 1 to 1000")
    end
    local taken = {}
    for _, m in call(take, self:box(to), n) do
        table.insert(taken, message(m))
    end
    return taken
end

function Box:peek(to)
    local list = {}
    for _, m in h7.tunnel.inbox({ address = self:box(to), mark_read = false }) do
        table.insert(list, message(m))
    end
    return list
end

function Box:count(to)
    return call(count, self:box(to))
end

-- Waits for messages to `to` and takes them. `opts.poll` is accepted and ignored: the wait
-- follows the box, it does not poll.
function Box:wait(to, opts)
    local timeout = opts and opts.timeout or DEFAULT_TIMEOUT
    local poll = opts and opts.poll
    if not whole(timeout, 1, 4 * 3600 * 1000) or (poll ~= nil and not whole(poll, 10, 60000)) then
        invalid("wait(to, { timeout, poll }?): whole milliseconds; poll at least 10")
    end
    local key = self:box(to)
    local got = self:take(to)
    if #got > 0 then
        return got
    end
    local ok, err = pcall(h7.tunnel.recv, { address = key, timeout = timeout })
    if not ok then
        if type(err) == "table" and err.code == "timeout" then
            error({ code = "timeout", message = "h7.mailbox: nothing arrived for " .. to }, 0)
        end
        error(err, 0)
    end
    -- recv marked one read; take everything there now, that one included.
    return self:take(to)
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
    max = math.min(max, INBOX)
    return setmetatable({
        name = name,
        scope = scope,
        max = max,
        session = opts.session,
        boxes = {},
        opts = opts.session and { session = opts.session } or nil,
    }, Box)
end

return table.freeze({ open = open })
