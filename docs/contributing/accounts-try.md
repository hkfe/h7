# Try several accounts with made-up logins

This runs the real `h7-server` and the real window on macOS, with a fake
`claude` and accounts that do not exist. Everything lives in
`/tmp/h7-try`. Your `~/.h7`, `~/.claude`, `~/.codex` and the keychain are
not used: the terminal gets another `HOME` and `H7_HOME`, and the only
`claude` and `codex` it finds are the fake ones.

[Several accounts](../guide/accounts.md) says what the feature does. Tests
with real logins are in
[the hand tests](../superpowers/specs/2026-12-28-h7-accounts-hand-tests.md).

## 1. Build

In the folder of your checkout:

```sh
cargo build -p h7-server -p fake-claude
(cd clients/tui && npm ci && npm run build)
```

## 2. Set up the terminal

Still in the folder of your checkout. Paste this into **every** terminal you
use here. It changes only that terminal.

```sh
export H7_SRC="$PWD"
export TRY=/tmp/h7-try
for v in $(env | cut -d= -f1 | grep -E '^(ANTHROPIC|CLAUDE|CODEX|OPENAI|H7)_|^CLAUDECODE$' | grep -v '^H7_SRC$'); do unset "$v"; done
mkdir -p "$TRY/user" "$TRY/bin" "$TRY/project"
export HOME="$TRY/user" H7_HOME="$TRY/home"
export H7_SERVER="$H7_SRC/target/debug/h7-server"
export PATH="$TRY/bin:/usr/bin:/bin:/usr/sbin:/sbin"
cd "$TRY/project"
```

## 3. Make the fake programs

Once. The fake `claude` keeps a made-up name as its "login" in the folder it
is started with, as the real one keeps its login. Each of its answers says
which folder it ran with, and what it was sent is in
`/tmp/h7-try/project/fake-claude.log`.

```sh
cat > "$TRY/bin/claude" <<'EOF'
#!/bin/sh
try=/tmp/h7-try
folder=${CLAUDE_CONFIG_DIR:-$try/main-login}
login="$folder/made-up-login"
case "$1 $2" in
"--version "*) echo "2.1.350 (Claude Code)" ;;
"auth login")
  printf 'Made-up name to sign in as: '
  read -r who
  mkdir -p "$folder" && echo "$who" > "$login"
  echo "Login successful." ;;
"auth logout") rm -f "$login" ;;
"auth status")
  if [ -f "$login" ]; then
    echo "{\"loggedIn\": true, \"authMethod\": \"claude.ai\", \"email\": \"$(cat "$login")@example.test\"}"
  else
    echo '{"loggedIn": false, "authMethod": "none"}'; exit 1
  fi ;;
*)
  if [ ! -f "$login" ]; then echo "Not logged in" >&2; exit 1; fi
  say="I am $(cat "$login"), in $folder"
  n=0
  while [ $n -lt 50 ]; do
    [ $n = 0 ] && echo '{"type":"system","subtype":"init","session_id":"s","model":"opus","cwd":".","tools":[]}'
    echo "{\"type\":\"assistant\",\"session_id\":\"s\",\"message\":{\"id\":\"m$n\",\"role\":\"assistant\",\"model\":\"opus\",\"content\":[{\"type\":\"text\",\"text\":\"$say\"}]}}"
    echo '{"type":"result","subtype":"success","is_error":false,"session_id":"s","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}'
    n=$((n + 1))
  done > fake-claude.jsonl
  exec "$try/bin/fake-claude" "$@" ;;
esac
EOF
printf '#!/bin/sh\necho "no Codex here" >&2\nexit 1\n' > "$TRY/bin/codex"
chmod +x "$TRY/bin/claude" "$TRY/bin/codex"
cp "$H7_SRC/target/debug/fake-claude" "$H7_SRC/clients/tui/dist/h7" "$TRY/bin/"
echo '{"chat_ids":true}' > "$TRY/project/fake-claude.control.json"
echo '{"line_delay_ms":300}' > "$TRY/project/fake-claude.chaos.json"
mkdir -p "$TRY/main-login" && echo "usual" > "$TRY/main-login/made-up-login"
command -v claude h7
```

The last line must print `/tmp/h7-try/bin/claude` and `/tmp/h7-try/bin/h7`.
If it does not, stop.

## 4. Add the accounts

```sh
h7 account add claude Work
h7 account add claude Lab
```

Answer `n` to the question about CLAUDE.md, type a made-up name such as
`worker` to sign in as, then `y`. Each ends with `... is ready`. Add as many
as you like, then look:

```sh
h7 account status claude
```

It lists `Main`, `Work` and `Lab`, each with `login saved`.

## 5. Start the server and a window

The server listens on its own socket only, so it does not meet another H7:

```sh
"$H7_SERVER" serve --listen "pipe:$H7_HOME/run/h7.sock" > "$TRY/server.out" 2>&1 &
h7
```

| Type in the window | What you see |
| --- | --- |
| `remember APPLE` | `I am usual, in /tmp/h7-try/main-login` |
| `/account` | Main, Work and Lab; Main is marked. Leave with esc |
| `/account work` | a question: the conversation would go from Main to Work. Nothing moved |
| `/account work yes` | `This thread is on Claude Code (Work) now.` The status line says Work. A line says that the agreed accounts were changed: that was you |
| `remember BANANA` | `I am worker, in /tmp/h7-try/home/accounts/...` |
| `/account main` | asks again: this is the other direction |
| `/account main yes` | back on Main, in its earlier chat |
| `remember CHERRY` | `I am usual, ...` again |
| `/account lab` | asks about text from Main and Work, since both are in the conversation |

H7 asks before it takes a yes: `/account work yes` without the question first
only shows the question.

The line `Thinking…` can stay after the fake's answer is done. Go on typing.
After a few minutes without a key the screen saver opens, and it takes the
first key you press.

Leave the window with ctrl+c twice. What each account was sent:

```sh
grep -E '"type":"user"' "$TRY/project/fake-claude.log"
```

The message to Work holds the conversation so far, with APPLE. The next one to
Main holds BANANA and CHERRY, and not APPLE, which Main knows from its chat.

To see an account that signed out, sign Work out behind H7's back:

```sh
rm "$H7_HOME"/accounts/*/made-up-login
h7 account status claude
```

Work and Lab are signed out, Main is not. Open the window again with `h7` and
type `/account work`: it says `Work is signed out. Nothing was sent.` The
command stays in the input box; ctrl+c clears it. Then leave with ctrl+c
twice.

## 6. Clean up

```sh
h7 stop
cd / && rm -rf /tmp/h7-try
```

Close the terminal: its `HOME` is the folder you deleted.
