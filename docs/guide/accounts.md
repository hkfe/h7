---
title: Several accounts
order: 5
description: Stay signed in to any number of accounts of one provider, and move a thread between them by hand with /account.
---

**You do not need this to start.** H7 uses the login your agent CLI already has: sign in to Claude Code once by running `claude` in a terminal, and every thread runs on that login, called **Main**. Nothing here has to be set up first. Read on only if you want a second login.

Say you have a personal and a work login for Claude Code. H7 can stay signed in to both, and to as many more as you have, and each thread runs on the one you choose. Your usual login is called **Main**. Every other account gets a name you pick, such as Work.

Only you move a thread to another account. H7 never does it by itself, also not at a usage limit, and at a limit it does not propose another account.

This works for Claude Code and Codex.

**Experimental:** so far this was tested with made-up logins only, not with two real accounts. If something looks wrong, please [report it](https://github.com/hkfe/h7/issues).

## Add an account

In a terminal on the computer that runs H7 (over ssh if that is another one):

```
h7 account add claude Work
```

1. H7 makes a folder for the login and says where it is.
2. It asks whether to use your usual `CLAUDE.md` there too (Claude Code only).
3. Claude Code's own login opens its sign-in page in your browser. Your password goes only there: H7 does not ask for it, and sees neither it nor the token. Your browser may be signed in to another account: check the name before you approve.
4. Claude Code says who is signed in, and H7 asks whether that is the account you want. Only your `y` makes it ready.

Without a name, H7 asks for one. In the desktop app, **Add an account** under the list of `/account` opens a terminal window that does the same.

Then in a thread, type `/account work`. There is no number at which this stops: run `h7 account add` again for each further account, with a name of its own. You need no restart. Only a window that you opened before H7 had accounts must be closed and opened again, after `h7 stop`.

For Codex, write `codex` instead of `claude`. Words after `--` go to the provider's login:

```
h7 account add codex Work -- --device-auth
```

A name has 1 to 32 characters, and capitals make no difference. One name may be used once for each provider. Put quotes around a name with a space.

## Move a thread

```commands
/account                   choose one of this thread's provider from a list
/account all               the accounts of every provider; > marks where the thread is
/account work              move this thread to Work
/account main              move it back to your usual login
/account codex work        move it to Work of another provider
/account default work      start new threads on Work; open threads stay where they are
/account fresh             stay on this account, in a new chat with the conversation so far
/account agree work        agree that text may go to Work, without moving the thread
```

The first time text would go from one account to another, H7 asks. After the question, `/account work yes` agrees and moves; if you chose from the list, so does `[Move]`. The answer counts for that direction, in all your threads.

**Nothing is sent until your next message.** On an account that is new to the thread, that message takes the conversation along: what was said, the commands and file contents, up to a fixed size. The thread's notice names what was left out. On an account it had before, the thread goes on in its earlier chat there and gets only what it missed.

| | After a move |
| --- | --- |
| The model you chose | stays with the same provider; a model you did not choose becomes the account's own default |
| The mode | `default`, `acceptEdits` and `plan` stay; any other becomes `default`, which asks |
| Approvals for this thread only | cleared |
| Approvals for a folder, or everywhere | still apply, on every account |
| Images in earlier messages | not sent along |

A thread that is working moves when it is done: when no turn, waiting message, open approval, open question or working subagent is left. Until then, choosing the account it is on takes the move back. If the move cannot be made, the messages you wrote for it stay in the queue. Only you can send them, with "send now"; no plugin can. An agent that another thread started cannot move. It stays on its account when the thread that started it moves.

If the provider cannot reopen a chat, H7 says so and suggests `/account fresh`. It does not start over by itself, because sending the whole conversation again uses more of your plan.

## Look after the accounts

```commands
h7 account list                      the accounts H7 knows; starts no program
h7 account status                    ask each provider's program whether it is signed in
h7 account status work               all that the program says about Work
h7 account login work                sign in again; nothing runs on Work until you confirm
h7 account rename work Office        another name; the chats and the login stay
h7 account default claude work       start new Claude Code threads on Work
h7 account agreed                    where you agreed that text may go
h7 account agreed --forget main work   ask again before text goes from Main to Work
h7 account folder work /new/path     say where you moved its folder; it needs a new login
h7 account main claude               accept the login this shell has as Main
h7 account remove work               forget the account
```

`h7 account help` lists them too. If two providers have an account of the same name, put the provider first: `h7 account login codex work`. To see the commands of a login without running them, add `--print`.

**Sign in as the same person.** After `h7 account login work`, H7 asks whether it is the same account as before. If it is not, answer no and add that account under a name of its own: the chats and what you agreed to belong to the old one. If you do keep the name for another account, each thread there starts a new chat with your next message, which also sends the conversation so far to that account. H7 asks again before text from your other accounts goes there. The same holds for Main.

**Removing keeps the folder.** H7 offers to sign out and says where the folder is. Delete it yourself if you do not want its chats. Threads on a removed account can still be read, and `/account main` moves them. If new threads started on it, they start on Main from then on, and H7 says so.

**Signing out of one account does not sign you out of the others**, since each has its own folder. If a login does sign Main out, H7 says so.

## What a new account lacks

An account has a folder of its own, so it starts without what is in your usual one:

- your settings, hooks, skills, MCP servers and allow rules
- the notes that Claude Code kept about your projects
- your `AGENTS.md` (Codex)
- your `CLAUDE.md` (Claude Code), unless you said yes when you added the account

To have the same there, set it up again in that folder. `h7 account login work --print` shows where it is. Look before you copy a settings file: it can hold a key, and then that key pays. **Never copy a login file** (`.credentials.json` or `auth.json`). Two copies of a login can end each other.

A project's own files, such as its `CLAUDE.md` and `.claude/settings.json`, apply on every account.

Claude Code deletes its chats after 30 days, unless `cleanupPeriodDays` in that folder's `settings.json` says otherwise. H7's own log of the thread stays, so `/account fresh` can go on from it.

## Who pays

Requests of a thread on Work go through Work's login. H7 therefore starts the provider's program there without the keys, addresses and cloud settings of your shell, such as `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`, and names what it leaves out. Commands the agent runs in that thread do not see them either: if your tests need such a key, run them on Main. Main keeps your shell's variables.

A settings file can still name a key or another address. H7 looks for these in the project and in the account's folder, and asks before it sends anything. It cannot see settings that your organization manages on the computer.

The first answer after a move uses more than usual, because the conversation is sent again. If a plan goes on with paid extra usage, the status line says so.

## Who can read what

- **The account you move to gets the conversation.** If it belongs to an organization, its admins may be able to read it. Claude Code may also keep notes from it for later threads in that project.
- **Agents run as you.** An agent with a shell can read every account's folder, as it can read your usual login today, and can run `h7 account`. H7 shows a notice when the accounts change, but it is not a wall. For a wall, use separate users of the computer, or containers.
- **Other devices cannot change accounts** unless you pair them for it: `h7-server pair <name> <key> --tools '*,accounts:use'`. Plugins never can.
- **On Windows, who else can read a login depends on the folder it is in.** H7 sets no rights of its own there. The usual place, in your user folder, is closed to other normal users; if you choose another folder, check that it is too.
- **H7 keeps no password, token or email address.** `accounts.toml` in the H7 home has the names, the folders and what you agreed to.

## Your provider's terms

The terms of each provider decide what you may use several accounts for. H7 cannot tell whether your use is allowed, and that it is possible here does not mean that it is.

- Read them for each account: [Anthropic, for consumers](https://www.anthropic.com/legal/consumer-terms) and [for businesses](https://www.anthropic.com/legal/commercial-terms), or [OpenAI](https://openai.com/policies/terms-of-use/) and [its service terms](https://openai.com/policies/service-terms/). An employer or school may have rules of its own.
- Use only accounts that are yours. The consumer terms of both do not let you share a login with someone else.
- Look for what they say about usage limits. OpenAI's terms name getting around rate limits as something you may not do, and Anthropic's name bypassing its protective measures. If you want several accounts for that, ask the provider first.

Claude Code's own guide has a section on [several accounts](https://code.claude.com/docs/en/authentication#log-in-with-multiple-accounts), such as one for work and one for yourself.

## Known gaps

- **Login saved** means that the provider's program has a login. One that you revoked on the website still looks saved; the next message then fails and says how to sign in.
- H7 does not know who is signed in. If you sign in to Main as someone else outside H7, it cannot notice.
- All accounts of a provider share the model list of Main. A model that an account's plan lacks gives an error; choose another with `/model`.
- `h7 --resume` lists the chats that Claude Code itself made only for Main. Threads made in H7 are listed for all accounts.
- H7 refuses Claude Code's `--console` login for an added account: it is kept in a place that all accounts share, and could sign you out of Main.
- Other agents, such as Gemini and OpenCode, have one login in H7.
- The desktop app moves a chat with `/account` or `/account work`, and asks in a system dialog each time. **Add an account** under its list opens a terminal window for the login. `/account default`, `/account fresh` and `/account agree` are for the terminal.

## When something is wrong

| H7 says | Do this |
| --- | --- |
| `Work is signed out` or `The login of Work is not finished` | `h7 account login work` on the computer that runs H7 |
| `Work's folder is missing` | Put it back, or mount its disk. If you moved it, use `h7 account folder`. A copy of the H7 home finds its accounts missing too, so that it cannot use the logins of the original |
| `H7 was started with another login folder` | `CLAUDE_CONFIG_DIR` or `CODEX_HOME` is not what it was when you added the account. Run `h7 stop`, then open H7 from your usual shell, or accept the new folder with `h7 account main claude`. Threads on Main then start new chats there, which get their conversations so far; H7 says so and asks |
| `H7 cannot read accounts.toml` | Correct the line it names. Threads on Main go on |
| A login that works in one terminal is signed out over ssh, or for H7 (Mac) | The macOS Keychain can be locked in an ssh session. Sign in from a terminal on the Mac itself |

When an account cannot be used, H7 sends nothing and does not use another one.

Leave the `accounts` folder of the H7 home out of your backups, since a restored login is a copy. Uninstalling H7 deletes that folder with the logins and chats in it. On a Mac, sign out of each account first: the logins themselves are in the Keychain.
