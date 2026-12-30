//! The error registry: every code H7 can show, with its title, default
//! next step and docs. The schema declares errors (spec 9.1, 10.2); the
//! generator (Plan 5) emits one `&'static [ErrorSpec]` per schema, and the
//! server installs `BUILTIN` plus those parts at start.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::{Code, Coded, H7Error};

/// One declared error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorSpec {
    pub code: Code,
    /// Short title for docs and help.
    pub title: &'static str,
    /// The default next step; `{hole}`s are filled by [`ErrorSpec::next_with`].
    pub next: &'static str,
    /// Longer explanation for the docs.
    pub doc: &'static str,
}

impl ErrorSpec {
    /// `next` with each `{key}` replaced by its value, in one pass: a
    /// value is never filled again, and a hole with no value stays as
    /// written.
    pub fn next_with(&self, args: &[(&str, &str)]) -> String {
        let mut out = String::with_capacity(self.next.len());
        let mut rest = self.next;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let value = after.find('}').and_then(|close| {
                let key = &after[..close];
                args.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v, close))
            });
            match value {
                Some((value, close)) => {
                    out.push_str(value);
                    rest = &after[close + 1..];
                }
                None => {
                    out.push('{');
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// An error with this code and its filled next step.
    pub fn error(&self, message: impl Into<String>, args: &[(&str, &str)]) -> H7Error {
        let error = H7Error::new(self.code, message);
        if self.next.is_empty() {
            error
        } else {
            error.with_next(self.next_with(args))
        }
    }
}

pub const REGISTRY_INVALID: Code = Code::new("h7/registry_invalid");

/// `h7/internal`: a state H7 should never reach.
pub const INTERNAL: Code = Code::new("h7/internal");

/// H7's own base errors, until the generator emits the schema's list.
///
/// The first entries are this plan's (plan 11a Decision 8). The rest are the
/// codes other 0.6 core crates already use, grouped by crate; any new
/// `h7/...` code in the core needs its spec here (h7-lints checks it).
pub const BUILTIN: &[ErrorSpec] = &[
    ErrorSpec {
        code: INTERNAL,
        title: "Something inside H7 failed",
        next: "it was logged; h7 bug --with-log reports it",
        doc: "A state H7 should never reach. It is a bug in H7, not in your setup.",
    },
    // The service runtime's codes (h7_services_gen::ir::BUILTIN_ERRORS):
    // every service call can end in one, so no schema declares them.
    ErrorSpec {
        code: Code::new("h7/bad_argument"),
        title: "a Luau argument has the wrong type",
        next: "check the argument against the service's .d.luau types",
        doc: "A plugin passed a Luau value that does not match the call's typed arguments.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_request"),
        title: "the call's arguments do not decode",
        next: "check the call's arguments against the service docs",
        doc: "The bytes of a call are not the request message its method declares.",
    },
    ErrorSpec {
        code: Code::new("h7/busy"),
        title: "the actor is busy",
        next: "it retries by itself after the wait it was given",
        doc: "The service's queue is full; the reply says how long to wait before retrying.",
    },
    ErrorSpec {
        code: Code::new("h7/denied"),
        title: "the grant does not allow this call",
        next: "ask for a grant with the facts the docs list for it",
        doc: "The caller's grant lacks a fact the method requires (spec 8).",
    },
    ErrorSpec {
        code: Code::new("h7/unknown_method"),
        title: "the service has no such method",
        next: "update the client, or check the method name",
        doc: "The call names a method or remote the service does not declare, often a client \
              newer or older than the server.",
    },
    ErrorSpec {
        code: Code::new("h7/config_invalid"),
        title: "config.toml has a setting H7 cannot use",
        next: "fix the setting shown, or remove it to use the default",
        doc: "A value in config.toml or an H7_LIMITS_ / H7_ISOLATION_ variable is missing its \
              table, has the wrong type, is out of range, is a malformed limits.rate entry, or \
              names an isolation level this build cannot enforce.",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_looser"),
        title: "A child asked for looser isolation than its parent",
        next: "start the child at its parent's level or stricter",
        doc: "A child thread is never looser than its parent's grant (spec 8).",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_above_max"),
        title: "Isolation stricter than isolation.max",
        next: "ask for a looser level, or raise isolation.max in config.toml",
        doc: "isolation.max is the strictest level this node allows.",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_unavailable"),
        title: "This isolation level is not built yet",
        next: "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)",
        doc: "0.6.0 enforces I0 and I1. I3 and I4 are refused with this code rather than run \
              weaker. I2 is not refused: it runs as I1 until worktrees ship, and says so with \
              h7/isolation_fell_back.",
    },
    ErrorSpec {
        code: Code::new("h7/isolation_fell_back"),
        title: "I2 runs as I1 until worktrees ship",
        next: "nothing to do to go on; ask for I1, or set isolation.swarm_workers = \"I1\", to \
               stop this notice",
        doc: "A notice, not a refusal. A thread that asks for I2 (its own worktree), as swarm \
              workers do by default (isolation.swarm_workers = \"I2\"), runs as I1 in 0.6.0: \
              its granted tools inside the workspace folder it shares with other threads, with \
              no worktree of its own. It is told once in its conversation (and its parent's, \
              for a child), as a node notice, and in server.log; every Warden audit entry for \
              its grant shows \"I2 as I1\".",
    },
    ErrorSpec {
        code: Code::new("h7/plugin_error"),
        title: "A plugin stopped",
        next: "it restarts in 30 s, or /plugin reload {name} · /plugin log {name}",
        doc: "A plugin raised an error or crashed. It restarts after 30 s, 2 min, then 10 min, \
              then stays parked until reloaded.",
    },
    ErrorSpec {
        code: Code::new("h7/task_failed"),
        title: "A spawned task raised an error without a code",
        next: "see the cause; raise h7:Error(...) for a coded error",
        doc: "Tasks:Spawn ran a function that raised a plain error. Its Future fails with this \
              code. When nothing awaits it or takes it with Then, the fault book counts it.",
    },
    ErrorSpec {
        code: Code::new("h7/too_many"),
        title: "A plugin holds too many timers, sleeps or tasks",
        next: "remove a timer or let tasks finish before starting more",
        doc: "A plugin holds at most 64 timers (Delay, Every and a pending Debounce), 256 \
              pending sleeps and 32 spawned tasks. Past that it is arming them in a loop.",
    },
    ErrorSpec {
        code: Code::new("h7/trace_setup"),
        title: "Tracing could not start",
        next: "check H7_TRACE, H7_LOG and OTEL_EXPORTER_OTLP_ENDPOINT",
        doc: "server.log could not be opened, the log filter is not valid, or an exporter \
              named in H7_TRACE could not start.",
    },
    // The server binary's codes (h7_server::error::codes).
    ErrorSpec {
        code: Code::new("h7/server_usage"),
        title: "h7-server was given arguments it does not know",
        next: "run h7-server --help for the commands",
        doc: "The server binary's command line did not parse.",
    },
    ErrorSpec {
        code: Code::new("h7/server_start"),
        title: "The server could not start",
        next: "read the cause; server.log in the home's logs folder has the details",
        doc: "A part the server needs (store, keys, wire listener, kernel) failed to open.",
    },
    ErrorSpec {
        code: Code::new("h7/server_old_home"),
        title: "The H7 0.5 files of this home could not be backed up",
        next: "stop any H7 0.5 server (h7 stop), then start again; nothing was deleted",
        doc: "On its first start in a home a 0.5 server wrote (chats.json or server.lock), the \
              server moves the 0.5 files into backup-0.5-<time> in the home, and one could not \
              be moved (a 0.5 server still running holds it, or the disk refused).",
    },
    ErrorSpec {
        code: Code::new("h7/import05_done"),
        title: "The H7 0.5 data was imported",
        next: "nothing to do: the 0.5 threads are listed with the others; the backup folder stays",
        doc: "On the first start after a 0.5 home was backed up, the server imported its threads, \
              kept rules and the settings 0.6 reads the same way. The notice says what was \
              imported and what stays only in the backup folder (0.5 plugins, plugin secrets).",
    },
    ErrorSpec {
        code: Code::new("h7/import05_partial"),
        title: "Some H7 0.5 data was not imported",
        next: "the items named stay in the backup folder; run h7-server import-0.5 <backup folder> to try them again",
        doc: "The 0.5 import carried what it could; each item it could not (a file that does not \
              parse, a thread the store refused) is named with its cause. Nothing in the backup \
              folder was changed, and a second run skips the threads already imported.",
    },
    ErrorSpec {
        code: Code::new("h7/import05_transcript"),
        title: "A thread's H7 0.5 conversation could not be read",
        next: "the thread works and its agent still has the chat; the backup folder keeps what H7 0.5 wrote",
        doc: "An imported thread whose 0.5 transcript (H7's own snapshot, or the agent's own chat \
              file) was missing or could not be read. The thread is imported without it.",
    },
    ErrorSpec {
        code: Code::new("h7/import05_queued"),
        title: "Messages queued in H7 0.5 were not sent",
        next: "send them again if they are still needed",
        doc: "Messages that waited for a turn to end when H7 0.5 stopped are never sent by the \
              import (they could reach the agent twice); the thread's notice lists their text.",
    },
    ErrorSpec {
        code: Code::new("h7/import05_interrupted"),
        title: "The last H7 0.5 turn was cut short",
        next: "ask the agent to go on, or check what it changed",
        doc: "An imported thread had a turn running when H7 0.5 stopped.",
    },
    ErrorSpec {
        code: Code::new("h7/import05_notice"),
        title: "A warning H7 0.5 showed in this thread",
        next: "read it; it is what H7 0.5 last said about this thread",
        doc: "A warning or error H7 0.5 kept for a thread (or a fork that had not started), \
              carried into the imported thread.",
    },
    ErrorSpec {
        code: Code::new("h7/pair_invalid"),
        title: "The pairing is not valid",
        next: "give a client name and its 64-hex public key: h7-server pair <name> <key>",
        doc: "h7-server pair or unpair got a bad name, key, tool list or isolation level, or \
              clients.toml could not be read or written.",
    },
    // h7-server plugin (h7_server::plugin_cmd::codes).
    ErrorSpec {
        code: Code::new("h7/plugin_problems"),
        title: "A plugin folder has problems that stop it",
        next: "fix the problems listed; h7-server plugin check <folder> lists every one",
        doc: "h7-server plugin check found error-level problems in a plugin folder, or pack \
              refused a folder whose manifest does not check.",
    },
    ErrorSpec {
        code: Code::new("h7/plugin_folder"),
        title: "A plugin folder cannot be packed or made",
        next: "check the folder and its files, then try again",
        doc: "h7-server plugin pack, publish or new met a file off the plugin layout, a bad \
              name, a folder that is in the way, or a file it could not read or write.",
    },
    ErrorSpec {
        code: Code::new("h7/server_unencodable"),
        title: "A message could not be put on the wire",
        next: "it was logged in server.log; /log h7/server_unencodable shows it, attach those \
               lines to a bug report",
        doc: "An actor sent a client a local value the server cannot encode. It is a bug in H7.",
    },
    ErrorSpec {
        code: Code::new("h7/bug_report"),
        title: "h7 bug could not write or file its report",
        next: "nothing was sent; fix the cause and run h7 bug again",
        doc: "h7 bug (h7-server bug) writes a scrubbed report on this machine. A section that \
              could not be read or scrubbed, a crash id not on file or a file that could not be \
              written leaves no report; --issue without a terminal files nothing.",
    },
    ErrorSpec {
        code: Code::new("h7/svc_call_failed"),
        title: "A service could not reach another actor",
        next: "try again; if it keeps failing, see /log",
        doc: "A service's call to another actor could not be sent, or the answer was lost \
              when the service restarted.",
    },
    ErrorSpec {
        code: Code::new("h7/svc_call_timeout"),
        title: "Another actor did not answer in time",
        next: "try again later; the actor may be busy",
        doc: "A service waited longer than its call timeout (30 s by default) for another \
              actor's answer, or its own method ran longer than its method timeout.",
    },
    ErrorSpec {
        code: Code::new("h7/svc_busy"),
        title: "A service has too many calls waiting",
        next: "try again later; the service is busy",
        doc: "A service had as many calls waiting for a free slot as its backlog holds, \
              so it answered this one instead of queueing it.",
    },
    ErrorSpec {
        code: Code::new("h7/svc_log_too_long"),
        title: "A service's own log is longer than it reads at once",
        next: "report it; the service should keep a derived index instead",
        doc: "A service folded its own log and found more entries than its limit.",
    },
    ErrorSpec {
        code: Code::new("h7/svc_no_outbound"),
        title: "This service cannot call other actors here",
        next: "run it under the kernel",
        doc: "A service ran without a kernel (in a test or a tool) and tried to call another \
              actor.",
    },
    ErrorSpec {
        code: REGISTRY_INVALID,
        title: "Two errors share a code",
        next: "rename one in the schema and regenerate",
        doc: "Every error code is declared once across H7 and its schemas.",
    },
    // The backend runtime's codes (h7_backend_runtime::codes, Plan 6B).
    ErrorSpec {
        code: Code::new("h7/backend_spawn_failed"),
        title: "A backend could not be started",
        next: "check that the CLI is installed and on the thread's PATH, and that its secrets \
               are in the vault",
        doc: "H7 could not find or start the backend's program, or a secret it needs is missing.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_exited"),
        title: "A backend stopped on its own",
        next: "read the cause; send a message to start it again",
        doc: "The backend's process ended without H7 stopping it. The last line it wrote to \
              stderr is the cause.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_rpc_error"),
        title: "A backend did not answer a request",
        next: "update the CLI; if it goes on, h7 bug --with-log reports it",
        doc: "A request H7 sent was answered with an error, or never answered before the \
              process ended.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_stalled"),
        title: "A backend is slow to answer",
        next: "wait, or interrupt the turn; a stuck CLI is stopped when the thread cools",
        doc: "A request H7 sent has had no answer for the stall limit (60 s by default), or an \
              API stream stopped sending in the middle of a reply.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_input_refused"),
        title: "The backend cannot take that input",
        next: "read the cause: the backend may not support it, or the request it answers is gone",
        doc: "An input the backend session refused: an unknown mode, an unsupported change, an \
              answer to no open request, or a session that has ended.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_record_failed"),
        title: "H7 could not record a backend's events",
        next: "check the disk H7's home is on; h7 doctor checks the store",
        doc: "Appending to or flushing a thread's log failed, or stayed busy past the limit.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_version"),
        title: "A backend's CLI is too old",
        next: "update the CLI: {hint}",
        doc: "The installed CLI printed a version older than the minimum in its backend.toml, or no version H7 could read.",
    },
    // Backends (Plan 6, backends/contract and backends/api).
    ErrorSpec {
        code: Code::new("h7/backend_api_request"),
        title: "A request to the model API could not be built",
        next: "fix the turn: a first user message, no empty message, max_tokens above zero, png, \
              jpeg, gif or webp images, valid tool schemas",
        doc: "H7 checks a turn before it sends it to the model API, and this one would be refused: \
              it has no messages, does not start with the user, has an empty message, sets \
              max_tokens to zero, has an image type the API does not take, or a tool with a bad \
              input schema.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_bad_line"),
        title: "A backend sent a line H7 cannot read",
        next: "update the backend CLI; if it keeps happening, h7 bug --with-log reports it",
        doc: "A line from the backend is not what its format says: it is not JSON, or it is too \
              long.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_catalog_bad_default"),
        title: "A backend option's default is not one of its choices",
        next: "nothing to do; H7 cleared the default. Update the backend if it keeps happening",
        doc: "A backend listed a choice option whose default is not among its choices; H7 cleared \
              the default.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_catalog_duplicate"),
        title: "A backend listed a model or option twice",
        next: "nothing to do; H7 kept the first one. Update the backend if it keeps happening",
        doc: "A backend listed the same model, or the same option of one model, twice; H7 kept \
              the first one.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_catalog_empty_id"),
        title: "A backend listed a model or option with no id",
        next: "nothing to do; H7 left it out. Update the backend if it keeps happening",
        doc: "A backend listed a model or an option with an empty id; H7 left it out.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_catalog_many_defaults"),
        title: "A backend marked more than one model as the default",
        next: "nothing to do; H7 kept the first default. Update the backend if it keeps happening",
        doc: "A backend marked more than one model as its default; only the first one stays the \
              default.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_catalog_no_label"),
        title: "A backend listed a model with no name",
        next: "nothing to do; H7 shows the model's id instead",
        doc: "A backend listed a model with no display name; H7 shows its id instead.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_declined"),
        title: "H7 declined a request of the backend",
        next: "check the thread's grant and isolation level",
        doc: "H7 declined something the backend asked for on its own, for example a tool or a path \
              the thread's grant does not allow.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_error"),
        title: "The backend reported an error",
        next: "read the cause; the backend CLI's own log may say more",
        doc: "The CLI or API behind the thread reported an error of its own.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_session_not_found"),
        title: "The backend no longer has this chat",
        next: "type /account fresh to go on in a new chat with the conversation from H7's log",
        doc: "The CLI was asked to go on with an earlier chat and said that it does not exist. \
              H7's own log still has the whole conversation.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_login_refused"),
        title: "The provider refused the login",
        next: "sign in again on the computer H7 runs on: h7 account login <provider> <name>",
        doc: "The provider refused the login the thread runs on: it was revoked, or it ended. \
              The provider's own program can still say that it is signed in.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_manifest"),
        title: "A backend.toml does not load",
        next: "fix the backend.toml named in the message",
        doc: "A backend's manifest is missing, is not valid TOML, or has a field H7 cannot use.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_refused"),
        title: "The backend refused a request",
        next: "read the cause; the backend said why",
        doc: "The backend refused a request H7 made, for example a turn while it was still busy \
              with another.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_turn_failed"),
        title: "The backend reported a failed turn",
        next: "read the cause, then retry the turn or switch backend",
        doc: "The CLI or API behind the thread reported that the turn failed.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_turn_stopped"),
        title: "A turn stopped early",
        next: "continue the turn, or raise its token limit",
        doc: "The turn ended early without failing, for example on a refusal or on max tokens.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_unsupported"),
        title: "The backend asked for something H7 does not support",
        next: "update H7, or turn the feature off in the backend",
        doc: "The backend asked for something this build of H7 does not support.",
    },
    // Warden refusals (Plan 4, warden/src/refusal.rs).
    ErrorSpec {
        code: Code::new("h7/budget_concurrency"),
        title: "Too many children at once",
        next: "the thread queues children over the limit; seeing this is a bug in the caller, run \
              /log",
        doc: "A thread tried to run more children at once than its grant allows.",
    },
    ErrorSpec {
        code: Code::new("h7/budget_tokens"),
        title: "The token budget is used up",
        next: "raise the budget or start a new thread",
        doc: "The thread's grant allows a number of tokens, and they are spent.",
    },
    ErrorSpec {
        code: Code::new("h7/budget_wall"),
        title: "The wall-clock budget is used up",
        next: "raise the budget or start a new thread",
        doc: "The thread's grant allows a length of time, and it has passed.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_expired"),
        title: "The grant has expired",
        next: "ask the parent thread or the owner for a fresh grant",
        doc: "Grants carry an expiry time; this one is past it.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_invalid"),
        title: "The grant is not valid",
        next: "ask the owner for a new grant",
        doc: "The grant token does not verify: it is malformed, tampered with or attenuated \
              wrongly.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_missing"),
        title: "No grant on this envelope",
        next: "send the full grant token on this link first",
        doc: "Every envelope that crosses the Warden carries a grant, or a reference to one sent \
              earlier on the link.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_owner_mismatch"),
        title: "The grant belongs to another owner",
        next: "use a grant from the receiver's owner",
        doc: "A grant only works for actors of the owner that issued it.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_sender_mismatch"),
        title: "The sender is not the node this link authenticated",
        next: "send from the node this link belongs to; relaying is not supported in 0.6.0",
        doc: "The envelope claims a sender node other than the one the link's handshake proved.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_unknown_ref"),
        title: "The grant reference is unknown",
        next: "send the full grant token on this link first",
        doc: "The envelope refers to a grant this sender never presented on this link.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_untrusted"),
        title: "The grant's issuer is not trusted",
        next: "trust the issuing node's key, or ask this node for a grant",
        doc: "The grant was issued by a key this node does not trust.",
    },
    // Grant format (Plan 4 Task 10, identity/src/grant.rs).
    ErrorSpec {
        code: Code::new("h7/grant_unknown_version"),
        title: "The grant uses an unknown format",
        next: "update H7 on this node, or ask for a grant in a format it knows",
        doc: "A block of the grant is written in a grant format this H7 does not know.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_widens"),
        title: "The attenuation would widen the grant",
        next: "ask for limits within the parent grant's",
        doc: "An attenuated grant may only narrow its parent's limits, never widen them.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_owner_changed"),
        title: "The attenuation would change the owner",
        next: "keep the parent grant's owner",
        doc: "A grant's owner is set when it is minted and never changes.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_too_large"),
        title: "The grant is too large",
        next: "start from a shorter grant with fewer attenuations",
        doc: "A grant may hold at most 16 KiB and 32 blocks.",
    },
    ErrorSpec {
        code: Code::new("h7/link_control"),
        title: "Link control reached the Warden",
        next: "fix the sender: this is a bug, run /log for details",
        doc: "Ack and busy frames are link control; one reaching the Warden is a bug in the sender. \
              Ack and busy frames are link control; one reaching the Warden is a bug in the sender.",
    },
    ErrorSpec {
        code: Code::new("h7/no_workspace"),
        title: "The grant gives no workspace",
        next: "open the thread in a workspace on this node",
        doc: "The call touches files, and the grant names no workspace.",
    },
    ErrorSpec {
        code: Code::new("h7/path_outside_workspace"),
        title: "A path is outside the workspace",
        next: "use a path inside the workspace",
        doc: "The folder jail (isolation I1) refuses any path outside the grant's workspace.",
    },
    ErrorSpec {
        code: Code::new("h7/jail_root"),
        title: "The workspace folder is missing",
        next: "check that the workspace folder exists and is a folder",
        doc: "The folder jail (isolation I1) needs the workspace root to be an existing folder.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_path"),
        title: "A path H7 cannot check",
        next: "use a plain path inside the workspace",
        doc: "The folder jail refuses paths it cannot check safely: a NUL byte, a drive-relative \
              path, or a path the system cannot look up.",
    },
    ErrorSpec {
        code: Code::new("h7/read_only"),
        title: "A path is read-only under this grant",
        next: "ask for a grant without read-only",
        doc: "The grant allows reading this workspace but not writing it.",
    },
    ErrorSpec {
        code: Code::new("h7/tool_not_granted"),
        title: "The tool is not in the grant",
        next: "ask for a grant that lists this tool",
        doc: "At isolation I1 and above, a thread may only use the tools its grant lists.",
    },
    ErrorSpec {
        code: Code::new("h7/tool_paths_unknown"),
        title: "The tool's paths cannot be listed",
        next: "run this tool at I0, or use a tool whose paths the approval hook can list",
        doc: "At isolation I1 the folder jail must see every path a tool touches; this tool touches \
              files it cannot list.",
    },
    ErrorSpec {
        code: Code::new("h7/unknown_cause"),
        title: "The cause is not a call this Warden admitted",
        next: "fix the sender: this is a bug, run /log for details",
        doc: "A reply or stream message names a cause the Warden never admitted between these \
              actors.",
    },
    ErrorSpec {
        code: Code::new("h7/unknown_event"),
        title: "No such event",
        next: "check the service docs",
        doc: "A subscription named an event the service does not declare in its schema.",
    },
    ErrorSpec {
        code: Code::new("h7/workspace_unknown"),
        title: "The workspace is not on this node",
        next: "open the thread in a workspace on this node",
        doc: "The grant names a workspace this node does not have.",
    },
    // Store (Plan 2, store/src/error.rs).
    ErrorSpec {
        code: Code::new("h7/store_bad_chain"),
        title: "Entries break the hash chain",
        next: "rebuild the entries: seqs run 1, 2, 3 and each prev_hash is the previous entry's \
              hash",
        doc: "An append or import holds entries whose seqs or prev_hash values do not follow on.",
    },
    ErrorSpec {
        code: Code::new("h7/store_blob_corrupt"),
        title: "A blob is corrupt",
        next: "the blob file was changed outside H7; write it again from its source",
        doc: "A blob's content no longer matches its hash.",
    },
    ErrorSpec {
        code: Code::new("h7/store_busy"),
        title: "The log is busy",
        next: "retry after the given delay; the disk is slower than the writes",
        doc: "Writes arrive faster than the disk takes them; the writer waits instead of refusing.",
    },
    ErrorSpec {
        code: Code::new("h7/store_corrupt"),
        title: "A thread's log is corrupt",
        next: "the thread's log was changed outside H7; restore it from the backup",
        doc: "A log file has bytes that do not decode as entries.",
    },
    ErrorSpec {
        code: Code::new("h7/store_hash_mismatch"),
        title: "A log entry's hash does not match",
        next: "the thread's log was changed outside H7; restore it from the backup",
        doc: "An entry's stored hash differs from the hash of its content.",
    },
    ErrorSpec {
        code: Code::new("h7/store_index"),
        title: "The store index failed",
        next: "the index is derived from the logs; delete store/index.redb and restart to rebuild \
              it",
        doc: "The index over the logs could not be read or written.",
    },
    ErrorSpec {
        code: Code::new("h7/store_io"),
        title: "Reading or writing the store failed",
        next: "check free disk space and permissions for H7_HOME",
        doc: "The operating system refused a store read or write.",
    },
    ErrorSpec {
        code: Code::new("h7/store_locked"),
        title: "The store is in use by another server",
        next: "stop the other H7 server using this home, or set H7_HOME to another folder",
        doc: "Only one H7 server may open a store at a time.",
    },
    ErrorSpec {
        code: Code::new("h7/store_not_empty"),
        title: "The thread already has entries",
        next: "import only into a thread that has no entries",
        doc: "An import writes a whole log, so it needs an empty thread.",
    },
    ErrorSpec {
        code: Code::new("h7/store_search"),
        title: "The search index failed",
        next: "the search index is derived; delete store/search and restart",
        doc: "The full-text search index could not be read or written.",
    },
    ErrorSpec {
        code: Code::new("h7/store_seq_ahead"),
        title: "A seq is past the log's head",
        next: "catch up from the start: send seq 0 with the zero hash",
        doc: "A replica asked for or sent entries after the last one this log has.",
    },
    ErrorSpec {
        code: Code::new("h7/store_task"),
        title: "A store worker stopped",
        next: "a store worker stopped; restart the server",
        doc: "A background store task panicked or was cancelled.",
    },
    ErrorSpec {
        code: Code::new("h7/store_too_large"),
        title: "A log entry is too large",
        next: "store the payload as a blob and log its hash",
        doc: "Log entries have a size limit; large payloads go in blobs.",
    },
    ErrorSpec {
        code: Code::new("h7/store_workspace_mismatch"),
        title: "The blob folder belongs to another workspace",
        next: "the blob folder was written for another workspace; move it out of H7_HOME/blobs and \
              restart",
        doc: "The blob folder's marker names a different workspace than the store opening it.",
    },
    // State tree (Plan 2, statetree/src/error.rs).
    ErrorSpec {
        code: Code::new("h7/tree_bad_checkpoint"),
        title: "The state tree checkpoint is damaged",
        next: "nothing to do: the tree rebuilds itself from the logs",
        doc: "The saved checkpoint does not decode; the tree is derived, so it is rebuilt.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_checkpoint_version"),
        title: "The state tree checkpoint is from another version",
        next: "nothing to do: the tree rebuilds itself from the logs",
        doc: "The checkpoint was written by a build with another format; the tree is rebuilt from \
              the logs.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_deriver"),
        title: "A deriver failed",
        next: "a deriver bug: the entry's changes were skipped; fix the deriver and bump its rules",
        doc: "A deriver could not turn a log entry into tree changes.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_duplicate_kind"),
        title: "Two node types share an address kind",
        next: "give every node type in the schema its own path kind",
        doc: "Every node type in the tree schema needs its own address kind.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_not_ephemeral"),
        title: "Only the log may change this node",
        next: "append an entry to the owner's log; the replicator derives the change",
        doc: "Durable nodes change only through their owner's log; direct writes are for ephemeral \
              nodes.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_source"),
        title: "Reading the log for the state tree failed",
        next: "it retries with backoff; check server.log if it keeps failing",
        doc: "The replicator could not read entries from the store.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_stopped"),
        title: "The state tree replicator stopped",
        next: "restart the server",
        doc: "The replicator task ended, so the tree no longer follows the logs.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_unknown_prop"),
        title: "A node type has no such property",
        next: "a deriver wrote something the schema does not declare: fix the deriver or \
              server/services/schema/tree.toml",
        doc: "A deriver set a property the tree schema does not declare.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_unknown_type"),
        title: "No node type for an address",
        next: "a deriver wrote something the schema does not declare: fix the deriver or \
              server/services/schema/tree.toml",
        doc: "A deriver wrote a node whose address kind the tree schema does not declare.",
    },
    ErrorSpec {
        code: Code::new("h7/tree_wrong_kind"),
        title: "A property holds the wrong kind of value",
        next: "a deriver wrote something the schema does not declare: fix the deriver or \
              server/services/schema/tree.toml",
        doc: "A deriver set a property to a value of another kind than the schema declares.",
    },
    // Wire (Plan 3, wire/src/error.rs).
    ErrorSpec {
        code: Code::new("h7/wire_bad_envelope"),
        title: "An envelope has a bad field",
        next: "the peer speaks another protocol or version; check `h7 wire dump`",
        doc: "A frame decoded, but a field of its envelope has a value H7 refuses.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_bad_frame"),
        title: "A frame is not valid ProtoWire",
        next: "the peer speaks another protocol or version; check `h7 wire dump`",
        doc: "A frame's length prefix or protobuf body does not decode.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_bad_key"),
        title: "A node key is not valid",
        next: "the peer is not who it claims to be; check its node key",
        doc: "A node key is not a valid ed25519 public key.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_bad_proof"),
        title: "The peer's handshake proof does not verify",
        next: "the peer is not who it claims to be; check its node key",
        doc: "The peer could not prove it holds the key it claims.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_busy"),
        title: "The link is busy",
        next: "wait retry_after, then send again",
        doc: "The peer's lane is full; the sender waits and sends again.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_closed"),
        title: "The connection is closed",
        next: "the link reconnects by itself; nothing is lost",
        doc: "The connection ended; queued envelopes go out once it is back.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_credit_exceeded"),
        title: "The peer ignored busy",
        next: "the peer is buggy or hostile; update it or revoke its key",
        doc: "The peer kept sending on lanes it was told are busy.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_duplicate_link"),
        title: "A link to this peer already exists",
        next: "nothing to do; the other connection carries the link",
        doc: "Two connections to the same peer raced; the preferred one keeps the link.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_endpoint"),
        title: "An endpoint is not valid",
        next: "use scheme:address, e.g. quic:127.0.0.1:4433",
        doc: "An endpoint must be a scheme and an address.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_entropy"),
        title: "The OS random source failed",
        next: "the OS random source is broken; restart the machine",
        doc: "H7 could not get random bytes for keys or nonces.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_feature_missing"),
        title: "A required feature is missing on one side",
        next: "update the side that lacks the feature",
        doc: "The link needs a feature one side does not have.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_frame_too_large"),
        title: "A frame is over the size limit",
        next: "send large data as a blob or a stream of chunks",
        doc: "Frames have a size limit; large data goes as a blob or a stream.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_handshake"),
        title: "The peer broke the handshake",
        next: "the peer broke the handshake; update it",
        doc: "The peer sent a handshake message out of order.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_io"),
        title: "Network I/O failed",
        next: "check the address and that the peer is listening",
        doc: "The operating system refused a network read, write or connect.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_no_route"),
        title: "No link to that node",
        next: "connect to that node first",
        doc: "An envelope is addressed to a node this node has no link to.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_not_admitted"),
        title: "The node is not admitted",
        next: "grant that node access, then reconnect",
        doc: "A node connected that this node has not admitted.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_peer_down"),
        title: "The link to that node is down and its queue is full",
        next: "wait for the link to come back; the node keeps redialing",
        doc: "The link is down and its outgoing queue is full.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_peer_key"),
        title: "The TLS key and the handshake key differ",
        next: "the peer is not who it claims to be; check its node key",
        doc: "The key the TLS session proved is not the key the handshake named.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_protocol"),
        title: "The peer broke the link protocol",
        next: "the peer is buggy or hostile; update it or revoke its key",
        doc: "The peer sent something the link protocol does not allow.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_public_listen"),
        title: "A listen address is not loopback",
        next: "listen on 127.0.0.1 or ::1 and put the gateway's TLS in front",
        doc: "This listener only binds loopback addresses; the gateway serves the outside.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_quic"),
        title: "QUIC failed",
        next: "check both node keys and that UDP is allowed",
        doc: "A QUIC connect or connection failed, or the TLS provider has no QUIC cipher suite.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_refused"),
        title: "The peer refused the link",
        next: "read the code; the peer said why",
        doc: "The peer refused the link and sent a code and a reason.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_spoofed"),
        title: "The peer sent for someone it does not speak for",
        next: "the peer is buggy or hostile; update it or revoke its key",
        doc: "An envelope's sender is not an actor the peer's node may speak for.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_text_frame"),
        title: "A WebSocket text message arrived",
        next: "the peer speaks another protocol or version; check `h7 wire dump`",
        doc: "ProtoWire uses binary WebSocket messages only.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_timeout"),
        title: "A link step timed out",
        next: "check that the peer is running and reachable",
        doc: "A handshake or a reply did not arrive in time.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_tls"),
        title: "TLS failed",
        next: "check both node keys and that UDP is allowed",
        doc: "The TLS session could not be set up or broke.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_version"),
        title: "No common ProtoWire version",
        next: "update the older side so both share a ProtoWire version",
        doc: "The two sides share no protocol version.",
    },
    ErrorSpec {
        code: Code::new("h7/wire_ws"),
        title: "WebSocket failed",
        next: "check the WebSocket URL and that the gateway is listening",
        doc: "A WebSocket connect, read or write failed.",
    },
    // Identity (Plan 1, identity/src/error.rs and limits.rs).
    ErrorSpec {
        code: Code::new("h7/identity_io"),
        title: "Reading or writing a key file failed",
        next: "check that H7_HOME is writable and the key file is readable",
        doc: "A node or plugin key file could not be read or written.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_bad_key"),
        title: "A key file is not an ed25519 key",
        next: "remove the bad key file and let H7 make a new one, or restore it from a backup",
        doc: "The file is not a 32-byte ed25519 secret key.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_bad_name"),
        title: "A key name H7 cannot use",
        next: "use 1 to 64 of a-z 0-9 - _, and not a Windows device name",
        doc: "Key names become file names, so they are kept short and portable.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_bad_public_key"),
        title: "Not an ed25519 public key",
        next: "check the public key you pasted or were sent",
        doc: "The bytes given as a public key are not a valid ed25519 point.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_bad_signature"),
        title: "A signature does not verify",
        next: "check that the sender's key is the one you trust",
        doc: "The signature does not match the message and the sender's public key.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_encode"),
        title: "A key could not be encoded",
        next: "it was logged; h7 bug --with-log reports it",
        doc: "Encoding a key for storage failed.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_rng"),
        title: "No system randomness",
        next: "check that the OS random source works",
        doc: "H7 needs the operating system's random source to make keys.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_bad_keyring"),
        title: "The keyring file is broken",
        next: "fix or remove the keyring file shown",
        doc: "The list of known keys could not be read.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_petname_taken"),
        title: "A petname already names another key",
        next: "pick another petname, or forget the old key first",
        doc: "Each petname names one key.",
    },
    ErrorSpec {
        code: Code::new("h7/identity_key_kind_changed"),
        title: "A known key came back as another kind",
        next: "forget the old key first if the change is meant",
        doc: "A key known as one kind (node, plugin, client) cannot change kind.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_workspace_handle"),
        title: "Not a workspace handle",
        next: "write it as ws://owner/node/name[@rev]",
        doc: "A workspace handle names an owner, a node, a name and an optional revision.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_workspace_subdir"),
        title: "Not a workspace folder",
        next: "use plain folder names joined by /",
        doc: "A workspace folder may not hold .., absolute parts or drive letters.",
    },
    ErrorSpec {
        code: Code::new("h7/bad_tool_name"),
        title: "Not a tool name",
        next: "check the tool's name in the grant",
        doc: "A tool name in a grant is not one H7 can match.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_no_owner"),
        title: "A grant with no owner",
        next: "give the grant an owner",
        doc: "Every grant names who it is for.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_bad_owner"),
        title: "A grant owner H7 cannot use",
        next: "use 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..",
        doc: "Grant owners are kept to a URL-safe set.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_value_too_large"),
        title: "A grant value is too large",
        next: "use a value at most i64::MAX",
        doc: "Grant counters and times are stored as signed 64-bit numbers.",
    },
    // Vault (Plan 4, warden/src/vault.rs).
    ErrorSpec {
        code: Code::new("h7/vault_bad_name"),
        title: "A secret name H7 cannot use",
        next: "use 1 to 64 of A-Z a-z 0-9 _ - .",
        doc: "Secret names are kept short and portable.",
    },
    ErrorSpec {
        code: Code::new("h7/vault_bad_env_key"),
        title: "Not an environment variable name",
        next: "use a plain environment variable name",
        doc: "A secret can only be passed to a child under a valid variable name.",
    },
    ErrorSpec {
        code: Code::new("h7/vault_missing"),
        title: "No secret by that name",
        next: "add it with h7 vault set, or check its name",
        doc: "The secret is not in the vault.",
    },
    ErrorSpec {
        code: Code::new("h7/vault_io"),
        title: "Reading or writing the vault failed",
        next: "check that H7_HOME is writable",
        doc: "The vault file could not be read or written.",
    },
    ErrorSpec {
        code: Code::new("h7/vault_parse"),
        title: "The vault file is broken",
        next: "fix the vault file, or restore it from a backup",
        doc: "The vault file could not be parsed.",
    },
    ErrorSpec {
        code: Code::new("h7/vault_too_open"),
        title: "The vault can be read by other users",
        next: "chmod 600 the vault file",
        doc: "H7 refuses a vault other users can read.",
    },
    // Gateway codes that never leave the server (gateway/src/error.rs CODES;
    // h7/busy is above). The client-visible gateway and prompt codes
    // (bad_request, refused and session_failed among them) are declared in
    // server/services/schema/gateway.toml.
    ErrorSpec {
        code: Code::new("h7/gateway_client_gone"),
        title: "The client is not connected",
        next: "nothing to do: the client resumes from its marks when it reconnects",
        doc: "The target client left.",
    },
    ErrorSpec {
        code: Code::new("h7/gateway_grant"),
        title: "The gateway could not make a client grant",
        next: "the gateway could not mint the client grant; check server.log",
        doc: "Minting the grant for a client failed.",
    },
    // The kernel's actor notices (h7_kernel::notice::codes; the next
    // steps are copied from h7_kernel::notice::next_step, Plan 1B Task 2).
    ErrorSpec {
        code: Code::new("h7/actor_restarted"),
        title: "An actor failed on a message and was rebuilt",
        next: "nothing to do: it rebuilt its state from its log and kept its queue",
        doc: "A behaviour panicked or returned a fault while handling one message. The kernel \
              rebuilt it from its log and went on with the next queued message; only the \
              failing message was lost. Too many in a short time hold the actor (h7/actor_cold).",
    },
    ErrorSpec {
        code: Code::new("h7/actor_failed"),
        title: "An actor stopped outside its message handler",
        next: "it starts again on the next message; h7 log shows the cause",
        doc: "An actor could not wake or rebuild its state (for example the store failed), so \
              the kernel stopped it. Its queued messages are counted (h7/actor_undelivered) and \
              the next message starts a fresh one.",
    },
    ErrorSpec {
        code: Code::new("h7/actor_undelivered"),
        title: "Accepted messages were dropped",
        next: "the senders saw their replies drop; send them again",
        doc: "An actor stopped with messages still in its queue. The notice gives how many; \
              nothing is dropped without one.",
    },
    ErrorSpec {
        code: Code::new("h7/actor_cold"),
        title: "An actor is held after too many failures",
        next: "messages to it answer busy until the hold ends; h7 log shows the cause",
        doc: "An actor failed more often than its restart budget allows (by default more than \
              3 times in 10 s), so it is held for a while (10 s by default). Messages to it \
              answer busy with the time left; after that the next message wakes it.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_api_http"),
        title: "The API request failed",
        next: "check the API key in the vault and the network; overloaded and rate-limited \
               answers are retried on their own",
        doc: "The Messages API answered with an error status, could not be reached, or stopped \
              sending, after the retries.",
    },
    ErrorSpec {
        code: Code::new("h7/backend_api_tool_input"),
        title: "A tool was called with input its schema refuses",
        next: "nothing to do: H7 told the model, which usually calls it again correctly",
        doc: "The model's streamed tool input did not match the tool's JSON schema; H7 answered \
              with an error result.",
    },
    // Placement (Plan 9 Task 2, placement/src/error.rs codes).
    ErrorSpec {
        code: Code::new("h7/placement_unknown_node"),
        title: "No such node",
        next: "leave the node out to run at home, or start H7 on that node",
        doc: "A thread was asked to run on a node that never advertised itself to this node.",
    },
    ErrorSpec {
        code: Code::new("h7/placement_no_backend"),
        title: "The node lacks the backend",
        next: "install the backend on that node, or pick another node",
        doc: "The named node advertised itself without the backend the thread needs.",
    },
    ErrorSpec {
        code: Code::new("h7/placement_stale"),
        title: "The node is silent",
        next: "check that node is up; it advertises every 10 s",
        doc: "The named node's last advert is older than the stale limit (60 s by default).",
    },
    ErrorSpec {
        code: Code::new("h7/placement_remote"),
        title: "Remote threads are not built yet",
        next: "leave the node out: 0.6.0 runs threads on the home node",
        doc: "Placement found another node for the thread, but node links are parked in 0.6.0, so the thread system runs threads on the home node only.",
    },
    ErrorSpec {
        code: Code::new("h7/placement_owner"),
        title: "An advert of another owner",
        next: "pair the node with this owner first",
        doc: "A node advert named an owner other than this node's; it was ignored.",
    },
    ErrorSpec {
        code: Code::new("h7/placement_bad_message"),
        title: "The placement actor got a message it cannot read",
        next: "the sender and this server disagree on the message; update the client",
        doc: "A letter to placement/main carried a body that is not a placement message. It was answered with this code and dropped.",
    },
    // The plugin runtime's codes (h7_plugins_runtime::error); h7/bad_argument
    // is above with the service runtime's.
    ErrorSpec {
        code: Code::new("h7/plugin_flood"),
        title: "A plugin asks for too much at once",
        next: "look for a loop that calls without waiting; /plugin log {plugin} shows it",
        doc: "The plugin has more requests waiting than any real load makes, so it is asking in a loop.",
    },
    // Plugin API v2's Net codes (0.5), which the plugin runtime keeps for
    // 0.5's Net:Request{...}, Get and Post.
    ErrorSpec {
        code: Code::new("h7/net_host_denied"),
        title: "the plugin may not reach this host",
        next: "add the host to [services] net hosts in plugin.toml",
        doc: "Net (0.5's request table): the host is not one plugin.toml lists, or a listed bare or wildcard host is a private address.",
    },
    ErrorSpec {
        code: Code::new("h7/net_timeout"),
        title: "the request got no answer in time",
        next: "try again, or give a larger TimeoutMs",
        doc: "Net (0.5's request table): no answer came within TimeoutMs.",
    },
    ErrorSpec {
        code: Code::new("h7/net_too_large"),
        title: "the response body is larger than MaxBytes",
        next: "ask for a smaller body, or a larger MaxBytes",
        doc: "Net (0.5's request table): the body was cut at MaxBytes.",
    },
    ErrorSpec {
        code: Code::new("h7/perm_denied"),
        title: "a secret may not go to this host",
        next: "list the host in the secret setting's hosts in plugin.toml",
        doc: "Net (0.5's request table): a Secret header value on its way to a host its setting does not list; nothing was sent.",
    },
    ErrorSpec {
        code: Code::new("h7/json"),
        title: "the text is not JSON",
        next: "check what the server sent",
        doc: "Net's Response:Json (0.5): the body does not parse as JSON.",
    },
    ErrorSpec {
        code: Code::new("h7/call_failed"),
        title: "Another plugin's exported function failed",
        next: "/plugin log {plugin} shows why",
        doc: "A call to another plugin's export raised an error or ran past its budget.",
    },
    ErrorSpec {
        code: Code::new("h7/cancelled"),
        title: "The plugin gave up on a call",
        next: "nothing to do",
        doc: "The plugin cancelled a Future before its answer came (Future:Cancel()).",
    },
    ErrorSpec {
        code: Code::new("h7/dep_missing"),
        title: "A plugin needs another plugin that is not there",
        next: "install the dependency, or add it under [dependencies]",
        doc: "A dependency is not installed, not loaded, or exports nothing.",
    },
    ErrorSpec {
        code: Code::new("h7/export_cycle"),
        title: "Calls between plugins nest too deep",
        next: "look for two plugins that call each other while answering",
        doc: "Exported calls between plugins nest past the depth limit, which a cycle of awaits does.",
    },
    ErrorSpec {
        code: Code::new("h7/lazy_lasting"),
        title: "A lazy plugin made a lasting call while it loaded",
        next: "make the plugin eager, or move the call out of load",
        doc: "A lazy plugin may only make calls that end while it loads; subscriptions and streams wait.",
    },
    ErrorSpec {
        code: Code::new("h7/not_async"),
        title: "A plugin waited outside a task",
        next: "wrap the code in Tasks:Spawn",
        doc: "Waiting (Signal:Wait(), Future:Await()) only works inside a task, not in plain code.",
    },
    ErrorSpec {
        code: Code::new("h7/service_undeclared"),
        title: "A plugin used a service it did not declare",
        next: "add it under [services] in plugin.toml",
        doc: "h7:GetService names a service the plugin's manifest does not list.",
    },
    ErrorSpec {
        code: Code::new("h7/service_unknown"),
        title: "A plugin declares a service this H7 does not have",
        next: "remove it from [services] in plugin.toml, or update H7",
        doc: "A key under [services] in plugin.toml names no service in this H7's schema.",
    },
    ErrorSpec {
        code: Code::new("h7/service_version"),
        title: "A plugin asks for a service version this H7 does not have",
        next: "change the range in plugin.toml, or update H7",
        doc: "The version range under [services] does not match the version of that service this H7 serves.",
    },
    ErrorSpec {
        code: Code::new("h7/stream_overrun"),
        title: "A plugin did not keep up with a stream",
        next: "read the stream with Next in a loop while it is open",
        doc: "The plugin left a stream's queue full, so H7 closed the stream and told the service to stop. Nothing is retried.",
    },
    ErrorSpec {
        code: Code::new("h7/unavailable"),
        title: "The service exists but this build has no host for it",
        next: "update H7, or use another service",
        doc: "The schema declares the service, but this H7 build does not serve it yet.",
    },
    // The plugin host's manifest codes (h7_plugins_host::manifest).
    ErrorSpec {
        code: Code::new("h7/runs_parked"),
        title: "runs = \"with-thread\" is not built yet: the plugin runs at home",
        next: "remove runs, or keep it: the plugin works the same in 0.6.0",
        doc: "The manifest asks to run the plugin with each thread; 0.6.0 runs every plugin at \
              home, so the key changes nothing yet.",
    },
    ErrorSpec {
        code: Code::new("h7/manifest_invalid"),
        title: "A plugin's plugin.toml is not valid, so the plugin is not loaded",
        next: "fix the key the problem names; h7 plugin check <folder> lists every problem",
        doc: "The plugin's manifest has an error (an unknown key, a wrong type or a bad value), \
              so H7 does not load the plugin.",
    },
    ErrorSpec {
        code: Code::new("h7/needs_migrate"),
        title: "A plugin is plugin API v1 code, which this H7 does not load",
        next: "this H7 loads plugin API v2 only; port the plugin to schema = 3",
        doc: "The plugin's manifest is schema 1 or 2 (plugin API v1); H7 loads only schema 3 \
              plugins.",
    },
    // The thread system's codes (h7_threads::codes; Plan 9). h7/thread_exists
    // is declared by the thread service schema (thread.toml), so it is not here.
    ErrorSpec {
        code: Code::new("h7/thread_not_created"),
        title: "The thread does not exist yet",
        next: "create the thread first, then send to it",
        doc: "A message reached a thread address whose log has no thread.created entry. Threads are created by the threads service before anything is sent to them.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_bad_message"),
        title: "A thread got a message it cannot read",
        next: "the sender and this server disagree on the message; update the client",
        doc: "A letter carried a body that is neither a thread message nor a prompt reply. It was answered with this code and dropped.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_session_failed"),
        title: "The backend session did not start",
        next: "check the backend is installed (h7 doctor), then send again",
        doc: "Heating a thread starts its backend session (a CLI process or an API engine). It failed; the message that needed it was not sent. The source error names the backend's own code.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_state"),
        title: "A thread's state could not be read",
        next: "the thread rebuilds from its log on the next message; h7 log shows the entry",
        doc: "The thread's snapshot or log could not be read while it woke. Bad entries are skipped and counted; a store failure restarts the actor, which rebuilds from its log.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_cool_failed"),
        title: "Cooling a thread failed",
        next: "the thread was stopped anyway; its next message resumes it",
        doc: "The limits keeper cooled a thread: its backend session stopped but its warm state could not be saved, so the next heat resumes from the session id in its log.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_not_stopped"),
        title: "A thread's old process was not stopped cleanly",
        next: "try again, or restart H7",
        doc: "The thread's last backend process has not ended yet, or the end of its conversation could not be written to the log. Until that is settled the thread starts nothing new and does not change its backend.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_grant_failed"),
        title: "A thread's grant could not be made",
        next: "restart the server; if it stays, h7 log shows why the grant failed",
        doc: "Threads re-mint their grant at wake from the node key and the limits chain in their log. Minting, attenuating or verifying failed, so the thread runs without a grant and the Warden refuses what it sends.",
    },
    ErrorSpec {
        code: Code::new("h7/approval_denied"),
        title: "A tool call was denied",
        next: "change the plugin rule that denied it, or run the tool yourself",
        doc: "The approval gate denied a tool call: a plugin hook said no, the Warden refused the tool (tools, folder jail, budget), or nobody answered in time.",
    },
    ErrorSpec {
        code: Code::new("h7/rule_invalid"),
        title: "An approval rule is not valid",
        next: "fix the rule in config.toml [approvals] allow; h7 log shows which",
        doc: "A rule names more than H7 keeps (a compound command, a wrapper, a protected folder, another MCP server's tool), or a scope rules cannot be saved in. It allows nothing.",
    },
    ErrorSpec {
        code: Code::new("h7/rule_save_failed"),
        title: "An approval rule could not be saved",
        next: "the approval still counts for this session; check the disk, then approve again",
        doc: "A folder or global rule chosen with don't ask again could not be written to H7_HOME/threads/rules.json.",
    },
    ErrorSpec {
        code: Code::new("h7/spawn_refused"),
        title: "A child thread was refused",
        next: "raise the parent's budget or concurrency, or wait for a child to finish",
        doc: "The Warden refused a parent's spawn: its token or wall-clock budget ran out, or the child would be looser than the parent's grant. Spawns over the concurrency cap wait instead.",
    },
    ErrorSpec {
        code: Code::new("h7/helper_timeout"),
        title: "A helper call waited too long",
        next: "the helper call was dropped; it runs again on the next request",
        doc: "A helper call (titles, summaries) did not get a slot within [limits] helper_timeout_s.",
    },
    ErrorSpec {
        code: Code::new("h7/limited"),
        title: "The backend's plan limit is hit",
        next: "wait until the limit resets, then try again",
        doc: "The backend's last usage report said its plan limit is hit, so a helper call was refused before any CLI ran. It runs again once the reset time named in the report passes (five hours after the report when none was named).",
    },
    ErrorSpec {
        code: Code::new("h7/backend_helper_failed"),
        title: "A helper call gave no answer",
        next: "read the cause; check that the backend's CLI works (h7 doctor), then try again",
        doc: "A helper call (a short one-off model call for a plugin, such as a title) started the backend's CLI headless, but it timed out, failed or printed nothing H7 can read.",
    },
    ErrorSpec {
        code: Code::new("h7/hot_over_budget"),
        title: "Running threads use more memory than allowed",
        next: "stop a busy thread, or raise [limits] hot_memory_mb",
        doc: "The hot set is over [limits] hot_memory_mb and every hot thread is in a turn or already cooling, so the limits keeper cannot cool more. It tries again every tick.",
    },
    ErrorSpec {
        code: Code::new("h7/keeper_lagging"),
        title: "The limits keeper fell behind",
        next: "nothing to do: tier changes catch up on the next tick",
        doc: "Thread actors reported tier changes faster than the limits keeper read them; the oldest were counted and dropped.",
    },
    ErrorSpec {
        code: Code::new("h7/keeper_restarted"),
        title: "The limits keeper restarted",
        next: "nothing to do: the limits keeper restarted; h7 log shows the cause",
        doc: "The limits keeper task panicked and was restarted with backoff; its tier book is rebuilt from the threads' next reports.",
    },
    ErrorSpec {
        code: Code::new("h7/store_trouble"),
        title: "The store reported errors",
        next: "check the disk under H7_HOME; h7 log shows the store error",
        doc: "The log syncer or the index failed since the last check. Logs stay in memory until a sync succeeds; the index is rebuilt from logs.",
    },
    ErrorSpec {
        code: Code::new("h7/thread_no_reply"),
        title: "No reply from the thread",
        next: "the thread may be busy or parked; send again, h7 log shows where the letter stopped",
        doc: "A call to a thread, or to the placement actor, got no reply in time (the thread system waits 10 s by default). The letter may still be handled.",
    },
    ErrorSpec {
        code: Code::new("h7/grant_wider"),
        title: "The limits asked for are too wide",
        next: "ask for limits within the sender's grant; a child can only narrow its parent's",
        doc: "A thread create carried a limits chain that does not hold: a root level looser than the sender's verified grant, a child level looser than its parent's, or a parent chain that is not the parent's logged chain. Nothing was created.",
    },
    ErrorSpec {
        code: Code::new("h7/approval_timed_out"),
        title: "An approval prompt timed out",
        next: "nobody answered in time, so the tool was denied; send again and answer the prompt",
        doc: "A tool approval prompt stayed open longer than [approvals] prompt_timeout_s (10 minutes by default); the tool call was denied and the prompt closed.",
    },
    ErrorSpec {
        code: Code::new("h7/signature"),
        title: "A plugin build or the registry index failed its signature check",
        next: "nothing was installed; try again later, and report it if it keeps failing",
        doc: "H7 installs plugins only from its signed registry. The index, or a build in it, \
              did not match the keys this H7 trusts, so it was refused.",
    },
    // Accounts (accounts/src/error.rs).
    ErrorSpec {
        code: Code::new("h7/account_bad_folder"),
        title: "H7 cannot use this folder for an account",
        next: "choose another folder, or leave --folder out and H7 makes one",
        doc: "A chosen login folder must be an existing folder on a local disk that is no link, lies outside the workspaces and H7's own folder, and holds no other login.",
    },
    ErrorSpec {
        code: Code::new("h7/account_bad_name"),
        title: "This cannot be an account's name",
        next: "choose another name of 1 to 32 characters",
        doc: "Names have 1 to 32 characters, none of them control characters, are unique for a provider in any case, and are no word of the account commands.",
    },
    ErrorSpec {
        code: Code::new("h7/account_is_main"),
        title: "The main login is not an added account",
        next: "name one of the accounts you added",
        doc: "Main is the provider's usual login. H7 does not rename, move or remove it.",
    },
    ErrorSpec {
        code: Code::new("h7/account_main_changed"),
        title: "H7 was started with another main login",
        next: "restart H7 from your usual shell, or accept it: h7 account main {backend}",
        doc: "The variable that names the provider's login folder is not what it was when the first account was added, so Main would be somebody else's login.",
    },
    ErrorSpec {
        code: Code::new("h7/account_missing"),
        title: "The account's folder is missing or not its own",
        next: "put it back, or run h7 account folder {backend} {name} <new path>",
        doc: "H7 starts nothing in a folder that is gone or lacks the account's marker, and never uses another account instead. A removed account counts as missing.",
    },
    ErrorSpec {
        code: Code::new("h7/account_not_ready"),
        title: "The account's login is not finished",
        next: "on the computer H7 runs on: h7 account login {backend} {name}",
        doc: "Nothing starts on an account until you signed in and confirmed that it is the right one.",
    },
    ErrorSpec {
        code: Code::new("h7/account_not_writable"),
        title: "H7 cannot write in the account's folder",
        next: "free some space or fix its permissions",
        doc: "The provider's program keeps the login and the chats in this folder. The cause line has the system's reason.",
    },
    ErrorSpec {
        code: Code::new("h7/account_unknown"),
        title: "There is no such account",
        next: "/account shows them",
        doc: "Names are compared without their case, within one provider.",
    },
    ErrorSpec {
        code: Code::new("h7/login_protected"),
        title: "This holds a login",
        next: "nothing to do: the login is only for the provider's own program",
        doc: "An agent or a plugin asked for the file a provider's login is in. H7 refuses that whatever rules there are. It cannot see what a command in a shell opens.",
    },
    ErrorSpec {
        code: Code::new("h7/accounts_changed"),
        title: "Your accounts were changed",
        next: "nothing to do if it was you; else look at h7 account list and h7 account agreed",
        doc: "An account, the default or an agreement changed. H7 says so whoever did it, because a program that runs under your name can change accounts.toml.",
    },
    ErrorSpec {
        code: Code::new("h7/accounts_not_saved"),
        title: "accounts.toml could not be saved",
        next: "check that H7_HOME is writable and its disk is not full, then try again",
        doc: "The file is replaced whole or not at all, so the old one is as it was.",
    },
    ErrorSpec {
        code: Code::new("h7/accounts_unreadable"),
        title: "H7 cannot read accounts.toml",
        next: "fix the file, then try again",
        doc: "A list that cannot be read is never taken for an empty one and never overwritten. The usual logins go on working.",
    },
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RegistryError {
    #[error("error code {0} is declared twice")]
    Duplicate(Code),
    #[error("the error registry is already installed")]
    AlreadyInstalled,
}

