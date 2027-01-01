// h7.adam.lol/plugins: the library's search, filters, sort and copy
// buttons, and each plugin's health tab. The pages work without this file:
// every plugin is listed, categories are pages of their own, and each
// command is plain text.
//
// Search hides the cards whose name, description and keywords (data-search,
// built by devtools/docs/h7docs/library.py) miss a word typed; "Show" keeps
// one status (data-status); Sort orders the grid. `/` focuses the search,
// and ?q=, ?show= and ?sort= fill them, and are kept in the address.
(function () {
  "use strict";

  // Copy buttons, where the clipboard works.
  var buttons = document.querySelectorAll("[data-copy]");
  for (var b = 0; b < buttons.length; b++) {
    if (!navigator.clipboard) break;
    (function (button) {
      var timer;
      var label = button.textContent;
      button.hidden = false;
      button.setAttribute("aria-label", "Copy: " + button.getAttribute("data-copy"));
      button.addEventListener("click", function () {
        clearTimeout(timer);
        navigator.clipboard.writeText(button.getAttribute("data-copy")).then(
          function () { button.textContent = "Copied"; button.classList.add("done"); },
          function () {
            var code = button.previousElementSibling;
            if (code) window.getSelection().selectAllChildren(code);
            button.textContent = "Selected";
          }
        );
        timer = setTimeout(function () { button.textContent = label; button.classList.remove("done"); }, 2000);
      });
    })(buttons[b]);
  }

  // A link into a folded list of older versions opens the fold.
  function reveal() {
    var id = decodeURIComponent(window.location.hash.slice(1));
    var target = id && document.getElementById(id);
    var fold = target && target.closest("details");
    if (fold && !fold.open) {
      fold.open = true;
      target.scrollIntoView();
    }
  }
  window.addEventListener("hashchange", reveal);
  reveal();

  var find = document.getElementById("find");
  var box = document.getElementById("q");
  var list = document.getElementById("plugins");
  if (!find || !box || !list) return;
  find.hidden = false;
  var extras = document.querySelectorAll("[data-js]");
  for (var e = 0; e < extras.length; e++) extras[e].hidden = false;
  var items = Array.prototype.slice.call(list.querySelectorAll("li[data-search]"));
  var original = items.slice();
  var none = document.getElementById("none");
  var count = document.getElementById("count");
  var sort = document.getElementById("sort");
  var shows = document.querySelectorAll("[data-show]");
  var show = "all";

  function keep() {
    var params = new URLSearchParams(window.location.search);
    var pairs = { q: box.value.trim(), show: show === "all" ? "" : show, sort: sort && sort.value !== "rec" ? sort.value : "" };
    for (var k in pairs) { if (pairs[k]) params.set(k, pairs[k]); else params.delete(k); }
    var qs = params.toString();
    history.replaceState(null, "", window.location.pathname + (qs ? "?" + qs : "") + window.location.hash);
  }

  function order() {
    var how = sort ? sort.value : "rec";
    var sorted = original.slice();
    if (how !== "rec") {
      sorted.sort(function (a, b) {
        var x = a.getAttribute("data-name"), y = b.getAttribute("data-name");
        return how === "za" ? (x < y ? 1 : x > y ? -1 : 0) : (x < y ? -1 : x > y ? 1 : 0);
      });
    }
    for (var i = 0; i < sorted.length; i++) list.appendChild(sorted[i]);
  }

  function run() {
    var words = box.value.toLowerCase().split(/\s+/).filter(Boolean);
    var shown = 0;
    for (var i = 0; i < items.length; i++) {
      var hay = items[i].getAttribute("data-search") || "";
      var ok = words.every(function (w) { return hay.indexOf(w) !== -1; });
      if (show !== "all" && items[i].getAttribute("data-status") !== show) ok = false;
      items[i].hidden = !ok;
      if (ok) shown++;
    }
    if (none) none.hidden = shown !== 0;
    if (count) count.textContent = shown + (shown === 1 ? " plugin" : " plugins");
  }

  function pick(value) {
    show = value;
    for (var i = 0; i < shows.length; i++) shows[i].setAttribute("aria-pressed", String(shows[i].getAttribute("data-show") === value));
  }

  box.addEventListener("input", function () { run(); keep(); });
  for (var s = 0; s < shows.length; s++) {
    shows[s].addEventListener("click", function () { pick(this.getAttribute("data-show")); run(); keep(); });
  }
  if (sort) sort.addEventListener("change", function () { order(); keep(); });
  document.addEventListener("keydown", function (ev) {
    var t = ev.target;
    var typing = t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable);
    if (ev.key === "/" && !typing && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
      ev.preventDefault();
      box.focus();
    } else if (ev.key === "Escape" && t === box && box.value) {
      box.value = "";
      run();
      keep();
    }
  });

  var params = new URLSearchParams(window.location.search);
  if (params.get("q")) box.value = params.get("q");
  var wanted = params.get("show");
  for (var w = 0; w < shows.length; w++) if (shows[w].getAttribute("data-show") === wanted) pick(wanted);
  var how = params.get("sort");
  if (sort && (how === "az" || how === "za")) sort.value = how;
  order();
  run();
})();

