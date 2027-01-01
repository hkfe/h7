# Several accounts: hand tests

The tests of section 15.2 of
[the design](2026-12-28-h7-accounts-design.md), as steps to type. Only you
run them, never an agent: they use real logins. The numbers in brackets are
the numbers in section 15.2.

| Part | What | Needs | Time |
| --- | --- | --- | --- |
| 1 | Logins stay apart [1]; logging out of one leaves the others [2] | two accounts, no H7 | about 30 minutes |
| 2 | Five accounts in H7, moved by hand [8] | a build with the finished feature | about 60 minutes |
| 3 | The other tests [3] to [7], [9] to [15] | see each test | when you have time |

**Do part 1 first.** If it fails on a system, "one account = one folder" is
wrong there: stop, and do not use accounts in H7 on that system.

## Before you start

- Use only accounts that are yours. With fewer than five, run part 2 with
  those you have. Two is enough for part 1.
- Read what the providers' terms say about several accounts
  ([links](../../guide/accounts.md#your-providers-terms)). No test here needs
  an account to be at its limit.
- Never copy a login file (`.credentials.json`, `auth.json`).
- Use a new terminal window, not one inside Claude Code, Codex or H7.
- When you report a result, leave out email addresses and tokens. "Shows
  account A" is enough.

### Set up the terminal (macOS and Linux)

Paste this into **every** new terminal you use for these tests. It works in
zsh and bash. It changes only that window.

```sh
for v in $(env | cut -d= -f1 | grep -E '^(ANTHROPIC|CLAUDE|CODEX|OPENAI)_|^CLAUDECODE$'); do unset "$v"; done

export T="$HOME/h7-login-test"
mkdir -p "$T/project" && cd "$T/project"

ca() { local n="$1"; shift; mkdir -p "$T/claude-$n"; CLAUDE_CONFIG_DIR="$T/claude-$n" ANTHROPIC_CONFIG_DIR="$T/claude-$n/anthropic" claude "$@"; }
cx() { local n="$1"; shift; mkdir -p "$T/codex-$n"; CODEX_HOME="$T/codex-$n" codex "$@"; }
```

The first line makes this window forget keys and login folders. After that,
`ca a ...` runs `claude` on test login `a`, and `cx a ...` runs `codex` on it.

If you normally set `CLAUDE_CONFIG_DIR` or `CODEX_HOME` yourself, your usual
login is in that folder. Where a step below runs plain `claude` or `codex`,
set the variable again for that one command.

### Set up the terminal (Windows, PowerShell)

```powershell
Get-ChildItem Env: | Where-Object Name -match '^(ANTHROPIC|CLAUDE|CODEX|OPENAI)_|^CLAUDECODE$' | ForEach-Object { Remove-Item "Env:$($_.Name)" }
$T = "$env:USERPROFILE\h7-login-test"
New-Item -ItemType Directory -Force "$T\project" | Out-Null; Set-Location "$T\project"
function ca { $n = $args[0]; $rest = @($args | Select-Object -Skip 1); New-Item -ItemType Directory -Force "$T\claude-$n" | Out-Null
  $env:CLAUDE_CONFIG_DIR = "$T\claude-$n"; $env:ANTHROPIC_CONFIG_DIR = "$T\claude-$n\anthropic"
  try { claude @rest } finally { Remove-Item Env:CLAUDE_CONFIG_DIR, Env:ANTHROPIC_CONFIG_DIR } }
function cx { $n = $args[0]; $rest = @($args | Select-Object -Skip 1); New-Item -ItemType Directory -Force "$T\codex-$n" | Out-Null
  $env:CODEX_HOME = "$T\codex-$n"
  try { codex @rest } finally { Remove-Item Env:CODEX_HOME } }
```

Nobody has run this PowerShell version yet. If `ca a auth status` does not
make a folder `claude-a` in `h7-login-test`, stop and say so.

### Write down

```sh
claude --version
codex --version
```

H7 needs Claude Code 2.1.346 or newer and Codex 0.178.0 or newer.

## Part 1: the two that matter most

### 1. Logins stay apart [1]

**Claude Code**

1. Look at your usual login. This only reads:

   ```sh
   claude auth status
   ```

2. Sign in to the first account. **Check the name in the browser** before
   you approve: it may still be signed in to another account. A private
   window helps.

   ```sh
   ca a auth login
   ```

3. Sign in to the second account. The page must show another account than in
   step 2:

   ```sh
   ca b auth login
   ```

4. Look at all three:

   ```sh
   ca a auth status
   ca b auth status
   claude auth status
   ```

   **Pass:** `a` shows the first account, `b` the second, and the last one
   shows the same as in step 1.

5. Let both answer, in this order. The second `a` matters:

   ```sh
   ca a -p "Answer only: OK A"
   ca b -p "Answer only: OK B"
   ca a -p "Answer only: OK A again"
   ```

   **Pass:** three answers, and no new login.

6. Restart the computer. Open a terminal, set it up again, and repeat steps 4
   and 5. **Pass:** the same.

**Codex**

7. The same with Codex:

   ```sh
   codex login status
   cx a login
   cx b login
   cx a exec --skip-git-repo-check "Answer only: OK A"
   cx b exec --skip-git-repo-check "Answer only: OK B"
   cx a exec --skip-git-repo-check "Answer only: OK A again"
   ```

   `cx a login status` does not name the account. To see which one it is, run
   `cx a`, type `/status`, then leave with ctrl+c. Do the same for `b`.

   **Pass:** `a` and `b` show their own account, and all three answer.

8. Restart and repeat the two `/status` looks and the three messages.

Do this once on each system you use: macOS, Linux, Windows.

### 2. Logging out of one leaves the others [2]

Test 1 must have passed. The logins of test 1 are still there.

**Claude Code**

1. Log out of `b`, and only of `b`:

   ```sh
   ca b auth logout
   ```

2. Look at all three, then send a message on the two that must remain:

   ```sh
   ca b auth status
   ca a auth status
   claude auth status
   ca a -p "Answer only: OK A"
   claude -p "Answer only: OK usual"
   ```

   **Pass:** `b` is signed out. `a` and your usual login are signed in as
   before, and both answer.

3. `b` itself must fail, and must not answer through another login:

   ```sh
   ca b -p "Answer only: OK B"
   ```

   **Pass:** an error about the login. **Fail, and important:** any answer.

4. Sign in to `b` again and check that `a` did not notice:

   ```sh
   ca b auth login
   ca a -p "Answer only: OK A"
   ```

**Codex, with the login in a file**

5. Make both use a file, then sign in again:

   ```sh
   cx a logout; cx b logout
   printf 'cli_auth_credentials_store = "file"\n' > "$T/codex-a/config.toml"
   printf 'cli_auth_credentials_store = "file"\n' > "$T/codex-b/config.toml"
   cx a login
   cx b login
   ```

   In PowerShell, write the two files with
   `Set-Content "$T\codex-a\config.toml" 'cli_auth_credentials_store = "file"'`
   and the same for `codex-b`.

6. Log out of `b` and look:

   ```sh
   cx b logout
   cx b login status
   cx a login status
   codex login status
   cx a exec --skip-git-repo-check "Answer only: OK A"
   codex exec --skip-git-repo-check "Answer only: OK usual"
   ```

   **Pass:** only `b` is signed out; `a` and your usual login answer.

**Codex, with the login in the system's keyring**

7. Repeat steps 5 and 6 with `keyring` in place of `file`. If this one fails
   and the one with files passes, write that down: H7 must then insist on
   `file`.

### What part 1 decides

| Result | Then |
| --- | --- |
| Both pass | Go on with part 2 |
| Test 1 fails for a provider | Two accounts of it cannot live side by side on that system. Stop there |
| Test 2, a logout ends another login | The same: stop there |
| Test 2 fails only with `keyring` | Go on, with `file`, and tell the developer |

## Part 2: five accounts in H7 [8]

This uses your usual login as **Main** and four more: **Work**, **Lab**,
**Uni** and **Side**. The steps use Claude Code. H7 gets a home of its own, so
your real `~/.h7` is not touched.

### Build and start

1. In the folder of the branch with the finished feature. This builds for
   several minutes and uses most of the computer, so let no other build run:

   ```sh
   H7_DIST="$HOME/h7-accounts-build" bash devtools/scripts/build
   ```

2. Stop any other H7 0.6 server on this computer, because two cannot use the
   same local port: run `h7 stop` in your usual terminal, once its threads
   are idle.

3. In a new terminal, set it up as above. Then add this, also in every other
   terminal of part 2:

   ```sh
   export H7_HOME="$HOME/h7-accounts-test"
   export PATH="$HOME/h7-accounts-build:$PATH"
   command -v h7
   ```

   It must print the path in `h7-accounts-build`. If not, stop: the next
   steps would change your real H7.

On Windows, in PowerShell: `$env:H7_DIST = "$env:USERPROFILE\h7-accounts-build"`
and `devtools\scripts\build.cmd` for step 1, then
`$env:H7_HOME = "$env:USERPROFILE\h7-accounts-test"`,
`$env:PATH = "$env:USERPROFILE\h7-accounts-build;$env:PATH"` and
`Get-Command h7` for step 3.

### Add the four

4. One after the other. Check the name in the browser each time:

   ```sh
   h7 account add claude Work
   h7 account add claude Lab
   h7 account add claude Uni
   h7 account add claude Side
   ```

   **Pass:** each shows the account you meant and ends with
   `... is ready`. None says that Main is signed out.

5. Look at them all:

   ```sh
   h7 account list claude
   h7 account status claude
   h7 account status work
   h7 account status lab
   h7 account status uni
   h7 account status side
   claude auth status
   ```

   **Pass:** the second shows five logins with `login saved`, or `login
   saved, billed per token` for one without a plan. The next four show four
   different accounts, and the last your usual one.

### One thread through all five

6. Open a window with `h7`, and say on Main:

   ```text
   Remember the word APPLE. Do not write it to a file. Answer only: OK
   ```

7. Type `/account`. **Pass:** five rows, Main marked as the current one.
   Leave with esc.

8. Type `/account work`. **Pass:** H7 asks first, and says that the
   conversation goes from Main to Work. Nothing has moved.

9. Type `/account work yes`. **Pass:** a notice says that the thread is on
   Claude Code (Work) now, and the status line names Work.

10. Say:

    ```text
    Which words do you remember? Also remember BANANA. Do not write it to a file.
    ```

    **Pass:** it knows APPLE.

11. Go on the same way. Each time: `/account <name>`, read the question,
    `/account <name> yes`, then the message of step 10 with the next word.

    | Move to | H7 asks about text from | Must know | New word |
    | --- | --- | --- | --- |
    | `lab` | Main and Work | APPLE, BANANA | CHERRY |
    | `uni` | Main, Work, Lab | and CHERRY | DATE |
    | `side` | Main, Work, Lab, Uni | and DATE | ELDER |

12. Go back: `/account main`. H7 asks about the four others, because you
    agreed only to the other direction. `/account main yes`, then:

    ```text
    Which words do you remember?
    ```

    **Pass:** all five, and the notice said that the thread goes on in its
    earlier chat.

13. `/account work`, and ask again. **Pass:** H7 asks only about directions
    you did not agree to yet (Lab, Uni and Side to Work), and Work knows all
    five.

14. `/account main`, then `/account work`, without a message in between.
    **Pass:** no question for a direction you already agreed to, and each
    notice is right.

15. On each account's usage page on the provider's website, look at today's
    use. **Pass:** each account has the turns that ran on it, and no other.

### Five threads at once

16. Open five windows in the project folder. In each, move the new thread
    to another account **before** the first message: one stays on Main, the
    others `/account work`, `lab`, `uni`, `side`. **Pass:** no question,
    since nothing was said yet.

17. Send this in all five, quickly one after another:

    ```text
    Count slowly from 1 to 30, one number a line, then say which model you are.
    ```

    **Pass:** all five answer at the same time, and each window shows its own
    account.

18. While one counts, type `/account main` in it (or `/account work` on
    Main). **Pass:** refused, because a turn is running. The turn goes on.

### After a restart

19. Close the windows, `h7 stop`, then `h7` and open the first thread with
    `ctrl+b`. **Pass:** it is on the account you left it on, and its next
    answer still knows the five words.

### One signs out, four stay

20. Sign out of Lab behind H7's back. Get its folder first:

    ```sh
    h7 account login lab --print
    ```

    This runs nothing. Put the folder it prints in place of `FOLDER`:

    ```sh
    h7 stop
    CLAUDE_CONFIG_DIR="FOLDER" ANTHROPIC_CONFIG_DIR="FOLDER/anthropic" claude auth logout
    h7 account status claude
    ```

    `h7 stop` matters: a Claude Code that still runs may have the login in
    memory and answer for a while. **Pass:** only Lab is signed out. Open
    `h7` again; the threads are under `ctrl+b`.

21. Send a message in the Lab thread of step 16. **Pass:** it fails, says how
    to sign in, and stays on Lab. **Fail, and important:** any answer, or a
    move to another account.

22. In the first thread, `/account lab`. **Pass:** refused, with
    `h7 account login claude Lab` as the next step. The other three threads still
    answer.

23. `h7 account login lab`, sign in as the **same** account, answer `y`. Send
    the message in the Lab thread again. **Pass:** it answers in its earlier
    chat.

### Default, rename, remove

24. `/account default uni`, then open a new thread. **Pass:** the new thread
    is on Uni, the open ones did not move. `/account default main` puts it
    back.

25. `h7 account rename uni College`. **Pass:** the open thread shows College
    without a restart and still answers.

26. `h7 account remove side`. Answer `y` to signing out. **Pass:** it counts
    the threads on Side and names the folder. The Side thread can still be
    read, a message there is refused, `/account main` (then `yes` if it asks)
    moves it, and Main answers.

27. `h7 account status claude` and `claude auth status`. **Pass:** the other
    four are signed in as before.

### Nothing moves by itself

28. Look back over the whole run. **Pass:** no thread ever changed its
    account without your `/account`, and H7 never proposed one.

## Part 3: the others

Tests 3 to 7 need no H7. Use the terminal of part 1, with `a` and `b` signed
in.

### 3. Main means "not set" [3]

Only look; do not log in or out:

```sh
claude auth status
CLAUDE_CONFIG_DIR="$HOME/.claude" claude auth status
```

**Write down** whether they differ. On macOS they may.

### 4. What beats the folder [4]

The keys here are made up, so nothing can be billed.

```sh
ANTHROPIC_API_KEY=not-a-real-key ca b -p "Answer only: OK"

mkdir -p .claude
printf '{"apiKeyHelper": "echo not-a-real-key"}\n' > .claude/settings.json
ca b -p "Answer only: OK"
rm .claude/settings.json

CODEX_ACCESS_TOKEN=not-a-real-token cx b exec --skip-git-repo-check "Answer only: OK"
```

**Write down** for each: an answer (the login was used) or an error about the
key (the key was used).

Then with H7, in part 2's terminal: put the `apiKeyHelper` file back, open
`h7` in that folder and type `/account work`. **Pass:** H7 names the file and
`apiKeyHelper` and asks. Delete the file afterwards.

### 5. Console logins and profiles [5]

**This can sign out your usual login.** Make a new user on the computer, or
use a spare one, and do everything there. It needs a claude.ai account and
two Console accounts.

Set up the terminal. Sign in to the claude.ai account with the first line,
and to the two Console accounts with the second and the fourth. Choose the
way without an API key.

```sh
claude auth login
ca b auth login --console
claude -p "Answer only: OK usual"
ca c auth login --console
```

Then:

```sh
ca b auth status
ca c auth status
claude auth status
ca b auth logout
ca b -p "Answer only: OK B"
ca c -p "Answer only: OK C"
claude -p "Answer only: OK usual"
```

**Pass:** the usual login and `c` answer to the end, `b` and `c` show their
own account, and `b` does not answer after its logout. **If it fails:**
nothing to change, H7 keeps refusing `--console`.

### 6. What a signed-out CLI says [6]

```sh
ca b auth logout; ca b auth status; echo "exit code $?"
ca b -p "hello"; echo "exit code $?"
cx b logout; cx b login status; echo "exit code $?"
cx b exec --skip-git-repo-check "hello"; echo "exit code $?"
```

**Write down** the texts and codes, without names and addresses. Then sign in
to `b` again, revoke that login on the provider's website, and run the status
and message lines once more. Also compare the time of the login file before
and after a status command, where there is one (on Linux, write
`ls -l --full-time` for `ls -lT`):

```sh
ls -lT "$T/codex-b/auth.json"
cx b login status
ls -lT "$T/codex-b/auth.json"
```

The part about Claude's `initialize` and Codex's `account/read` needs a
developer's tool. Leave it out.

### 7. First run without a terminal [7]

`d` must be a folder you never opened Claude in:

```sh
ca d auth login
mkdir -p "$T/untrusted" && cd "$T/untrusted"
ca d -p "Answer only: OK" < /dev/null
cd "$T/project"
```

**Pass:** it answers within about a minute. **Fail:** it waits, or asks about
setup or trust.

### 9. Overnight [9]

In part 2's H7, keep one thread open on each account for more than 12 hours,
and send a message now and then. **Pass:** no new login. For Codex, send one
more message after 8 days.

### 10. Moving often, Codex [10]

Add two Codex accounts to the test H7: `h7 account add codex One`, then
`Two`. In a thread, type `/account codex one`. Then 20 times: send
`Answer only: OK`, and the moment the answer ends, move to the other one.
**Pass:** never a login prompt or a login error.

### 11. Two messages at once [11]

Send `Answer only: ONE` and at once `Answer only: TWO`. The moment ONE is
answered, type `/account work`. **Pass:** the move is refused, or TWO was
answered. **Fail:** TWO gets no answer at all. **Write down** when both were
answered in one turn. Try it five times.

### 12. A real limit [12]

Do not use up a limit on purpose. When an account reaches one in normal use:

- The status line shows the limit and its reset, or that paid extra usage
  goes on.
- **Pass:** the thread stays where it is, and nothing in H7 names another
  account. An offer to change to another *agent* comes from the `backend`
  plugin; write that down as well if you see it.
- Only if the provider's terms allow it for you, move by hand. The old limit
  must disappear from the status line, and the first account must not go on
  by itself after its reset.

### 13. What a move costs [13]

In a long thread, note the usage on the page of the account you will move to.
Move, send one short message, and look again. **Write down** both, and
whether the question before the move had warned you enough.

### 14. Notes [14]

In a thread on Work, mention something easy to find, such as
`Our test server is called BLUEBIRD`. Move to Main and let it answer twice.
Then look for the word in Main's notes, which are under
`~/.claude/projects/<the project>/memory`. **Write down** whether it is there.

### 15. Terminal and server on macOS [15]

1. Start H7 from a terminal on the Mac. From another computer, connect with
   ssh, set up the terminal as in part 2, and run
   `h7 account add claude Remote`. Then type `/account remote` in the window
   on the Mac, and send a message.
2. The other way round: `h7 stop`, start `h7` over ssh, and add an account
   from a terminal on the Mac.

**Pass:** the account works, or H7 says that it is signed out. **Fail:** H7
uses another login. This build does not yet warn during `add` when terminal
and server see different logins, so also **write down** what you saw.

## Clean up

Sign out **before** you delete a folder. On a Mac the logins are in the
Keychain, where they would stay.

1. The test H7:

   ```sh
   h7 account list
   h7 account remove work
   ```

   Repeat `remove` for each account in the list, with `y` to signing out.
   Then `h7 stop`.

2. The test logins, for each letter you used:

   ```sh
   ca a auth logout; ca b auth logout; ca d auth logout
   cx a logout; cx b logout
   ```

3. Delete the folders `h7-login-test`, `h7-accounts-test` and
   `h7-accounts-build` in your home folder.

4. `claude auth status` and `codex login status` in a new terminal: your
   usual logins are as they were.

## Results

Copy this and fill it in. Leave out names, addresses and tokens.

```text
System:            Claude Code:            Codex:
1  logins apart        Claude pass/fail     Codex pass/fail
2  logout of one       Claude pass/fail     Codex file pass/fail   keyring pass/fail
Part 2, five accounts  pass, or the step that failed:
3  differs yes/no
4  key used: variable yes/no   apiKeyHelper yes/no   Codex token yes/no
5  pass/fail/not done
6  texts and codes:
7  pass/fail
9  pass/fail   10 pass/fail   11 pass/fail   12 seen yes/no
13 before/after   14 notes kept yes/no   15 pass/fail
```