impl Coded for RegistryError {
    /// A duplicate is a schema mistake (`h7/registry_invalid`); a second
    /// [`install`] is a bug in H7 (`h7/internal`).
    fn code(&self) -> Code {
        match self {
            RegistryError::Duplicate(_) => REGISTRY_INVALID,
            RegistryError::AlreadyInstalled => INTERNAL,
        }
    }
}

/// Every known error, by code.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    specs: BTreeMap<Code, &'static ErrorSpec>,
}

impl Registry {
    pub fn from_parts(parts: &[&'static [ErrorSpec]]) -> Result<Registry, RegistryError> {
        let mut specs = BTreeMap::new();
        for part in parts {
            for spec in part.iter() {
                if specs.insert(spec.code, spec).is_some() {
                    return Err(RegistryError::Duplicate(spec.code));
                }
            }
        }
        Ok(Registry { specs })
    }

    /// [`BUILTIN`] alone (its tests prove it has no duplicates). Should a
    /// bad merge ever add one, the first spec for a code wins, so the
    /// registry loses one title rather than every one.
    pub fn builtin() -> Registry {
        Registry::first_wins(BUILTIN)
    }

    /// `specs`, keeping the first spec for each code.
    fn first_wins(specs: &'static [ErrorSpec]) -> Registry {
        let mut map = BTreeMap::new();
        for spec in specs {
            map.entry(spec.code).or_insert(spec);
        }
        Registry { specs: map }
    }

    pub fn get(&self, code: Code) -> Option<&'static ErrorSpec> {
        self.specs.get(&code).copied()
    }

