// h7.adam.lol/docs. The pages work without it; it adds:
//   - a Copy button on every code block (not on the API reference's signatures);
//   - search over every page (titles, headings, text: /docs/search.json,
//     fetched the first time the box is used); / focuses it;
//   - [ and ] for the previous and the next page;
//   - the current section, marked in the contents column;
//   - a table wider than the column (it scrolls sideways) takes focus and
//     becomes a region named after its heading, so a keyboard can scroll it.
"use strict";

(function () {
  // --- Copy buttons ---------------------------------------------------------

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) return navigator.clipboard.writeText(text);
    return new Promise(function (resolve, reject) {
      var area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.className = "sr-only";
      document.body.appendChild(area);
      area.select();
      var ok = false;
      try { ok = document.execCommand("copy"); } catch (e) { ok = false; }
      document.body.removeChild(area);
      if (ok) resolve(); else reject(new Error("copy"));
    });
  }

  Array.prototype.forEach.call(document.querySelectorAll(".doc pre:not(.sig)"), function (pre) {
    var wrap = document.createElement("div");
    wrap.className = "code";
    pre.parentNode.insertBefore(wrap, pre);
    wrap.appendChild(pre);
    var button = document.createElement("button");
    button.type = "button";
    button.className = "copy";
    button.textContent = "Copy";
    button.setAttribute("aria-label", "Copy this code");
    var timer = 0;
    button.addEventListener("click", function () {
      copyText(pre.textContent.replace(/\n$/, "")).then(
        function () { button.textContent = "Copied"; button.setAttribute("data-done", ""); },
        function () { button.textContent = "Select and copy"; }
      ).then(function () {
        clearTimeout(timer);
        timer = setTimeout(function () { button.textContent = "Copy"; button.removeAttribute("data-done"); }, 2000);
      });
    });
    wrap.appendChild(button);
  });

  // --- Tables that scroll ---------------------------------------------------

  var tables = document.querySelectorAll(".prose .table[data-label]");
  function scrollable() {
    Array.prototype.forEach.call(tables, function (box) {
      if (box.scrollWidth > box.clientWidth + 1) {
        box.setAttribute("tabindex", "0");
        box.setAttribute("aria-label", box.getAttribute("data-label"));
      } else {
        box.removeAttribute("tabindex");
        box.removeAttribute("aria-label");
      }
    });
  }
  if (tables.length) {
    scrollable();
    var pending = 0;
    window.addEventListener("resize", function () {
      if (!pending) pending = requestAnimationFrame(function () { pending = 0; scrollable(); });
    });
  }

  // --- Search ---------------------------------------------------------------

  var box = document.getElementById("search");
  var input = document.getElementById("q");
  var hits = document.getElementById("hits");
  var index = null;
  var selected = -1;

  if (box && input && hits && window.fetch) {
    box.hidden = false;
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-expanded", "false");
    input.setAttribute("aria-autocomplete", "list");
    hits.setAttribute("role", "listbox");
  } else {
    input = null;
  }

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

  // The first heading that holds every word, else one that holds any.
  function headingFor(page, words) {
    var any = null;
    for (var j = 0; j < page.h.length; j++) {
      var text = page.h[j][1].toLowerCase();
      var all = true;
      for (var i = 0; i < words.length; i++) {
        if (text.indexOf(words[i]) >= 0) { if (!any) any = page.h[j]; } else all = false;
      }
      if (all) return page.h[j];
    }
    return any;
  }

  function show(list, words) {
    hits.textContent = "";
    selected = list.length ? 0 : -1;
    list.forEach(function (hit, n) {
      var li = document.createElement("li");
      li.id = "hit-" + n;
      li.setAttribute("role", "option");
      var a = document.createElement("a");
      a.href = hit.url;
      a.tabIndex = -1;
      a.textContent = hit.heading ? hit.heading[1] : hit.page.t;
      var where = document.createElement("span");
      where.textContent = hit.heading ? hit.page.s + " · " + hit.page.t : hit.page.s;
      a.appendChild(where);
      if (n === 0) { li.className = "on"; li.setAttribute("aria-selected", "true"); }
      li.appendChild(a);
      hits.appendChild(li);
    });
    if (!list.length && words.length) {
      var none = document.createElement("li");
      none.className = "none";
      none.textContent = "Nothing matches.";
      hits.appendChild(none);
    }
    var open = list.length > 0 || words.length > 0;
    hits.hidden = !open;
    input.setAttribute("aria-expanded", open ? "true" : "false");
    if (list.length) input.setAttribute("aria-activedescendant", "hit-0");
    else input.removeAttribute("aria-activedescendant");
  }

  function search() {
    var words = input.value.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) { show([], []); return; }
    load().then(function (pages) {
      var found = [];
      pages.forEach(function (page) {
        var s = score(page, words);
        if (!s) return;
        var heading = headingFor(page, words);
        found.push({ page: page, score: s, heading: heading, url: page.u + (heading ? "#" + heading[0] : "") });
      });
      found.sort(function (a, b) { return b.score - a.score; });
      show(found.slice(0, 8), words);
    });
  }

  function move(by) {
    var items = hits.querySelectorAll("li[role=option]");
    if (!items.length) return;
    items[selected].className = "";
    items[selected].removeAttribute("aria-selected");
    selected = (selected + by + items.length) % items.length;
    items[selected].className = "on";
    items[selected].setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", items[selected].id);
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
        input.value = ""; show([], []);
      }
    });
    document.addEventListener("click", function (e) {
      if (!box.contains(e.target)) { hits.hidden = true; input.setAttribute("aria-expanded", "false"); }
    });
  }

  // --- Keys -----------------------------------------------------------------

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
  });

  // --- The current section, in the contents column ---------------------------

  var toc = document.querySelector(".toc");
  if (toc && window.IntersectionObserver) {
    var links = {};
    Array.prototype.forEach.call(toc.querySelectorAll("a"), function (a) { links[a.getAttribute("href").slice(1)] = a; });
    var heads = Array.prototype.filter.call(document.querySelectorAll(".prose h2[id], .prose h3[id]"), function (h) { return links[h.id]; });
    var current = null;
    var observer = new IntersectionObserver(function () {
      // The last heading above the top third of the window.
      var line = window.innerHeight / 3;
      var on = null;
      for (var i = 0; i < heads.length; i++) {
        if (heads[i].getBoundingClientRect().top <= line) on = heads[i]; else break;
      }
      var link = on ? links[on.id] : null;
      if (link === current) return;
      if (current) current.classList.remove("on");
      if (link) link.classList.add("on");
      current = link;
    }, { rootMargin: "0px 0px -66% 0px" });
    heads.forEach(function (h) { observer.observe(h); });
  }
})();
