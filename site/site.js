// h7.dev's one script: the terminal at the top, an H7 window playing a
// session, and the install command's tabs and copy button.
// The rows are laid out as the TUI lays them out (tui/src/ui/screen.ts,
// composer.ts, cards.ts, chrome.ts, tui/src/view/tools.ts and
// transcript.ts; the agents plugin's ctrl+b screen), in the ember palette's
// colour names (plugin-registry/themes). Each span is [text, classes];
// style.css gives each palette name its colour.
//
// With prefers-reduced-motion it shows the finished session at once.
(function () {
  "use strict";

  var COLS = 96;
  var ROWS = 30;
  var pre = document.getElementById("screen");
  if (!pre) return;
  document.documentElement.classList.remove("nojs");
  var told = document.getElementById("session");
  if (told) told.classList.add("sr-only");
  var still = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // --- Rows of spans ----------------------------------------------------

  function sp(t, c) { return [t, c || ""]; }
  function len(t) { return Array.from(t).length; }
  function lw(line) { var n = 0; for (var i = 0; i < line.length; i++) n += len(line[i][0]); return n; }
  function rep(s, n) { return n > 0 ? new Array(n + 1).join(s) : ""; }
  function clip(line, n) {
    var out = [], used = 0;
    for (var i = 0; i < line.length; i++) {
      var ch = Array.from(line[i][0]);
      if (used + ch.length <= n) { out.push(line[i]); used += ch.length; continue; }
      if (n - used > 0) out.push(sp(ch.slice(0, n - used).join(""), line[i][1]));
      break;
    }
    return out;
  }
  function fill(line, n, c) { var w = lw(line); return w >= n ? clip(line, n) : line.concat([sp(rep(" ", n - w), c)]); }
  // Words to rows `n` wide; `code` spans are the ones between backticks.
  function wrap(text, n, c, literal) {
    var words = [], pending = false;
    (literal ? [text] : text.split("`")).forEach(function (p, i) {
      p.split(" ").forEach(function (w, j) {
        if (j > 0) pending = true;
        if (w) { words.push({ w: w, c: i % 2 ? "code" : c, sp: pending }); pending = false; }
      });
    });
    var rows = [[]], used = 0;
    words.forEach(function (x, i) {
      var gap = i > 0 && x.sp ? 1 : 0;
      if (used + gap + len(x.w) > n && used > 0) { rows.push([]); used = 0; gap = 0; }
      if (gap) rows[rows.length - 1].push(sp(" ", c));
      rows[rows.length - 1].push(sp(x.w, x.c));
      used += gap + len(x.w);
    });
    return rows;
  }

  // --- The state of the window --------------------------------------------

  var BRAILLE = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
  var s; // set by reset()
  function reset() {
    s = {
      t: 0, // ms since the start, for spinners
      title: "",
      items: [],
      input: "",
      typing: false,
      working: null, // { since, word } while a turn runs
      worked: null, // "0:27" once it ended
      card: null, // { dim, choice }
      screen: "chat",
      toast: "",
      meter: 0,
      cost: "",
      tasks: "",
      agents: null, // [{ name, state, now, tools, tokens, time }]
      sel: false,
    };
  }

  function clock(ms) { var x = Math.floor(ms / 1000); return Math.floor(x / 60) + ":" + ("0" + (x % 60)).slice(-2); }
  function spin(c) { return BRAILLE[Math.floor(s.t / 80) % BRAILLE.length]; }

  // ` h7.dev  <title> ……… <branch>`
  function topLine(right) {
    var left = [sp(" "), sp("h7", "accent b"), sp(".dev", "accent_dim")];
    if (s.title) left.push(sp("  "), sp(s.title, "t2"));
    left = clip(left, COLS - lw(right) - 2);
    return left.concat([sp(rep(" ", COLS - lw(left) - lw(right)))], right);
  }

  // A tool's line: marker, verb, target; `right` on the right, leaders between.
  function toolLine(mark, verb, target, right, cols, leaders) {
    var rw = lw(right);
    var left = [mark, sp(" ", "t1"), verb].concat(target ? [sp(" ", "t1"), target] : []);
    var head = clip(left, Math.max(4, cols - rw - 2));
    var gap = Math.max(1, cols - 1 - rw - lw(head));
    var between = leaders && gap >= 3 ? [sp(" "), sp(rep("…", gap - 2), "t4"), sp(" ")] : [sp(rep(" ", gap))];
    return head.concat(between, right, [sp(" ")]);
  }

  var KIND = { Search: "look", Read: "look", Edit: "edit", Run: "run", Task: "agent" };
  function toolRows(x, cols) {
    var kind = KIND[x.verb];
    var verb = sp(x.verb, "tool_text b");
    var target = sp(x.target, x.sel ? "Bm" : "tool_text");
    if (x.state === "waits") return [toolLine(sp("◆", "accent b"), verb, target, [sp("waiting for you", "t3"), sp("  ")], cols, false)];
    if (x.state === "running") {
      var rows = [toolLine(sp(spin(), kind), verb, target, [sp(x.time || "", "t2"), sp("  ")], cols, false)];
      (x.live || []).slice(-3).forEach(function (l) { rows.push(clip([sp("  "), sp("│ ", "t4"), sp(l, "t3")], cols)); });
      return rows;
    }
    var right = x.result.slice();
    if (x.time) right.push(sp(" · ", "t4"), sp(x.time, "t3"));
    right.push(sp("  "), sp(x.opens ? "▸" : " ", "t3"));
    var out = [toolLine(sp("●", kind), verb, target, right, cols, true)];
    (x.diff || []).forEach(function (d) {
      var bg = d[1] === "+" ? "Ba" : "Bd";
      var row = [sp(("   " + d[0]).slice(-3), "lnum " + bg), sp(" ", bg), sp(d[1], (d[1] === "+" ? "add_fg " : "del_fg ") + bg),
        sp("  ", bg), sp(d[2], "diff_txt " + bg)];
      out.push([sp("  "), sp("│ ", "t4")].concat(fill(row, cols - 4, bg)));
    });
    return out;
  }

  function itemRows(x, cols) {
    if (x.kind === "user") {
      return wrap(x.text, cols - 4, "user_fg b Bu", true).map(function (r) {
        return fill([sp(" ", "Bu"), sp("▌", "user_mark Bu"), sp(" ", "Bu")].concat(r), cols + 1, "Bu");
      });
    }
    if (x.kind === "assistant") {
      var rows = [];
      x.text.split("\n").forEach(function (para) {
        var bullet = para.indexOf("- ") === 0;
        wrap(bullet ? para.slice(2) : para, cols - 4, "assistant").forEach(function (r, i) {
          var lead = bullet ? (i === 0 ? [sp("  "), sp("•", "accent_dim"), sp(" ")] : [sp("    ")]) : [sp("  ")];
          rows.push(lead.concat(r));
        });
      });
      rows[0] = [sp("•", "accent"), sp(" ")].concat(rows[0].slice(1));
      return rows.map(function (r) { return [sp(" ")].concat(r); });
    }
    return toolRows(x, cols - 1).map(function (r) { return [sp(" ")].concat(r); });
  }

  function chatRows(height) {
    var all = [[]];
    s.items.forEach(function (x, i) {
      var prev = s.items[i - 1];
      if (i > 0 && !(x.kind === "tool" && prev.kind === "tool")) all.push([]);
      all = all.concat(itemRows(x, COLS - 1));
    });
    all.push([]);
    while (all.length < height) all.push([]);
    return all.slice(all.length - height);
  }

  // The composer: a square box, `❯`, the text; a light along its top edge while a turn runs.
  var GLOW = ["t4", "g1", "g2", "g3", "accent"];
  function composer() {
    var top = [sp("┌", "t4")];
    if (s.working && !still) {
      var cycle = 1800, pos = -6 + (COLS + 12) * ((s.t % cycle) / cycle);
      for (var c = 1; c < COLS - 1; c++) {
        var g = Math.max(0, 1 - Math.abs(c - pos) / 6);
        top.push(sp("─", GLOW[Math.round(g * 4)]));
      }
    } else top.push(sp(rep("─", COLS - 2), "t4"));
    top.push(sp("┐", "t4"));
    var text = s.input ? [sp(s.input, "t0")] : [];
    if (s.typing) text.push(sp(" ", "cur"));
    var body = [sp("│ ", "t4"), sp("❯", "accent"), sp(" ")].concat(fill(text, COLS - 7), [sp("  │", "t4")]);
    return [top, body, [sp("└" + rep("─", COLS - 2) + "┘", "t4")]];
  }

  // The approval box (cards.ts): rounded, accent_dim, in the composer's place.
  function card() {
    var B = "accent_dim";
    function edge(l, r, a, b) {
      var la = a.length ? [sp(" ", B)].concat(a, [sp(" ", B)]) : [];
      var lb = b.length ? [sp(" ", B)].concat(b, [sp(" ", B)]) : [];
      return [sp(l + "─", B)].concat(la, [sp(rep("─", COLS - 5 - lw(la) - lw(lb)), B)], lb, [sp("──" + r, B)]);
    }
    function inside(row) { return [sp("│ ", B)].concat(fill(row, COLS - 3), [sp("│", B)]); }
    var d = s.card.dim;
    function opt(n, label, on) {
      if (d) return [sp(on ? "❯" : " ", "t4"), sp(" ", "t4"), sp(n + ". ", "t4"), sp(label, "t4")];
      return [sp(on ? "❯" : " ", "accent b"), sp(" ", "t1"), sp(n + ". ", on ? "accent" : "t3"), sp(label, on ? "accent b" : "t1")];
    }
    var rows = [[], [sp("  bun test test/auth", "t0b b")], [sp("  Run the auth tests", "t3")], [],
      [sp("Do you want to proceed?", "t1")],
      opt(1, "Yes", s.card.choice === 1),
      opt(2, "Yes, and don't ask again for bun test this session", s.card.choice === 2),
      opt(3, "No, and tell it what to do differently (esc)", s.card.choice === 3)];
    var hint = [sp("1-3", "t2"), sp(" or ", "t3"), sp("↑↓", "t2"), sp(" enter", "t3")];
    return [edge("╭", "╮", [sp("Bash command", "accent b")], [sp("Bash", "t3")])].concat(rows.map(inside), [edge("╰", "╯", [], hint)]);
  }

  // Over the composer: the spinner and what it does, or that a box waits on you.
  function workingLine() {
    if (s.card) {
      var head = [sp(" "), sp("◆", "accent b"), sp(" waiting for you", "t1"), sp(" · ", "t4"), sp(clock(s.t - s.card.since), "t2"), sp("  ")];
      return head.concat([sp(rep("─", COLS - 2 - lw(head)), "t4")]);
    }
    if (s.working) {
      return [sp(" "), sp(spin(), "accent"), sp(" "), sp(s.working.word + "…", "accent"), sp("  (", "t3"),
        sp(clock(s.t - s.working.since), "t2"), sp(" · ", "t4"), sp("esc", "t2"), sp(" to interrupt", "t3"), sp(")", "t3")];
    }
    if (s.worked) return [sp(" "), sp("✓", "ok"), sp(" "), sp("Worked for " + s.worked, "t3")];
    return null;
  }

  // The status line: the mode, or a toast, on the left; the status plugin's segment on the right.
  function statusLine() {
    var left = [sp("  "), s.toast ? sp(s.toast, "t1") : sp("accept edits", "accent b")];
    var on = Math.round(s.meter * 6 / 100);
    // Parts, each with the gap before it; when they do not fit, the first ones go first (chrome.ts fitParts).
    var parts = [[sp("opus 5.5", "t2")], [sp(rep("─", on), "meter_on"), sp(rep("─", 6 - on), "meter_off"), sp(" " + s.meter + "%", "t2")]];
    if (s.cost) parts.push([sp(s.cost, "t2")]);
    if (s.tasks) parts.push([sp(s.tasks, "t1"), sp(" tasks", "t2"), sp("  "), sp("ctrl+t", "t3")]);
    var gaps = parts.map(function () { return sp(" · ", "t4"); });
    if (s.agents) {
      var n = { running: 0, waiting: 0, done: 0 };
      s.agents.forEach(function (a) { n[a.state]++; });
      gaps.push(sp("   │   ", "t4"));
      parts.push((n.running ? [sp(spin(), "agent"), sp(" ")] : []).concat([sp(s.agents.length + " agents", "t1")]));
      if (n.running) { gaps.push(sp(" · ", "t4")); parts.push([sp(n.running + "", "agent"), sp(" running", "t2")]); }
      if (n.waiting) { gaps.push(sp(" · ", "t4")); parts.push([sp(n.waiting + "", "accent b"), sp(" waiting", "accent")]); }
      if (n.done) { gaps.push(sp(" · ", "t4")); parts.push([sp(n.done + "", "ok"), sp(" done", "t2")]); }
      parts[parts.length - 1] = parts[parts.length - 1].concat([sp("  "), sp("ctrl+b", "t3")]);
    }
    var room = COLS - lw(left) - 4, right = [];
    for (var from = 0; from < parts.length; from++) {
      right = [];
      for (var i = from; i < parts.length; i++) right = right.concat(i > from ? [gaps[i]] : [], parts[i]);
      if (lw(right) <= room) break;
    }
    right = clip(right, COLS - lw(left) - 4);
    return left.concat([sp(rep(" ", COLS - 2 - lw(left) - lw(right)))], right);
  }

  // ctrl+b: the agents plugin's dashboard.
  var STATE = { running: ["", "running", "agent"], waiting: ["◆ ", "waiting", "accent"], done: ["✓ ", "done", "ok"] };
  function agentsScreen() {
    var a = s.agents, n = { running: 0, waiting: 0, done: 0, failed: 0 };
    var rows = [fill([sp(" "), sp("h7", "accent b"), sp(".dev", "accent_dim"), sp("  "), sp("agents", "t0b b")], COLS - 18)
      .concat([sp("esc", "t2"), sp(" back to chat", "t3"), sp("  ")])];
    a.forEach(function (x) { n[x.state]++; });
    var meter = [sp("  agents ", "t3"), sp("[", "t4")];
    ["waiting", "running", "done"].forEach(function (k) { a.forEach(function (x) { if (x.state === k) meter.push(sp("███", STATE[k][2])); }); });
    meter.push(sp("]", "t4"));
    [["running", "agent"], ["waiting", "accent"], ["done", "ok"], ["failed", "err"]].forEach(function (k) {
      meter.push(sp("   " + n[k[0]], k[1] + " b"), sp(" " + k[0], "t2"));
    });
    rows.push([], meter);
    rows.push([sp("  tokens ", "t3"), sp(s.agentTokens, "t1"), sp("    cost ", "t3"), sp(s.cost, "t1"), sp("    wall ", "t3"),
      sp(clock(s.t - s.agentsSince), "t1"), sp("    main chat ", "t3"), sp("working", "t2")]);
    rows.push([sp(" filter  ", "t3"), sp("all " + a.length, "accent b"), sp("  running ", "t2"), sp(n.running + "", "t3"),
      sp("  waiting ", "t2"), sp(n.waiting + "", n.waiting ? "accent" : "t3"), sp("  done ", "t2"), sp(n.done + "", "t3"), sp("  failed ", "t2"), sp("0", "t3")]);
    var nowW = COLS - 62;
    function cell(t, w, c, right) { var ch = Array.from(t); t = ch.length > w - 1 ? ch.slice(0, w - 2).join("") + "…" : t; var pad = rep(" ", w - len(t)); return sp(right ? pad + t : t + pad, c); }
    rows.push([sp(" "), sp("#↓", "accent b"), sp("  "), cell("AGENT", 26, "t1 b"), cell("STATE", 11, "t1 b"), cell("NOW", nowW, "t1 b"),
      cell("TOOLS", 6, "t1 b", 1), cell("TOKENS", 8, "t1 b", 1), cell("TIME", 6, "t1 b", 1)]);
    a.forEach(function (x, i) {
      var st = STATE[x.state], sel = i === 0, bg = sel ? " Bs" : "";
      var mark = x.state === "running" ? spin() + " " : st[0];
      var row = [sp("  " + (i + 1) + "  ", "t3" + bg), cell(x.name, 26, (sel ? "t0b b" : "t1") + bg), cell(mark + st[1], 11, st[2] + bg),
        cell(x.now, nowW, (x.state === "waiting" ? "accent" : "t2") + bg), cell(x.tools + "", 6, "t2" + bg, 1),
        cell(x.tokens, 8, "t2" + bg, 1), cell(x.time, 6, "t1" + bg, 1), sp(" ", bg)];
      rows.push(fill(row, COLS, bg.trim()));
    });
    var first = a[0], st0 = STATE[first.state];
    rows.push([]);
    rows.push(fill([sp("  "), sp("agent 1", "agent b"), sp(" · ", "t4"), sp(first.name, "t1"), sp(" · ", "t4"), sp(st0[0] + st0[1], st0[2])], COLS - 28)
      .concat([sp("enter", "t2"), sp(" open its transcript", "t3"), sp("  ")]));
    rows.push([sp("  "), sp("task from h7", "agent b"), sp("  ·  ", "t3"), sp("agent 1 of 3", "t3")]);
    rows.push([sp("  "), sp("Look for `> exp` style expiry checks in src/billing and fix any off-by-one.", "assistant")]);
    rows.push([]);
    first.log.forEach(function (x) { rows = rows.concat(itemRows(x, COLS - 1), [[]]); });
    while (rows.length < ROWS - 1) rows.push([]);
    rows = rows.slice(0, ROWS - 1);
    rows.push([sp(" "), sp("↑↓", "t0 b"), sp("  move   ", "t3"), sp("enter", "t0 b"), sp("  open   ", "t3"), sp("tab", "t0 b"), sp("  filter   ", "t3"),
      sp("s", "t0 b"), sp("  sort   ", "t3"), sp("esc", "t0 b"), sp("  chat", "t3")]);
    return rows;
  }

  function frame() {
    if (s.screen === "agents") return agentsScreen();
    var bottom = [];
    var w = workingLine();
    if (w) bottom.push(w);
    bottom = bottom.concat(s.card ? card() : composer(), [statusLine()]);
    var top = [topLine([sp("fix/token-expiry", "t2"), sp("  ")])];
    return top.concat(chatRows(ROWS - 1 - bottom.length), bottom);
  }

  function esc(t) { return t.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;"); }
  function html(rows) {
    return rows.map(function (line) {
      line = fill(clip(line, COLS), COLS);
      var out = "", run = "", cls = null;
      line.forEach(function (x) {
        if (x[1] === cls) { run += x[0]; return; }
        if (run) out += cls ? '<span class="' + cls + '">' + esc(run) + "</span>" : esc(run);
        run = x[0]; cls = x[1];
      });
      if (run) out += cls ? '<span class="' + cls + '">' + esc(run) + "</span>" : esc(run);
      return out;
    }).join("\n");
  }
  var shown = "";
  function draw() {
    var h = html(frame());
    if (h !== shown) { pre.innerHTML = h; shown = h; }
  }

  // --- The session --------------------------------------------------------

  var run = 0; // a new run stops the one before
  function wait(ms) {
    var mine = run;
    return new Promise(function (ok, stop) {
      if (still) return mine === run ? ok() : stop();
      setTimeout(function () { mine === run ? ok() : stop(); }, ms);
    });
  }
  function type(text) {
    s.typing = true;
    var chars = Array.from(text), i = 0;
    function next() {
      if (i >= chars.length || still) { s.input = text; draw(); return wait(still ? 0 : 450); }
      s.input += chars[i++];
      draw();
      return wait(28 + (chars[i - 1] === " " ? 40 : 0) + ((i * 7919) % 23)).then(next);
    }
    return next();
  }
  function send() {
    s.items.push({ kind: "user", text: s.input });
    s.input = ""; s.typing = false; s.worked = null;
    s.working = { since: s.t, word: "Thinking" };
    draw();
  }
  function say(text) {
    var x = { kind: "assistant", text: "" };
    s.items.push(x);
    if (s.working) s.working.word = "Writing";
    var words = text.split(" "), i = 0;
    function next() {
      if (i >= words.length || still) { x.text = text; if (s.working) s.working.word = "Thinking"; draw(); return wait(250); }
      x.text = words.slice(0, ++i).join(" ");
      draw();
      return wait(30).then(next);
    }
    return next();
  }
  function tool(verb, target, result, ms, extra) {
    var x = { kind: "tool", verb: verb, target: target, state: "running", started: s.t, live: [] };
    s.items.push(x);
    var file = target.split("/").pop();
    s.working.word = { Search: "Searching", Read: "Reading " + file, Edit: "Editing " + file }[verb] || "Working";
    draw();
    return wait(ms).then(function () { finish(x, result, extra); return wait(220); });
  }
  function finish(x, result, extra) {
    x.state = "done";
    x.result = result;
    for (var k in extra || {}) x[k] = extra[k];
    draw();
  }

  var DIFF_TOKEN = [["12", "-", "  if (now > payload.exp) throw new TokenExpired()"], ["12", "+", "  if (now >= payload.exp) throw new TokenExpired()"]];
  var DIFF_TEST = [["9", "+", "  test(\"refuses a token at its exp second\", () => {"],
    ["10", "+", "    expect(() => verify(sign({ sub: \"u1\", exp: 200 }), 200)).toThrow(TokenExpired)"], ["11", "+", "  })"]];
  var BUN = ["bun test v1.3.0", "test/auth/token.test.ts:", "✓ refuses a token at its exp second [0.21ms]", " 14 pass", " 0 fail",
    "Ran 14 tests across 3 files. [88.00ms]"];

  function session() {
    reset();
    var mine = ++run;
    if (!still) {
      var started = Date.now();
      var tick = setInterval(function () {
        if (mine !== run) return clearInterval(tick);
        s.t = Date.now() - started;
        draw();
      }, 80);
    }
    var runTool;
    var agents = [
      { name: "audit billing expiry", state: "running", now: "Search 'expires|exp\\b' in src/billing", tools: 1, tokens: "310", time: "0:03", log: [] },
      { name: "audit session expiry", state: "running", now: "Read src/sessions/store.ts", tools: 2, tokens: "460", time: "0:04" },
      { name: "audit webhook signatures", state: "running", now: "Read src/webhooks/verify.ts", tools: 2, tokens: "450", time: "0:04" },
    ];
    draw();
    return wait(700)
      .then(function () { return type("Tokens that expire at exactly `exp` are still accepted. Fix it and add a test."); })
      .then(function () { s.title = "Tokens that expire at exactly `exp` are still accepted"; s.meter = 4; send(); return wait(1100); })
      .then(function () { return say("Let me find where the expiry is checked."); })
      .then(function () { return tool("Search", "'payload.exp' in src", [sp("1 file", "t2")], 500, { opens: true }); })
      .then(function () { return tool("Read", "src/auth/token.ts", [sp("14 lines", "t2")], 400, { opens: true }); })
      .then(function () { s.working.word = "Thinking"; s.meter = 9; s.cost = "$0.09"; return wait(900); })
      .then(function () { return say("The check uses `>`, so a token still passes during the second it expires. `exp` is the first second it must be refused."); })
      .then(function () { return tool("Edit", "src/auth/token.ts", [sp("+1", "add_fg"), sp(" "), sp("−1", "del_fg")], 600, { diff: DIFF_TOKEN }); })
      .then(function () { return tool("Edit", "test/auth/token.test.ts", [sp("+3", "add_fg"), sp(" "), sp("−0", "del_fg")], 700, { diff: DIFF_TEST }); })
      .then(function () {
        // The approval: the box takes the composer's place; its keys do nothing for a second.
        runTool = { kind: "tool", verb: "Run", target: "bun test test/auth", state: "waits", live: [] };
        s.items.push(runTool);
        s.card = { dim: true, choice: 1, since: s.t };
        draw();
        return wait(1000);
      })
      .then(function () { s.card.dim = false; draw(); return wait(1500); })
      .then(function () { s.card.choice = 2; draw(); return wait(450); })
      .then(function () { s.card.choice = 1; draw(); return wait(500); })
      .then(function () {
        s.card = null; runTool.state = "running"; runTool.started = s.t; s.working.word = "Running bun"; draw();
        var i = 0;
        function line() {
          if (i >= BUN.length) return wait(300);
          runTool.live.push(BUN[i++]);
          runTool.time = (i * 0.2).toFixed(1) + "s";
          draw();
          return wait(260).then(line);
        }
        return line();
      })
      .then(function () {
        finish(runTool, [sp("Ran 14 tests across 3 files. [88.00ms]", "t2")], { time: "1.3s", opens: true, live: [] });
        s.meter = 13; s.cost = "$0.21";
        return wait(500);
      })
      .then(function () { return say("Fixed. `verify` compared with `>`, so a token was accepted for one more second than it should be.\n- `src/auth/token.ts`: `now >= payload.exp`\n- `test/auth/token.test.ts`: a test for the boundary second\nAll 14 auth tests pass."); })
      .then(function () { s.working = null; s.worked = "0:27"; draw(); return wait(1600); })
      .then(function () { return type("Check billing, sessions and webhooks for the same bug, one agent each."); })
      .then(function () { send(); return wait(900); })
      .then(function () { return say("I'll give each service to its own agent."); })
      .then(function () {
        s.tasks = "0/3";
        s.agents = agents;
        s.agentsSince = s.t;
        s.agentTokens = "1.2k";
        agents.forEach(function (a) { s.items.push({ kind: "tool", verb: "Task", target: a.name, state: "running", live: [], agent: a }); });
        s.working.word = "Delegating";
        draw();
        return wait(1600);
      })
      .then(function () { s.screen = "agents"; draw(); return wait(1300); })
      .then(function () {
        var a = agents[0];
        a.state = "done"; a.now = "Billing already compares with >=; no change needed."; a.time = "0:05";
        a.log = [{ kind: "tool", verb: "Search", target: "'expires|exp\\b' in src/billing", state: "done", result: [sp("1 file", "t2")], opens: true },
          { kind: "assistant", text: "Billing already uses `>=`. Nothing to change." }];
        s.tasks = "1/3"; s.agentTokens = "1.4k";
        draw();
        return wait(1500);
      })
      .then(function () { agents[1].now = "Edit src/sessions/store.ts"; agents[1].tools = 3; agents[1].tokens = "820"; draw(); return wait(1400); })
      .then(function () { s.screen = "chat"; draw(); return wait(900); })
      .then(function () {
        var notes = ["Billing already compares with >=; no change needed.", "Fixed store.ts: expiry used >; added a test.", "Signatures check exp with >= already."];
        var times = ["5s", "14s", "11s"];
        var step = 0;
        function next() {
          if (step >= 3) return wait(300);
          var x = s.items.filter(function (i) { return i.verb === "Task"; })[step];
          finish(x, [sp(notes[step], "t2")], { time: times[step], opens: true });
          x.agent.state = "done";
          s.tasks = step + 1 + "/3";
          step++;
          return wait(700).then(next);
        }
        return next();
      })
      .then(function () {
        s.meter = 21; s.cost = "$0.38";
        return say("Only sessions had the bug: `src/sessions/store.ts` compared with `>`. It is fixed, with a test. Billing and webhooks were already right.");
      })
      .then(function () { s.working = null; s.worked = "1:12"; s.agents = null; draw(); return wait(1400); })
      .then(function () {
        // A mouse selection, then the toast it leaves.
        var last = s.items.filter(function (i) { return i.verb === "Task"; })[1];
        last.sel = true; draw();
        return wait(700).then(function () { last.sel = false; s.toast = "Copied to the clipboard"; draw(); return wait(2500); });
      })
      .then(function () { s.toast = ""; draw(); run++; done(); }, function () { /* replaced by a newer run */ });
  }

  var button = document.getElementById("replay");
  function done() { if (button && !still) button.hidden = false; }
  if (button) button.addEventListener("click", function () { button.hidden = true; session(); });

  // Play once the terminal is in sight; with reduced motion, show the end.
  if (still || !("IntersectionObserver" in window)) session();
  else {
    reset(); draw();
    var seen = new IntersectionObserver(function (e) {
      if (e[0].isIntersecting) { seen.disconnect(); session(); }
    });
    seen.observe(pre);
  }
})();

// The install command: a tab for each system (Windows first on Windows),
// and a button that copies it.
(function () {
  "use strict";

  var tabs = [].slice.call(document.querySelectorAll('[role="tab"]'));
  var list = document.querySelector('[role="tablist"]');
  var status = document.querySelector(".install .status");
  function pick(tab, focus) {
    tabs.forEach(function (t) {
      var on = t === tab;
      t.setAttribute("aria-selected", on ? "true" : "false");
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute("aria-controls")).hidden = !on;
    });
    if (focus) tab.focus();
  }
  if (list && tabs.length) {
    list.hidden = false;
    tabs.forEach(function (t, i) {
      t.addEventListener("click", function () { pick(t); });
      t.addEventListener("keydown", function (e) {
        var d = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
        if (d) { e.preventDefault(); pick(tabs[(i + d + tabs.length) % tabs.length], true); }
      });
    });
    pick(/Windows/.test(navigator.userAgent) ? tabs[1] : tabs[0]);
  }

  [].slice.call(document.querySelectorAll("button.copy")).forEach(function (b) {
    b.addEventListener("click", function () {
      var text = b.getAttribute("data-copy");
      function said(msg) {
        b.textContent = msg === "copied" ? "copied" : "copy";
        if (status) status.textContent = msg === "copied" ? "Copied to the clipboard" : msg;
        setTimeout(function () { b.textContent = "copy"; if (status) status.textContent = ""; }, 2500);
      }
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(function () { said("copied"); }, function () { said("Select the command and copy it"); });
      } else said("Select the command and copy it");
    });
  });
})();
