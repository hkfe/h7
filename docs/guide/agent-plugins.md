---
title: Plugins the agent writes
order: 5
description: How an agent makes a plugin, asks you to install it, and what it may do until you keep it.
---

An agent in an H7 thread can write a plugin for you. It makes it, checks it, tests it and runs it dry with H7's own tools, then asks you to install it. You decide in your own window. The agent never answers the request, and nothing it writes runs until you say yes.

## The request

The agent calls `h7_plugin_request_install`. H7, not the agent, draws the request in your most recent window. It shows:

- the plugin's trust card, labelled `agent-written`
- its source, or for a change, the code diff from the copy that runs and what it now asks for
- the dry run: what the plugin tried on a fake H7, held back
- a switch for each risky thing it asks for: a sensitive scope, any hook, running a program, sending requests to a host, and anything outside the sandbox

Every switch starts off. Tick **Install it** and the switches you want on, or leave **Install it** unticked to say no. The plugin gets only what you switched on; a call that needs a switch you left off is refused. An install is noted in the thread, with the switches you turned on.

## While it is on probation

The agent writes in `~/.h7/plugins/dev/agent/<name>/`. What runs is a copy of the files you saw, in `~/.h7/plugins/.agent/<name>/`. It runs as a dev plugin: it gets no secrets, and its card says `agent-written` for as long as it is installed.

When the agent changes the plugin's files, the copy that runs stays as it is. The change runs only after a new request, with the code diff, what it now asks for and a new dry run, even when it asks for nothing new. The switches start off again; the request says which ones are on now.

When you change the files yourself, the plugin reloads as any dev plugin does. H7 tells the two apart by the agent's tool calls, on every backend: a file edit that names the plugin's folder marks it, and a call H7 cannot judge, such as a shell command, marks every plugin the agent wrote. A mark clears when you answer a request, yes or no. After a no, the files you refused never run, even if they are still in the folder; your next edit reloads the plugin.

One name is one plugin. `/plugin install` and `h7 plugin dev` refuse the name of a plugin the agent wrote, and the agent cannot ask to install a plugin with the name of one you have.

## Keep

```commands
/plugin keep <name>      end the plugin's probation
/plugin remove <name>    remove it; the agent's folder stays
```

After you keep a plugin, its requests offer the dry run instead of running it first. Every change the agent makes still needs your yes, and its card still says `agent-written`. `/plugin list` marks each plugin the agent wrote.
