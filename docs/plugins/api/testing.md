# The test harness

Only in the test bundle, for `tests/*.spec.luau`.

## H7TestHarness

### `H7TestHarness:Stub`

```luau
function Stub(self, service: string, call: string, answer: any): ()
```

How a fake service answers `call` (`"Days"` or `"days"`) of `service` (`"Usage"` or `"usage"`): a value for every call, a function of the call's arguments, or H7Test.Error(...). A reply with one field is that field's value; a streaming call's answer is a list of items. A call with no stub fails the spec ("unstubbed: Usage:Days"), and the plugin's call fails with h7/unavailable.

Since 2.0.

### `H7TestHarness:Command`

```luau
function Command(self, name: string, args: string?): boolean
```

Run a plugin command as a person would, from the spec's window (with its caller and a request id): whether a handler ran.

Since 2.0.

### `H7TestHarness:Key`

```luau
function Key(self, action: string): boolean
```

Run a key action from the spec's window: whether a handler ran.

Since 2.0.

### `H7TestHarness:Invoke`

```luau
function Invoke(self, fn: string, ...: any): any
```

Call one of the plugin's exports (Plugins:Export) and return its result.

Since 2.0.

### `H7TestHarness:Hook`

```luau
function Hook(self, point: string, input: { [string]: any }): any
```

Run the plugin's handler for a hook point (tool.check) with the point's input, as a chain would, and return its verdict in the shape the handler returns it: "pass", "ask" or a table such as { Deny = reason } or { Ask = reason, Offer = { "thread" } }. A fault fails with its code.

Since 3.1.

### `H7TestHarness:Health`

```luau
function Health(self): { { Level: string, Text: string, Next: string?, Code: string?, Class: string? } }
```

Run the plugin's health() (src/health.luau) now and return its items, each with the class H7 gives its Code: { Level, Text, Next, Code, Class }. Empty for a plugin with no src/health.luau. The clock stands still, so a health() that waits on a timer does not answer here.

Since 3.1.

### `H7TestHarness:CallTool`

```luau
function CallTool(self, name: string, input: { [string]: any }?, thread: string?): (string, boolean)
```

Run one of the plugin's tools ([tools.<name>], Tools:Handle) with its input, as the agent would, and return what the model reads and whether it reads it as an error. A failure or a timeout is worded for the model, not raised. A tool the plugin does not declare fails with h7/unavailable.

Since 3.1.

### `H7TestHarness:Search`

```luau
function Search(self, source: string, query: string?, thread: string?): { { Id: string, Label: string, Detail: string?, Group: string?, Keywords: { string } } }
```

Search one of the plugin's context sources ([context.<source>], Context:Provide) with query, as a client or the agent would, and return its choices, at most 50. A lazy plugin wakes first. A provider that fails gives none and its log says why; one that takes longer than 1 s fails with h7/context_timeout.

Since 3.1.

### `H7TestHarness:Fetch`

```luau
function Fetch(self, source: string, id: string, thread: string?): { Source: string, Id: string, Kind: string, Title: string, Text: string, Truncated: boolean }
```

Fetch one item from one of the plugin's context sources, as a client or the agent would. The text is cut at 64 KB, with Truncated set. A provider that fails fails with h7/context_failed, and one that takes longer than 5 s with h7/context_timeout.

Since 3.1.

### `H7TestHarness:Emit`

```luau
function Emit(self, service: string, event: string, value: any): number
```

Send a service event to every subscriber: how many it reached. An event with one field is that field's value. Given a thread (`thread/<id>`) and a log kind (`text` or `thread.text`) instead, append that entry to the thread for `Threads.Events` and return its seq.

Since 2.0.

### `H7TestHarness:Advance`

```luau
function Advance(self, ms: number): ()
```

Move the clock on by ms, running every Tasks timer and firing every
scheduled job that comes due.

Since 2.0.

### `H7TestHarness:Now`

```luau
function Now(self): number
```

The clock, in Unix ms (2026-01-01T00:00:00Z unless H7Test.new said).

Since 2.0.

### `H7TestHarness:Calls`

```luau
function Calls(self, service: string?): {H7TestCall}
```

The calls the fake services got (of one service, if named), oldest first.

Since 2.0.

### `H7TestHarness:Refused`

```luau
function Refused(self): {H7TestRefusal}
```

The plugin's calls that H7 refused, oldest first. Each fails the spec at the step it happens in, unless ExpectRefusal expects it. Only the plugin under test's: a refusal of another plugin H7Test.new loaded (Plugins) always fails the spec at its step.

Since 2.0.

### `H7TestHarness:Node`

```luau
function Node(self, path: string?): {[string]: any}?
```

The properties of the plugin's state node, or of one below it ("ui/usage"); nil when there is none.

Since 2.0.

### `H7TestHarness:Panel`

```luau
function Panel(self, id: string): H7TestPanel?
```

A panel of the plugin's, or nil.

Since 2.0.

### `H7TestHarness:Mount`

```luau
function Mount(self, id: string): H7TestMount?
```

Mount `id` of the plugin's (UI:Mount), or nil.

Since 2.0.

### `H7TestHarness:Accent`

```luau
function Accent(self, id: string): H7TestAccent?
```

Palette or words accent `id` of the plugin's, or nil.

Since 2.0.

### `H7TestHarness:Status`

```luau
function Status(self, plugin: string?): {[string]: any}?
```

The plugin as /plugins lists it (Status, Origin, Restarts, Code...). `plugin` names another plugin H7Test.new loaded (Plugins), by its manifest name.

Since 2.0. `plugin` since 3.0.

### `H7TestHarness:Log`

```luau
function Log(self, plugin: string?): {string}
```

The plugin's log lines ("warn: ..."). `plugin` names another plugin H7Test.new loaded (Plugins), by its manifest name.

Since 2.0. `plugin` since 3.0.

### `H7TestHarness:Notices`

```luau
function Notices(self): {H7TestNotice}
```

