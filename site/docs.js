// h7.dev/docs: search and keys. The pages work without it; it adds:
//   /      search every page (titles, headings, text: /docs/search.json)
//   [ ]    the previous and the next page
//   g      the docs index
//   ?      these keys
//   Esc    close the search or the keys
"use strict";

(function () {
  var box = document.getElementById("search");
  var input = document.getElementById("q");
  var hits = document.getElementById("hits");
  var help = document.getElementById("keys");
  var index = null;
  var selected = -1;

  if (box) box.hidden = false;

  function load() {
    if (index) return Promise.resolve(index);
    return fetch("/docs/search.json")
      .then(function (r) { return r.json(); })
      .then(function (data) { index = data; return data; });
  }

  function score(page, words) {
    var total = 0;
    for (var i = 0; i < words.length; i++) {
      var w = words[i];
      var s = 0;
      if (page.t.toLowerCase().indexOf(w) >= 0) s += 10;
      for (var j = 0; j < page.h.length; j++) if (page.h[j][1].toLowerCase().indexOf(w) >= 0) s += 4;
      if (page.x.toLowerCase().indexOf(w) >= 0) s += 1;
      if (!s) return 0;
      total += s;
    }
    return total;
  }

  function anchorFor(page, words) {
    for (var j = 0; j < page.h.length; j++) {
      var text = page.h[j][1].toLowerCase();
      for (var i = 0; i < words.length; i++) if (text.indexOf(words[i]) >= 0) return "#" + page.h[j][0];
    }
    return "";
  }

  function show(list) {
    hits.textContent = "";
    selected = list.length ? 0 : -1;
    list.forEach(function (hit, n) {
      var li = document.createElement("li");
      var a = document.createElement("a");
      a.href = hit.url;
      a.textContent = hit.page.t;
      var where = document.createElement("span");
      where.textContent = " " + hit.page.s;
      a.appendChild(where);
      if (n === 0) li.className = "on";
      li.appendChild(a);
      hits.appendChild(li);
    });
    hits.hidden = !list.length;
  }

  function search() {
    var words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) { show([]); return; }
    load().then(function (pages) {
      var found = [];
      pages.forEach(function (page) {
        var s = score(page, words);
        if (s) found.push({ page: page, score: s, url: page.u + anchorFor(page, words) });
      });
      found.sort(function (a, b) { return b.score - a.score; });
      show(found.slice(0, 8));
    });
  }

  function move(by) {
    var items = hits.querySelectorAll("li");
    if (!items.length) return;
    items[selected].className = "";
    selected = (selected + by + items.length) % items.length;
    items[selected].className = "on";
  }

  if (input) {
    input.addEventListener("input", search);
    input.addEventListener("focus", load);
    input.addEventListener("keydown", function (e) {
      if (e.key === "ArrowDown") { move(1); e.preventDefault(); }
      else if (e.key === "ArrowUp") { move(-1); e.preventDefault(); }
      else if (e.key === "Enter") {
        var on = hits.querySelector("li.on a");
        if (on) location.href = on.getAttribute("href");
      } else if (e.key === "Escape") {
        input.value = ""; show([]); input.blur();
      }
    });
  }

  function typing(t) {
    return t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable);
  }

  function go(rel) {
    var link = document.querySelector('link[rel="' + rel + '"]');
    if (link) location.href = link.getAttribute("href");
  }

  document.addEventListener("keydown", function (e) {
    if (e.ctrlKey || e.metaKey || e.altKey || typing(e.target)) return;
    if (e.key === "/" && input) { input.focus(); e.preventDefault(); }
    else if (e.key === "[") go("prev");
    else if (e.key === "]") go("next");
    else if (e.key === "g") location.href = "/docs";
    else if (e.key === "?" && help) { help.hidden = !help.hidden; }
    else if (e.key === "Escape" && help) { help.hidden = true; }
  });
})();
