-- Luau definitions of AgentTunnel for plugins (feature "tunnel"). Envelopes are frozen tables.
export type TunnelKind = "tell" | "ask" | "reply" | "system"
export type Envelope = { id: string, from: string, to: string, kind: TunnelKind, reply_to: string?, correlation: string, hop: number, subject: string?, body: string, data: any?, auto: boolean?, sent_at_ms: number }
export type StoredMessage = Envelope & { read: boolean, answered: boolean }
export type TunnelSendOptions = { subject: string?, data: any?, reply_to: string?, deliver: ("turn" | "inbox")?, on_done: ("inbox" | "wake" | "none")?, from: string? }
export type TunnelAskOptions = { subject: string?, data: any?, timeout: number? }
export type TunnelReplyOptions = { data: any? }
export type TunnelRecvOptions = { address: string?, timeout: number?, from: string?, correlation: string?, kind: TunnelKind? }
export type TunnelInboxOptions = { address: string?, unread: boolean?, mark_read: boolean?, limit: number? }
export type TunnelActivity = { id: string, from: string, to: string, kind: TunnelKind, subject: string?, via: string?, status: string }
--- members
tunnel.send: (to: string, body: string, opts: TunnelSendOptions?) -> string
tunnel.ask: (to: string, body: string, opts: TunnelAskOptions?) -> Envelope
tunnel.reply: (id: string, body: string, opts: TunnelReplyOptions?) -> string
tunnel.on: (fn: (msg: Envelope) -> ()) -> ()
tunnel.recv: (opts: TunnelRecvOptions?) -> Envelope
tunnel.inbox: (opts: TunnelInboxOptions?) -> { StoredMessage }
tunnel.thread: (correlation: string) -> { Envelope }
tunnel.watch: (fn: (ev: TunnelActivity) -> ()) -> ()
tunnel.policy: (session: string, accept: ("open" | "ask" | "closed")?) -> string