// The health tab (/plugins/<name>/health): fills #health from the
// collector's aggregates, GET /api/plugin-reports/<name> (site/api/README.md).
// Every value goes in as text, never as HTML.
(function () {
  "use strict";

  var box = document.getElementById("health");
  if (!box) return;
  var name = box.getAttribute("data-plugin");

  function el(tag, text) {
    var e = document.createElement(tag);
    if (text !== undefined) e.textContent = String(text);
    return e;
  }

  function sum(table) {
    var n = 0;
    for (var k in table) n += table[k];
    return n;
  }

  function add(into, table) {
    for (var k in table) into[k] = (into[k] || 0) + table[k];
  }

  function rate(h) {
    return h.runs ? (100 * h.errors / h.runs).toFixed(1) + "%" : "-";
  }

  function table(head, rows) {
    var wrap = el("div");
    wrap.className = "table";
    var t = el("table");
    var tr = el("tr");
    head.forEach(function (h) { tr.appendChild(el("th", h)); });
    var thead = el("thead");
    thead.appendChild(tr);
    t.appendChild(thead);
    var body = el("tbody");
    rows.forEach(function (r) {
      var row = el("tr");
      r.forEach(function (c) { row.appendChild(el("td", c)); });
      body.appendChild(row);
    });
    t.appendChild(body);
    wrap.appendChild(t);
    return wrap;
  }

  // The `limit` biggest entries of {key: count}, as rows.
  function top(totals, limit) {
    return Object.keys(totals)
      .sort(function (a, b) { return totals[b] - totals[a] || (a < b ? -1 : 1); })
      .slice(0, limit)
      .map(function (k) { return [k, totals[k]]; });
  }

  function show(data) {
    box.textContent = "";
    var days = data.days || [];
    if (!days.length) {
      box.appendChild(el("p", "No reports in the last " + data.keep_days + " days."));
      return;
    }
    box.appendChild(el("h2", "By day and version"));
    box.appendChild(table(
      ["day", "version", "reports", "author errors", "H7 errors", "refusals", "health errors", "hook faults", "hook timeouts"],
      days.map(function (d) {
        var faults = 0, timeouts = 0;
        for (var p in d.hooks) { faults += d.hooks[p].faults; timeouts += d.hooks[p].timeouts; }
        return [d.day, d.version, d.batches, sum(d.errors.author), sum(d.errors.h7), sum(d.refusals), rate(d.health), faults, timeouts];
      })
    ));
    var codes = {}, frames = {}, refusals = {};
    days.forEach(function (d) {
      add(codes, d.errors.author);
      add(codes, d.errors.h7);
      add(refusals, d.refusals);
      d.frames.forEach(function (f) { frames[f.at + " " + f.fn] = (frames[f.at + " " + f.fn] || 0) + f.count; });
    });
    var parts = [["Error codes", "code", codes], ["Stack frames", "file:line function", frames], ["Refusals by tool", "tool", refusals]];
    parts.forEach(function (p) {
      var rows = top(p[2], 20);
      if (!rows.length) return;
      box.appendChild(el("h2", p[0]));
      box.appendChild(table([p[1], "count"], rows));
    });
  }

  box.textContent = "";
  box.appendChild(el("p", "Loading..."));
  fetch("/api/plugin-reports/" + encodeURIComponent(name), { headers: { Accept: "application/json" } })
    .then(function (res) {
      if (!res.ok) throw new Error(String(res.status));
      return res.json();
    })
    .then(show, function () {
      box.textContent = "";
      box.appendChild(el("p", "The reports cannot be read right now."));
    });
})();