    /// Looks a code up by its text (a code that came over the wire).
    pub fn by_text(&self, text: &str) -> Option<&'static ErrorSpec> {
        self.specs
            .values()
            .copied()
            .find(|s| s.code.as_str() == text)
    }

    /// Every spec, in code order (alphabetical), for docs and `/help`.
    pub fn iter(&self) -> impl Iterator<Item = &'static ErrorSpec> + '_ {
        self.specs.values().copied()
    }

    pub fn len(&self) -> usize {
        self.specs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }
}

static GLOBAL: OnceLock<Registry> = OnceLock::new();

/// Installs the server's registry once, at start.
pub fn install(registry: Registry) -> Result<(), RegistryError> {
    GLOBAL
        .set(registry)
        .map_err(|_| RegistryError::AlreadyInstalled)
}

/// The installed registry, or [`BUILTIN`] before [`install`]. Call it
/// where it is used; a reference kept from before [`install`] stays on
/// the fallback.
pub fn global() -> &'static Registry {
    static FALLBACK: OnceLock<Registry> = OnceLock::new();
    GLOBAL
        .get()
        .unwrap_or_else(|| FALLBACK.get_or_init(Registry::builtin))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_duplicate_in_the_builtin_list_keeps_the_first_spec() {
        static DUP: &[ErrorSpec] = &[
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "first",
                next: "",
                doc: "",
            },
            ErrorSpec {
                code: Code::new("h7/test_dup"),
                title: "second",
                next: "",
                doc: "",
            },
        ];
        let reg = Registry::first_wins(DUP);
        assert_eq!(reg.len(), 1);
        assert_eq!(
            reg.get(Code::new("h7/test_dup")).map(|s| s.title),
            Some("first")
        );
    }
}
