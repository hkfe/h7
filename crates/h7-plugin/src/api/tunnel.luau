-- h7.tunnel glue (AgentTunnel): called once per state with (h7, raw, wrap) before the sandbox
-- freezes h7. Envelopes reach the plugin read-only. A handler (`on`) or a `recv` marks its Luau
-- thread with the envelope's hop, so what it sends counts one more.
local h7, raw, wrap = ...
local enter = raw.tunnel_enter
local on, recv = wrap(raw.tunnel_on), wrap(raw.tunnel_recv)

h7.tunnel = {
    send = wrap(raw.tunnel_send),
    ask = wrap(raw.tunnel_ask),
    reply = wrap(raw.tunnel_reply),
    inbox = wrap(raw.tunnel_inbox),
    thread = wrap(raw.tunnel_thread),
    policy = wrap(raw.tunnel_policy),
    watch = wrap(raw.tunnel_watch),
    on = function(fn)
        if type(fn) ~= "function" then
            return on(fn)
        end
        return on(function(msg)
            enter(msg.hop)
            return fn(msg)
        end)
    end,
    recv = function(opts)
        local msg = recv(opts)
        enter(msg.hop)
        return msg
    end,
}
