// h7.adam.lol/plugins: the search box, and each plugin's health tab.
//
// The search box: every plugin is listed without it; it hides the ones
// whose name, description and keywords (data-search, built by
// devtools/docs/h7docs/library.py) miss a word typed. `/` focuses it, and
// ?q= fills it.
(function () {
  "use strict";

  var find = document.getElementById("find");
  var box = document.getElementById("q");
  var list = document.getElementById("plugins");
  if (!find || !box || !list) return;
  find.hidden = false;
  var items = list.querySelectorAll("li[data-search]");
  var none = document.getElementById("none");

  function run() {
    var words = box.value.toLowerCase().split(/\s+/).filter(Boolean);
    var shown = 0;
    for (var i = 0; i < items.length; i++) {
      var hay = items[i].getAttribute("data-search") || "";
      var ok = words.every(function (w) { return hay.indexOf(w) !== -1; });
      items[i].hidden = !ok;
      if (ok) shown++;
    }
    if (none) none.hidden = shown !== 0;
  }

  box.addEventListener("input", run);
  document.addEventListener("keydown", function (e) {
    if (e.key === "/" && document.activeElement !== box) {
      e.preventDefault();
      box.focus();
    }
  });
  var q = new URLSearchParams(window.location.search).get("q");
  if (q) box.value = q;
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