The notices H7 raised about the plugin.

Since 2.0.

### `H7TestHarness:Reload`

```luau
function Reload(self): ()
```

Reload the plugin, as /plugin reload does.

Since 2.0.

### `H7TestHarness:SetSetting`

```luau
function SetSetting(self, key: string, value: any): ()
```

Save a setting as the person does (nil removes it). Before Start it is saved when the plugin starts; after, the plugin gets the new value and Settings.Changed fires.

Since 2.0.

```luau
function SetSetting(self, key: string, value: any, folder: string?): ()
```

Settings, as config.toml would set them; with folder, as that folder's .h7/config.toml would (Settings:For).

Since 2.0.

### `H7TestHarness:Options`

```luau
function Options(self): {H7TestOption}
```

The plugin's settings as clients list them, with their saved values.

Since 2.0.

### `H7TestHarness:Press`

```luau
function Press(self, mount: string, path: string | number): boolean
```

Press the node at path of a mount ("1.0"; a panel "panel.<id>" takes its element's index) as the spec's window would, through plugin.ui_event: whether a handler ran. A node with no press raises h7/plugin_ui_unknown.

Since 3.0.

### `H7TestHarness:Change`

```luau
function Change(self, mount: string, path: string | number, value: string): boolean
```

Type value into the input at path, as Press does.

Since 3.0.

### `H7TestHarness:Submit`

```luau
function Submit(self, mount: string, path: string | number): boolean
```

Submit the input or form at path, as Press does.

Since 3.0.

### `H7TestHarness:Intents`

```luau
function Intents(self): {H7TestIntent}
```

Every intent the plugin sent, oldest first: those its replies carried and those it sent on its own. Each is an Intent (Kind, From, View, Ask, Reply, Note, Request) with To: "window" (the spec's window), "all", or "default" (no caller).

Since 3.0.

### `H7TestHarness:Replies`

```luau
function Replies(self): {H7TestReply}
```

The replies the person read, oldest first: Text, Tone, Code, Next, the Request a later reply answers, and To.

Since 3.0.

### `H7TestHarness:Answer`

```luau
function Answer(self, prompt: string | H7TestIntent, value: string | { string }): ()
```

Answer an open ask as the person: its prompt address, or the ask intent from Intents. value is "yes" or "no" for a confirm, a choice's Id for a pick, the text for a text, and a list of Ids for a multi (sent as the JSON list a window sends). An ask that is not open raises an error. An answer the server refuses, off the ask's Pattern or not a list of its choices, raises h7/gateway_bad_request and the ask stays open.

Since 3.0.

### `H7TestHarness:Page`

```luau
function Page(self, prompt: string | H7TestIntent, query: string?, page: number?): { Choices: { { Id: string, Label: string, Detail: string? } }, More: boolean }
```

One page of a paged ask, as the spec's window asks for it: the ask's Source runs with query (default "") and page (default 1, the first). An ask that is not open, or has no Source, raises h7/prompt_unknown; a Source that fails raises h7/plugin_error.

Since 3.0.

### `H7TestHarness:Complete`

```luau
function Complete(self, command: string, arg: string, partial: string?, thread: string?): { { Id: string, Label: string, Detail: string? } }
```

One argument's completions, as the spec's window asks for them through plugin.complete: the completer Input:Complete registered for command runs with arg, partial (default "") and thread. A command with no completer gives none; a completer that fails raises h7/plugin_error.

Since 3.0.

### `H7TestHarness:Close`

```luau
function Close(self, view: string | H7TestView): ()
```

Close a view as the person does (esc): one of the plugin's mounts by id ("panel.<id>" for a panel), or a View from Intents. Its OnClose runs.

Since 3.0.

### `H7TestHarness:EndSession`

```luau
function EndSession(self): ()
```

End the spec's window's session: the mounts only it drew go and run OnClose, and the asks shown there end as declined. The next command, key or UI event comes from a new window.

Since 3.0.

### `H7TestHarness:Workspace`

```luau
function Workspace(self, path: string, level: "read" | "write"): ()
```

A workspace at path, as the person's workspace book holds one: the plugin's calls into folders below it go through. "read" lets it read there only; "write" lets it change files too, once it has the consent for a scope that writes (Consent). With none, every workspace call is refused h7/no_workspace, as in H7.

Since 3.0.

### `H7TestHarness:Consent`

```luau
function Consent(self, scope: string, yes: boolean): ()
```

The person's answer when the plugin asks for scope ("exec:run", "files:write"): true is yes. A scope the spec does not give is declined, and the call that asked is refused h7/consent_needed.

Since 3.0.

### `H7TestHarness:LastRefusal`

```luau
function LastRefusal(self): H7TestRefusal?
```

The last of the plugin's calls H7 refused, or nil. Only the plugin under test's, as Refused.

Since 3.0.

### `H7TestHarness:ExpectRefusal`

```luau
function ExpectRefusal(self, code: string, fn: () -> ()): H7TestRefusal
```

Run fn, in whose steps the plugin's calls may be refused with code: those do not fail the spec, and at least one must come. Gives the first of them. Any other refusal fails the spec at its step, and so does any refusal of another plugin H7Test.new loaded.

Since 3.0.

### `H7TestHarness:Effects`

```luau
function Effects(self): {H7TestEffect}
```

In a dry run (H7Test.new({ Dry = true })), every call H7 held back, oldest first. A read (no workspace write, no tokens spent, nothing spawned, and a basic or read scope that is not sensitive) goes through; any other call gets an empty success and is listed here, or is refused when the grant does not hold its scope. Method is <service>.<call> (plugin.invoke for another plugin's export), Args the call's arguments as JSON with secrets hidden, At the clock in Unix ms. Raises when the H7Test is not dry.

Since 3.1.

### `H7TestHarness.Clock`

```luau
Clock: FakeClock
```

Since 2.0.

### `H7TestHarness.Model`

```luau
Model: ModelMock
```

Since 2.0.

### `H7TestHarness.Clipboard`

```luau
Clipboard: ClipboardMock
```

Since 2.0.

### `H7TestHarness.Exec`

```luau
Exec: ExecMock
```

Since 2.0.

### `H7TestHarness.Fs`

```luau
Fs: {SetFile: (self: any, path: string, text: string?) -> (), File: (self: any, path: string) -> string?}
```

The files Fs sees: an in-memory tree, with H7's rules (apis/fs): the read and write paths plugin.toml lists, $workspace as the live threads' Cwd, $data at `<Home>/plugin-data/<name>/files` and $home as the folder that holds Home (h7:About; /home/tester by default). H7's home but $data, the agents' folders in $home and, for Write, the protected names (.git, .claude, .mcp.json...) are refused as in H7: Write gives (false, { code = "h7/fs_denied" }), Read nil, Exists false. SetFile puts a file in the tree (nil text removes it; its folders exist while it does); File gives a file's text as SetFile or the plugin's Fs:Write left it, or nil. Either path may start with $data or $home.

Since 2.0.

### `H7TestHarness.Net`

```luau
Net: NetMock
```

Since 2.0.

### `H7TestHarness.Git`

```luau
Git: GitMock
```

Since 2.0.

### `H7TestHarness.Theme`

```luau
Theme: ThemeMock
```

Since 2.0.

### `H7TestHarness.Chat`

```luau
Chat: ChatMock
```

Since 2.0.

### `H7TestHarness.History`

```luau
History: HistoryMock
```

Since 2.0.

### `H7TestHarness.Backends`

```luau
Backends: BackendsMock
```

Since 2.0.

### `H7TestHarness.Plugins`

```luau
Plugins: PluginsMock
```

Since 2.0.

### `H7TestHarness.Agents`

```luau
Agents: AgentsMock
```

Since 2.0.

### `H7TestHarness.Logs`

```luau
Logs: {string}
```

Log lines and problems the plugin wrote.

Since 2.0.

### `H7TestHarness.Problems`

```luau
Problems: {string}
```

Since 2.0.

### `H7TestHarness.Notes`

```luau
Notes: {Note}
```

OS notifications sent.

Since 2.0.

### `H7TestHarness.Presence`

```luau
Presence: PresenceMock
```

The Presence mock.

Since 2.0.

### `H7TestHarness:SetSecret`

```luau
function SetSecret(self, key: string, value: string?): ()
```

A secret setting's value, as the user would enter it (nil unsets it). Secrets:Get then gives a Secret, never the value, and Net sends the value (wrapped by Format) only to the hosts the setting lists, as H7 does: an unset secret or one with no hosts fails the request with h7/bad_argument, another host with h7/perm_denied. Calls keeps the Secret, which prints as Secret(<key>).

Since 2.0.

### `H7TestHarness:Session`

```luau
function Session(self, spec: FakeSessionSpec): FakeSession
```

Since 2.0.

### `H7TestHarness:Window`

```luau
function Window(self, spec: {Columns: number?, Rows: number?, Session: Session?}?): FakeWindow
```

Since 2.0.

### `H7TestHarness:Fire`

```luau
function Fire(self, signal: string, ...: any): ()
```

Fire a service signal: h:Fire("Sessions.TurnEnded", s, { IsError = false, ... }). Runs the handlers and every task they start until all are done or parked on the clock; mock futures (Model, Exec, Net, Git) resolve at once. Sessions.ToolCalled/ThinkingFinished/TextFinished/UserSent also add the row to the thread's fake transcript; Sessions.Closed takes the thread out of Sessions.All.

Since 2.0.

### `H7TestHarness:Approval`

```luau
function Approval(self, session: Session, spec: FakeApprovalSpec?): PendingApproval
```

Add a request to Approvals.Pending and fire Approvals.Requested.

Since 2.0.

### `H7TestHarness:SeeApproval`

```luau
function SeeApproval(self, approval: PendingApproval): ()
```

Mark a pending approval Seen, as a window showing it on screen does.

Since 2.0.

### `H7TestHarness:ResolveApproval`

```luau
function ResolveApproval(self, approval: PendingApproval, how: ("allowed" | "denied" | "cancelled")?): ()
```

Take it out of Approvals.Pending and fire Approvals.Resolved.

Since 2.0.

### `H7TestHarness:RenameAsUser`

```luau
function RenameAsUser(self, session: Session, name: string): ()
```

Rename a chat as the user would (Chat NamedBy = "user").

Since 2.0.

### `H7TestHarness:Start`

```luau
function Start(self): ()
```

Start the plugin host with the plugin: an eager plugin loads now, a lazy one on its triggers, as in H7.

Since 2.0.

### `H7TestHarness:Restart`

```luau
function Restart(self): ()
```

Unload and load again with the same store contents (tests persistence and migrations).

Since 2.0.

### `H7TestHarness:NameOf`

```luau
function NameOf(self, session: Session): string?
```

The chat names set through Chat:Rename, by session id.

Since 2.0.

### `H7TestHarness:PinnedOf`

```luau
function PinnedOf(self, session: Session): boolean
```

Whether Chat:Pin pinned the thread's chat.

Since 2.0.

### `H7TestHarness:Store`

```luau
function Store(self, name: string): {[string]: any}
```

A store's raw contents: by key, or for a record store by target (a thread's chat id, a folder path, "").

Since 2.0.

### `H7TestHarness:SetStore`

```luau
function SetStore(self, name: string, version: number, contents: {[string]: any}?): ()
```

Seed a store as an older version wrote it (its contents as Store gives them), to test migrations: the plugin's first read runs its Storage:Migrate steps from that version.

Since 2.0.

### `H7TestHarness:Grant`

```luau
function Grant(self, scope: string): ()
```

Grant a scope the manifest declares ("fs.write", "net.hosts"), as the user's consent would. A bare service key ("net") means the service itself and every scope of it the manifest declares. Every declared scope starts granted. A scope the manifest does not declare raises an error naming it.

Since 2.0.

### `H7TestHarness:Deny`

```luau
function Deny(self, scope: string): ()
```

Refuse one of a service's parameters ("fs.write", "net.hosts"), as a user who declined it. As in H7, a declined parameter leaves its whole service out: GetService fails with h7/service_undeclared. A bare service key ("net") refuses the whole service, as a user who declined it. Call it before Start (or Restart). A named scope ("history.read") is declined as in H7: the service stays and what needs the scope fails with h7/scope_denied, unless another granted scope implies it. Only History's mock checks named scopes yet; a scope of another service raises.

Since 2.0.

### `H7TestHarness:Approve`

```luau
function Approve(self, req: ApprovalRequest): Verdict?
```

Ask this plugin's narrower (Approvals:Narrow) about req, as core does before it shows a prompt. nil: no narrower, or it passed. An error or an overrun in the narrower gives { Verdict = "ask" }, as in H7. The verdict is what the gate takes: a deny's Reason trimmed and cut to 500 characters ("no reason given" when empty), and an Offer only of the scopes req.Offer holds.

Since 2.0.

### `H7TestHarness:Narrowing`

```luau
function Narrowing(self): boolean
```

Whether this plugin has a narrower set now (Approvals:Narrow, not yet removed).

Since 2.0.

### `H7TestHarness:Bind`

```luau
function Bind(self, action: string, keys: {string}): ()
```

Bind keys to an action id ("agents.threads"), as config.toml [keys] or the plugin that declares it would: Input:KeysFor gives them. An empty list unbinds it. An action with no Bind has the keys this plugin's own Input:Map gave it.

Since 2.0.

### `H7TestHarness:Provide`

```luau
function Provide(self, plugin: string, api: {}): ()
```

Stand in for a dependency: Plugins:Get(plugin) returns api, passed as Export's would be (its functions return Futures to the caller). A dependency with no Provide acts as one that is not installed.

Since 2.0.

### `H7TestHarness:Exported`

```luau
function Exported(self): any
```

What this plugin gave Plugins:Export, as a consumer gets it: its functions return Futures, its live values stay live.

Since 2.0.

### `H7TestHarness:SetAbout`

```luau
function SetAbout(self, fields: {[string]: any}): ()
```

What h7:About() returns: these fields over the test defaults (Version "0.5.0-test", Os "linux", Home "/home/tester/.h7"...).

Since 2.0.

### `H7TestHarness:SetReduced`

```luau
function SetReduced(self, on: boolean): ()
```

Theme.Reduced: the user asked for reduced motion (false at first).

Since 2.0.

### `H7TestHarness:WorkingWords`

```luau
function WorkingWords(self): ({string}?, WorkingWordsOptions?)
```

The words UI:SetWorkingWords set last (nil if none), and its options.

Since 2.0.

## Globals

### `describe`

```luau
declare function describe(name: string, body: () -> ()): ()
```

### `it`

```luau
declare function it(name: string, body: () -> ()): ()
```

### `beforeEach`

```luau
declare function beforeEach(body: () -> ()): ()
```

### `expect`

```luau
declare function expect(value: any, ...: any): Expectation
```

Extra arguments are ignored, so expect(string.find(s, "x")) checks the first value a call returns.

### `H7Test`

```luau
declare H7Test: {new: (opts: {Now: number?, Plugins: {string}?, Dry: boolean?}?) -> H7TestHarness, Error: (code: string, message: string?, next: string?) -> H7TestError}
```

`new` makes a fake H7 for the plugin under test. `opts.Now` is the Unix ms its clock starts at. `opts.Plugins` names other plugins to load beside it, such as `{ "provider" }`: each loads with its own grant from its own manifest, as H7 loads it, so `Plugins:Get` and the calls between them go the real way, and a call of theirs that H7 refuses fails the spec as one of the plugin's would. A name is a folder next to the plugin under test (fixture plugins sit side by side), else one of the repo's `plugins/`. The plugin under test always loads, and the other methods act on it; Status and Log take another's name. `opts.Dry` runs the plugin under test dry (see Effects). Since 3.0; Dry since 3.1.

## Types

### `Expectation`

```luau
export type Expectation = {
	toBe: (self: Expectation, expected: any) -> (),
	--- Deep equality for tables.
	toEqual: (self: Expectation, expected: any) -> (),
	toMatch: (self: Expectation, pattern: string) -> (),
	toContain: (self: Expectation, part: any) -> (),
	toBeNil: (self: Expectation) -> (),
	toBeTruthy: (self: Expectation) -> (),
	toThrow: (self: Expectation, code: string?) -> (),
	--- 0.5. H7 0.6 has no snapshots: it raises an error.
	toMatchSnapshot: (self: Expectation, name: string) -> (),
	never: Expectation,
}
```

Since 2.0.

### `FakeSessionSpec`

```luau
export type FakeSessionSpec = {
	Cwd: string,
	Id: string?,
	--- The chat's id (default "chat-<n>"). false: a new thread whose agent
	--- has not started, so it has no chat yet.
	ChatId: (string | false)?,
	Title: string?,
	Name: string?,
	Model: string?,
	Mode: string?,
	State: SessionState?,
	Backend: string?,
	--- A thread a plugin started (Agents:Start).
	Background: BackgroundInfo?,
	--- The stored transcript Chat:Transcript returns.
	Transcript: { Entry }?,
}
```

A thread under test: a real Session handle whose values the test sets.

Since 2.0.

### `FakeSession`

```luau
export type FakeSession = Session & {
	--- Set a live field: s:Set("State", "busy").
	Set: (self: FakeSession, field: string, value: any) -> (),
	--- What plugins sent with Send/Steer, in order.
	Sent: { string },
	--- The backends plugins changed it to with Swap, in order.
	Swaps: { string },
	--- The chips on the thread (Prompt:Attach), oldest first. Send takes the
	--- ones not Sticky, as a message does in H7.
	Chips: { Block },
	--- Add a subagent (Agents mock); returns it, with settable values.
	AddAgent: (self: FakeSession, spec: { Id: string, Name: string, State: SubagentState?, Todo: string? }) -> FakeSubagent,
	--- Close the thread, as the user would: it leaves Sessions.All (with its
	--- subagents), Sessions:Get no longer finds it, and Sessions.Closed fires.
	Close: (self: FakeSession) -> (),
}
```

Since 2.0.

### `FakeSubagent`

```luau
export type FakeSubagent = Subagent & {
	Set: (self: FakeSubagent, field: string, value: any) -> (),
	--- Take it off its thread's list (as a cleared chat drops its
	--- subagents): Agents:For and Agents:Get no longer have it.
	Remove: (self: FakeSubagent) -> (),
}
```

Since 2.0.

### `FakeWindow`

```luau
export type FakeWindow = Window & {
	--- Set it as the terminal would on losing or getting the focus
	--- (win.Focused:Set(false)); its Changed fires.
	Focused: ReadValue<boolean> & { Set: (self: any, value: boolean) -> () },
	--- Set it as the client's input reports would.
	IdleMs: ReadValue<number> & { Set: (self: any, value: number) -> () },
	--- A bar's text ("top", "status"...), segments joined as the TUI joins them.
	Bar: (self: FakeWindow, bar: BarName) -> string,
	--- The transcript as drawn, decorations included.
	Transcript: (self: FakeWindow) -> string,
	--- The top-most open float or screen, or "" if none.
	Front: (self: FakeWindow) -> string,
	--- Everything, as the TUI would lay it out.
	Screen: (self: FakeWindow) -> string,
	--- Press a key, through the keymap ("enter", "ctrl+b", "<leader>g").
	--- While a float, screen or split is open, its Keys come first; then
	--- "up", "down" and "enter" move and activate its first Table or List
	--- with a Selected value, and "esc" closes it.
	Press: (self: FakeWindow, key: string) -> (),
	--- Run a slash command as if typed.
	Command: (self: FakeWindow, line: string) -> (),
	--- Enter transcript mode with this row focused: a ChatRow.Id, so
	--- "batch:<first tool call id>" for a folded batch's own row.
	FocusRow: (self: FakeWindow, rowId: string) -> (),
	--- What OpenSession/OpenAgent/Compose did, in order: "agent <session> <id>",
	--- with " back <action>" when OpenAgent got opts.Back. SwitchBackend adds
	--- "switch <session> <backend> <new session>" and shows the new thread, a
	--- FakeSession; a backend Backends does not list, or lists as not
	--- Enabled, fails with h7/unavailable.
	Actions: { string },
	Toasts: { string },
	Resize: (self: FakeWindow, columns: number, rows: number) -> (),
	--- Run what Input:Idle set, as the window's idle key would.
	Idle: (self: FakeWindow) -> (),
	--- Type into the first visible TextField of the top-most float or
	--- screen, as the user would once it has the focus: the text goes on
	--- the end of its Value.
	Type: (self: FakeWindow, text: string) -> (),
	--- Set the Value of the visible field (TextField, NumberField, Toggle or
	--- Select) with this Label in the top-most float or screen.
	Fill: (self: FakeWindow, label: string, value: any) -> (),
	--- Submit the first visible Form of the top-most float or screen, as
	--- ctrl+s does: its OnSubmit runs.
	Submit: (self: FakeWindow) -> (),
	--- Close the window, as the user would: it leaves Windows.All, Get and
	--- Showing, Open turns false and Windows.Closed fires (as
	--- h:Fire("Windows.Closed", w) does). Ids are never reused.
	Close: (self: FakeWindow) -> (),
}
```

A window that renders to plain text (no colours), a cell per character. The test calling its methods acts as the user: OpenSession then needs no Windows scope. Plugin code gets the same window from Windows (All, Get, Showing, Focused, Opened) and from invocations, and is checked as in H7: OpenSession, OpenAgent, Compose, NewChat and Resume raise h7/scope_denied without the drive scope, OpenSession and OpenAgent take only a Session from Sessions (else h7/bad_argument), and NewChat takes only an open thread's folder, or none on a window showing a thread (else h7/unavailable). Its Session reads nil to plugin code without sessions read. Once closed, Open and Focused are false, Session reads nil to plugin code, and its methods do nothing. Windows.Focused is the window last given a Press or Command, a focused one before one set unfocused; with none given input, the one made last. IdleMs is 0 until set, and a Press or Command sets it to 0, as the window's input reports do in H7. A window made once the plugin runs fires Windows.Opened.

Since 2.0.

### `FakeClock`

```luau
export type FakeClock = {
	Now: (self: FakeClock) -> number,
	--- Move time on, running due timers and tasks in order.
	Advance: (self: FakeClock, ms: number) -> (),
}
```

Since 2.0.

### `ClipboardMock`

```luau
export type ClipboardMock = {
	--- What a read gives (nil: the clipboard is empty).
	Set: (self: ClipboardMock, text: string?) -> (),
	--- True: the window cannot copy or read, as one without OSC 52 or a
	--- system clipboard: Copy gives false and Read nil. False undoes it.
	Refuse: (self: ClipboardMock, on: boolean) -> (),
	--- The texts copied, in order (not those refused).
	Copied: { string },
}
```

The clipboard of every FakeWindow. Clipboard:Copy adds to Copied, and the text becomes what a read gives; over 1 MiB it fails with h7/bad_argument, and with no window it gives false. Clipboard:Read gives the text only in the Run of a key or command the test pressed (FakeWindow:Press or Command) in that window, before the Run returns; anywhere else (an IdleSpec.Run, a task, a Then) it gives nil at once, as in H7. As in H7 the window answers Copy and that Read later, so a Run takes the answer with Then: a Run is called, not run as a task, and its Await raises h7/not_async. Without the read scope Read raises h7/scope_denied. A value that is not a Window raises h7/bad_argument.

Since 2.0.

### `ModelMock`

```luau
export type ModelMock = {
	--- Answer every Complete with fn's result: a string is the answer's
	--- text (or, after "!", an h7/model_failed message); an Answer gives
	--- its fields (Model defaults to the spec's, else "haiku"); an H7Error
	--- makes Complete fail with it (h7/model_timeout, h7/too_many,
	--- h7/limited...). Before fn runs, a spec H7 refuses fails with
	--- h7/model_invalid, as in H7 (a blank Prompt, a bad Model, MaxTokens
	--- or TimeoutMs, a Backend other than "claude"). With no Reply set,
	--- Complete fails with h7/model_failed.
	Reply: (self: ModelMock, fn: (spec: CompleteSpec) -> string | Answer | H7Error) -> (),
	--- What Model:List gives (default none); a ReadValue already read
	--- changes too.
	SetModels: (self: ModelMock, models: { ModelInfo }) -> (),
	--- Every Complete call, refused ones too.
	Calls: { CompleteSpec },
}
```

Since 2.0.

### `ExecMock`

```luau
export type ExecMock = {
	--- What Run returns for program (and args, if given; nil matches any).
	--- An H7Error makes Run fail with it (h7/exec_not_found,
	--- h7/exec_timeout...). An unstubbed program fails with
	--- h7/exec_not_found. Exec:Has is true only for a stubbed program
	--- whose stub is not h7/exec_not_found. A function result is called
	--- with the RunSpec and returns the RunResult or H7Error. Run checks
	--- the RunSpec as H7 does: what H7 throws it throws, and a refused Env
	--- variable, a wrong TimeoutMs or Cwd fails the same way.
	Stub: (
		self: ExecMock,
		program: string,
		args: { string }?,
		result: RunResult | H7Error | (RunSpec) -> RunResult | H7Error
	) -> (),
	Calls: { RunSpec },
}
```

Since 2.0.

### `NetMock`

```luau
export type NetMock = {
	--- What a request to url returns: Headers default to {} (give names in
	--- lowercase, as H7 does), Url to url. method (default: any) lets a GET
	--- and a POST to one url answer differently. An H7Error makes the
	--- request fail with it (h7/net_timeout, h7/net_failed...). An unstubbed
	--- url fails with h7/net_failed.
	Stub: (
		self: NetMock,
		url: string,
		response: { Status: number, Body: string, Headers: { [string]: string }? } | H7Error,
		method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?
	) -> (),
	Calls: { Request },
}
```

Since 2.0.

### `HistoryMock`

```luau
export type HistoryMock = {
	--- What History:Usage returns. A row may add AtMs (Unix ms) to test
	--- SinceMs: Usage leaves out a row with AtMs before it, and drops AtMs.
	SetUsage: (self: HistoryMock, rows: { UsageRow }) -> (),
	--- What History:PluginUsage returns, filtered the same way.
	SetPluginUsage: (self: HistoryMock, rows: { PluginUsageRow }) -> (),
	--- What Scan lists, in any order: it sorts them by Backend, then ChatId,
	--- 200 a batch. Backend defaults to "claude", Cwd and Title to "",
	--- UpdatedAtMs to 0. Scan and Read need the read scope, Usage and
	--- PluginUsage need usage (read implies it); see H7Test:Deny.
	SetChats: (
		self: HistoryMock,
		chats: { { ChatId: string, Backend: string?, Cwd: string?, Title: string?, UpdatedAtMs: number? } }
	) -> (),
	--- What Read returns for chatId, oldest first; Read keeps the newest
	--- limit (default 500, at most 5000). nil clears them. Read of a chat
	--- with no entries and not in SetChats fails with h7/not_found; one
	--- only in SetChats gives {}.
	SetEntries: (self: HistoryMock, chatId: string, entries: { Entry }?) -> (),
	--- The methods called, in order: "Usage", "PluginUsage", "Scan", "Read".
	Calls: { string },
}
```

Since 2.0.

### `GitMock`

```luau
export type GitMock = {
	--- Set the status Git:Watch/Status return for folder (nil: not a repo).
	SetStatus: (self: GitMock, folder: string, status: GitStatus?) -> (),
	--- Set the worktrees of the repository at repo: Git:Worktrees for any
	--- folder in one of them gives this list, and the write calls change it
	--- (AddWorktree adds a clean one; RemoveWorktree refuses a Dirty one
	--- with h7/git_dirty; PruneWorktrees drops the Prunable ones). Both
	--- check Git.d.luau's worktree roots: $workspace, <MainRoot>.worktrees/,
	--- $data (<Home>/plugin-data/<name>/files) and the `dir` setting.
	SetWorktrees: (self: GitMock, repo: string, trees: { Worktree }) -> (),
	--- The next call of a write method ("AddWorktree", "RemoveWorktree",
	--- "PruneWorktrees", "DeleteBranch", "Fetch") fails with err.
	Fail: (self: GitMock, method: string, err: H7Error) -> (),
	--- The write calls, in order: "add <folder> <branch> <path> [from]",
	--- "remove <folder> <path>", "prune <folder>", "delete <folder>
	--- <branch> [force]", "fetch <folder> [remote]".
	Calls: { string },
}
```

Since 2.0.

### `ChatMock`

```luau
export type ChatMock = {
	--- Each Chat:Fork: the thread forked, the new one, its name, AtEntry
	--- and how many entries it got.
	Forks: { { From: string, To: string, Name: string, AtEntry: string?, Entries: number } },
}
```

Since 2.0.

### `AgentsMock`

```luau
export type AgentsMock = {
	--- Each Agents:Start spec, in order. A started thread is a FakeSession.
	Started: { StartSpec },
	--- The threads Start made, in order, to Fire their signals on.
	Threads: { FakeSession },
	--- Every Start fails with err from now on; nil starts threads again.
	Fail: (self: AgentsMock, err: H7Error?) -> (),
}
```

Since 2.0.

### `ThemeMock`

```luau
export type ThemeMock = {
	Palettes: { [string]: Palette },
	Current: string?,
	Motion: MotionSpec?,
	--- The client asks for reduced motion (Theme.Reduced follows).
	SetClientReduced: (self: ThemeMock, reduced: boolean) -> (),
}
```

What the plugin did with Theme. Palettes and Motion are what it passed to Register and SetMotion; Current is the name it last passed to Use.

Since 2.0.

### `PresenceMock`

```luau
export type PresenceMock = {
	--- What the provider shows now: nil once cleared or disconnected.
	Activity: Activity?,
	--- Every Set (its Activity) and Clear ("clear"), in order.
	Sent: { Activity | "clear" },
	--- Each Connect's options, in order.
	Connects: { { Provider: string, AppId: string? } },
	--- Set every connection's Status, as the provider would. It starts
	--- "off", as H7's does before anything is shown.
	SetStatus: (self: PresenceMock, state: "connecting" | "connected" | "unavailable" | "off", detail: string?) -> (),
}
```

One slot per plugin, as in H7: a new Connect retires the older connection (its Set, Clear and Remove then do nothing). Set checks the Activity as H7 does. The 4 s gap between updates is left out.

Since 2.0.

### `FakeApprovalSpec`

```luau
export type FakeApprovalSpec = {
	Id: string?,
	Tool: { Name: string?, Kind: ToolKind?, Verb: string?, Target: string?, Subjects: { string }?, Input: any? }?,
	AgentId: string?,
	Seen: boolean?,
}
```

An approval the test made with h:Approval: its Tool fields default to a Bash call ("run", "Run").

Since 2.0.

### `BackendsMock`

```luau
export type BackendsMock = {
	--- Add a backend, or replace the one with its Id. Claude Code ("claude")
	--- is there from the start, with the models, modes and efforts H7's
	--- catalog gives it.
	Set: (self: BackendsMock, info: BackendInfo) -> (),
	--- What Backends:Usage gives for a backend: nil (as from the start) if
	--- nothing is known, a text to fail with h7/unavailable saying it.
	SetUsage: (self: BackendsMock, id: string, usage: (UsageLimits | string)?) -> (),
}
```

Since 2.0.

### `PluginsMock`

```luau
export type PluginsMock = {
	--- What Plugins.All lists: every installed plugin.
	Set: (self: PluginsMock, plugins: { PluginInfo }) -> (),
	--- What Plugins:Registry returns. An H7Error makes it fail with it.
	SetRegistry: (self: PluginsMock, entries: { RegistryEntry } | H7Error) -> (),
	--- True: Plugins:Registry waits, each read keeping the registry as it
	--- was when asked. False answers every read that waits.
	HoldRegistry: (self: PluginsMock, on: boolean) -> (),
	--- True: Plugins:Health waits, each read keeping the checks as they
	--- were when asked. False answers every read that waits, the newest
	--- first, so the oldest answer lands last.
	HoldHealth: (self: PluginsMock, on: boolean) -> (),
	--- Move the newest Job for name on to step; err is its Error for
	--- "failed". Every Job starts at "fetching". "done" resolves Done true,
	--- and a removed plugin leaves All; "failed" and "declined" resolve it
	--- false.
	Step: (self: PluginsMock, name: string, step: string, err: string?) -> (),
	--- What Plugins:Detail returns for name, at any version. An H7Error
	--- makes it fail with it; a name with none fails h7/plugin_unknown.
	SetDetail: (self: PluginsMock, name: string, detail: PluginDetail | H7Error) -> (),
	--- What Plugins:Health returns for name (default: no checks). An
	--- H7Error makes it fail with it.
	SetHealth: (self: PluginsMock, name: string, checks: { HealthCheck } | H7Error) -> (),
	--- What Plugins:Costs holds, by plugin name.
	SetCosts: (self: PluginsMock, costs: { [string]: PluginCost }) -> (),
	--- Every plugin's log lines, in any order: Plugins:Log sorts them newest
	--- first and narrows them by its query.
	SetLog: (self: PluginsMock, lines: { LogEntry }) -> (),
	--- What Plugins:SettingsOf holds for name. SaveSettings fails with
	--- h7/stale_form unless its rev is the form's Rev, and with
	--- h7/setting_invalid when a value's type is not its field's (a list's
	--- items checked by Item.Type); otherwise it sets each value (removing
	--- one equal to its default, and each key in reset) and changes the Rev.
	SetSettings: (self: PluginsMock, name: string, form: SettingsForm) -> (),
	--- What Plugins:KeysOf holds for name; each binding's Keys here are the
	--- plugin's defaults. Rebind sets an action's Keys ({} unbinds) and its
	--- Source "user"; nil puts the defaults back, with Source "default".
	SetKeys: (self: PluginsMock, name: string, bindings: { Binding }) -> (),
	--- What Plugins:Grants holds for name. Revoke removes the rule, or
	--- fails with h7/grant_unknown.
	SetGrants: (self: PluginsMock, name: string, grants: { InstallGrant }) -> (),
	--- The next call of method ("Rebind" or "Revoke") fails with err. The
	--- call is still recorded in Calls.
	Fail: (self: PluginsMock, method: string, err: H7Error) -> (),
	--- Serve the members as an H7 that does not wire them yet: reading or
	--- calling one throws h7/unavailable, as H7 0.5.0 does for its preview
	--- members ("Registry", "Detail", "SettingsOf", "SaveSettings",
	--- "KeysOf", "Rebind", "Grants", "Revoke"). An empty list serves them
	--- all again.
	Unavailable: (self: PluginsMock, members: { string }) -> (),
	--- What the plugin asked, in order: "Enable git false", "Install x",
	--- "Update x", "Update" (all: a Job for each registry entry whose
	--- version is newer than the installed one, by semver), "Remove x",
	--- "Reload x", "Health x", "Detail x <version>" (no version when
	--- nil), "SaveSettings x a=1 b=on <rev>" (keys
	--- sorted, a list joined by commas, reset keys as -key), "Rebind
	--- x.action ctrl+g" ("none" for {}, "default" for nil) and "Revoke x
	--- <rule>". Enable sets the plugin's State to "loaded" or "disabled";
	--- Reload resolves true.
	Calls: { string },
}
```

The manage half of the Plugins mock.

Since 2.0.

### `WorkspaceMock`

```luau
export type WorkspaceMock = {
	--- Whether the user trusted folder (and the folders below it; the
	--- nearest one set wins). A folder never set is trusted.
	SetTrusted: (self: WorkspaceMock, folder: string, trusted: boolean) -> (),
	--- Put a file or folder at path for Workspace:FindUp to find (false
	--- takes it away). FindUp sees nothing else.
	SetFile: (self: WorkspaceMock, path: string, present: boolean?) -> (),
}
```

The Workspace mock. It counts every thread the test made, dormant ones too ("ended" stands for a closed one); Folders are sorted by Key. Key follows h7:About's Os ("windows": backslashes, lower case; else the path as given, case kept), so compare Keys with each other, never with a literal. Describe, FindUp and Inside check their arguments as H7 does. Without sessions read, Folder.Sessions holds read-only tables with only an Id, as in H7.

Since 2.0.

### `H7TestError`

```luau
export type H7TestError = { code: string, message: string, next: string }
```

What a stub returns to fail the call it answers: H7Test.Error(code).

Since 2.0.

### `H7TestCall`

```luau
export type H7TestCall = { Service: string, Method: string, From: string, Args: { [string]: any } }
```

A call a fake service got: its arguments by field (`{ SinceDay = ... }`).

Since 2.0.

### `H7TestRefusal`

```luau
export type H7TestRefusal = { To: string, Action: string, Tool: string, Code: string, From: string }
```

A call of the plugin's that H7 refused: by the Warden, by the service, or for want of consent. Tool is the tool it needed ("git:read"), Action the same as the Warden's audit names it ("tool:git:read"), To the service's address, From the plugin's address.

Since 2.0. From since 3.0.

### `H7TestEffect`

```luau
export type H7TestEffect = { Method: string, Args: string, At: number }
```

A call a dry run held back: what the plugin tried.

Since 3.1.

### `H7TestNotice`

```luau
export type H7TestNotice = { Code: string, Detail: string }
```

A notice H7 raised about the plugin.

Since 2.0.

### `H7TestPanel`

```luau
export type H7TestPanel = { Title: string?, Elements: { { [string]: any } } }
```

A panel (spec 9.6) as clients see it: the listed screen mount "panel.<id>". Each element is its node (see H7TestMount) with Id and Kind ("text", "list", "table", "progress", "form" or "button"); a button's words are its Label.

Since 2.0.

### `H7TestMount`

```luau
export type H7TestMount = {
	Slot: string?,
	Show: string?,
	Title: string,
	Order: number,
	Target: string,
	At: number,
	Problem: string,
	Nodes: { { [string]: any } },
}
```

A plugin UI mount (spec 9.6) as clients see it. Slot and Show are names ("sidebar", "listed"; Show nil when not set); Problem is why the latest draw failed, "" when it drew; Nodes is the tree in pre-order, each node with Path, Depth, Component ("text"), Text, Tone, Motion, Events and the rest of its component's fields.

Since 2.0.

### `H7TestAccent`

```luau
export type H7TestAccent = {
	Kind: string?,
	Label: string,
	Colors: { { Tone: string, Color: string } },
	Words: { string },
}
```

A palette or words accent (spec 9.6) as clients see it. Kind is "palette" or "words"; each colour is { Tone, Color }.

Since 2.0.

### `H7TestOption`

```luau
export type H7TestOption = {
	Id: string,
	Label: string,
	Help: string,
	Kind: string,
	Choices: { { Value: string, Label: string, Help: string } },
	Value: string?,
	Default: string?,
	Enabled: boolean,
}
```

One of the plugin's settings as clients list it: a catalog Option. Kind is "toggle", "number", "text" or "choice"; Value and Default are strings ("true", "15", the text or the choice).

Since 2.0.

### `H7TestIntent`

```luau
export type H7TestIntent = {
	Id: string,
	Kind: string,
	From: string,
	View: H7TestView?,
	Ask: {
		Prompt: string,
		Form: string,
		Question: string,
		Choices: { { Id: string, Label: string, Detail: string? } },
		Default: string?,
		Placeholder: string?,
		TimeoutMs: number?,
	}?,
	Reply: { Text: string, Tone: string, Code: string?, Next: string? }?,
	Note: { Text: string, Tone: string, TtlMs: number, Group: string? }?,
	Request: string?,
	SentMs: number,
	To: string,
}
```

An intent the plugin sent. Kind is "open", "focus", "close", "ask", "reply" or "notify", and the one field it needs is set (View, Ask, Reply or Note). From is "plugin:<name>". To is "window" (the spec's window), "all" or "default" (no caller).

Since 3.0.

### `H7TestReply`

```luau
export type H7TestReply = {
	Text: string,
	Tone: string,
	Code: string?,
	Next: string?,
	Request: string?,
	To: string,
}
```

A reply as the person read it. Tone is "normal", "ok", "warn" or "error"; Code is its h7/ error code. Request is the commands.run request a later reply answers; To is where it went, as in H7TestIntent.

Since 3.0.

### `H7TestView`

```luau
export type H7TestView = {
	Kind: string,
	Plugin: string?,
	Mount: string?,
	Thread: string?,
	Option: string?,
	PluginLog: string?,
}
```

A view an intent names, as the person's window gets it. Kind is "mount", "thread", "picker", "settings", "plugins", "help" or "log"; the other fields are set as the kind needs them.

Since 3.0.
