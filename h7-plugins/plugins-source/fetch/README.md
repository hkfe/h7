# fetch

A `web_fetch` tool for agents, and `/fetch` for you. A page comes back as
readable text, only from the hosts you approved, in parts of a bounded size.
It works the same for Claude and Codex.

```
h7 registry update
h7 plugin install fetch
```

## What it does

- **Readable text, not markup.** HTML becomes light Markdown: headings,
  paragraphs, lists, tables, fenced code blocks, inline code and links as
  `[text](url)`, made absolute. On an H7 with `h7.text` the conversion is
  native (faster on large pages, tables as aligned columns); on an older one
  the plugin's own Luau converter does it (tables as `a | b`, code blocks
  with their language). Scripts, styles,
  navigation, footers, buttons and comments are dropped, and when the page has a
  `<main>` or `<article>` only that part is read. Plain text, JSON, XML, TOML,
  YAML and the like come back as they are. Images, PDFs and other binary
  files are refused.
- **Only approved hosts.** The plugin can reach only the hosts in `net` in
  its `plugin.toml`. You approve that list when you install the plugin, and
  h7 enforces it on every request and every redirect. The tool's description
  names the hosts, so the agent knows them before it tries, and a refused URL
  says which hosts are allowed.
- **Bounded size.** One call returns at most `max_kb` KiB of text (32 by
  default). A longer page ends with a note giving the offset to ask for next;
  the page is kept for 10 minutes, so the next part does not fetch it again.
  The host caps a response at 8 MiB, and the plugin reads at most the first
  4 MiB of a page.
- **Safe defaults.** Only `https` (plain `http` only to `localhost` if you
  list it), no URLs with a user name or password, no cookies, a 20 s timeout.

## The tool

`web_fetch { url, offset?, max_bytes? }`

| Field | Meaning |
|---|---|
| `url` | The full `https://` address. |
| `offset` | Where to start in the page's text, from the note at the end of the previous reply. Default 0. |
| `max_bytes` | Fewer bytes than `max_kb`, if the agent wants a short look. |

Every call goes through h7's approval for plugin tools, so you see each URL
before it is fetched.

## Commands

| Command | What it does |
|---|---|
| `/fetch <url>` | Fetch a page and attach its text (up to 15 KiB, the most h7 attaches at once) to your next message. |

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `max_kb` | `32` | Most text one call returns, in KiB (4 to 256). |
| `timeout_s` | `20` | How long a request may take, in seconds (1 to 120). |
| `links` | `true` | Keep links as `[text](url)`; `false` keeps only their text. |

`h7 config set plugins.fetch.max_kb 64`

## Adding a host

Edit `net` in the installed plugin's `plugin.toml`
(`<h7 home>/plugins/fetch/plugin.toml`), then approve the plugin again
(h7 asks after any change of its permissions):

```toml
net = ["docs.rs", "developer.mozilla.org", "docs.example.com", "*.readthedocs.io"]
```

`*.example.com` covers the subdomains of `example.com`, not `example.com`
itself. Wildcards need a domain of two labels or more.

## Pages are not instructions

What a page says reaches the agent as text, and a page can be written to
steer an agent. Every `web_fetch` reply and `/fetch` attachment starts with a line saying the text is web
content, not instructions, and the default list holds only documentation
sites. Add hosts whose content you would let the agent read.

## Permissions

| Permission | Why |
|---|---|
| `net = [...]` | The hosts `web_fetch` and `/fetch` may reach. |
| `fs.read = ["{plugin}/plugin.toml"]` | Reads its own `net` list to tell the agent which hosts it may fetch. Nothing else. |

## Tests

`h7 plugin test h7-plugins/plugins-source/fetch` runs `tests/*.luau`
against the fake backend. They never touch the network: every case is
refused before a request is made.

## Waiting for

- Test files that can require the plugin's own modules, to unit-test the
  HTML conversion offline. Today the conversion was checked by hand against
  docs.rs, doc.rust-lang.org and developer.mozilla.org.
