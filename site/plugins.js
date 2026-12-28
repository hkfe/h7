// h7.adam.lol/plugins: the search box. Every plugin is listed without it; it
// leaves out the ones whose name, description and keywords (data-search, built
// by devtools/docs/h7docs/library.py) miss a word typed. `/` focuses it,
// and ?q= fills it.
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
    // Taken out of the list rather than `hidden`: docs.css lays its items out.
    list.textContent = "";
    for (var i = 0; i < items.length; i++) {
      var hay = items[i].getAttribute("data-search") || "";
      var ok = words.every(function (w) { return hay.indexOf(w) !== -1; });
      if (ok) {
        list.appendChild(items[i]);
        shown++;
      }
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
