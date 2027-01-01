// H7 site (v10). The pages read fine without this file: the command is plain text, the system
// switch is two radio buttons, the token figure is already in the page.

// Show the command for the visitor's system.
if (/Win/.test(navigator.platform)) for (const os of document.querySelectorAll("[data-os=win]")) os.checked = true

// Copy the install command.
const said = document.getElementById("copy-status")
for (const button of document.querySelectorAll("[data-copy]")) {
  if (!navigator.clipboard) break
  button.hidden = false
  let timer
  button.addEventListener("click", async () => {
    clearTimeout(timer)
    try {
      await navigator.clipboard.writeText(button.dataset.copy)
      button.textContent = "Copied"
      button.classList.add("done")
      if (said) said.textContent = "Command copied to the clipboard"
    } catch {
      getSelection().selectAllChildren(button.previousElementSibling)
      button.textContent = "Selected"
      if (said) said.textContent = "Command selected: press Ctrl+C or Cmd+C"
    }
    timer = setTimeout(() => { button.textContent = "Copy"; button.classList.remove("done"); if (said) said.textContent = "" }, 2000)
  })
}

// The token count rolls in once, when the page loads: every digit runs up through its cell like a
// counter wheel, and they settle from the right to the left. After that a digit that changes rolls one
// step. tokens.js still owns the number: it writes plain digits, and this dresses them each time.
// With reduced motion, or without this file, the number just stands there.
const tally = document.querySelector("[data-tokens-n]")
if (tally && tally.animate && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
  const began = performance.now(), FIRST = 520, EACH = 95
  let shown = ""
  const strip = (cell, digits, ms, at) => {
    const b = document.createElement("b")
    for (const d of digits) b.append(Object.assign(document.createElement("u"), { textContent: d }))
    cell.replaceChildren(b)
    const a = b.animate([{ transform: "translateY(0)" }, { transform: `translateY(${1 - digits.length}em)` }], { duration: ms, easing: "cubic-bezier(.2,.75,.25,1)", fill: "both" })
    a.currentTime = at
  }
  const dress = () => {
    const cells = [...tally.children].filter((c) => c.tagName === "I" && !c.firstElementChild).reverse()
    const now = performance.now() - began, text = cells.map((c) => c.textContent).join("")
    cells.forEach((cell, k) => {
      const d = Number(cell.textContent), ms = FIRST + k * EACH
      if (now < ms) {
        // The run-in: a longer strip the further left the digit is, ending on the digit itself.
        const n = 7 + k * 2
        strip(cell, Array.from({ length: n }, (_, i) => (((d - n + 1 + i) % 10) + 10) % 10), ms, now)
      } else if (shown && shown[k] !== undefined && shown[k] !== String(d)) {
        strip(cell, [shown[k], d], 260, 0)
      }
    })
    if (text) shown = text
    tally.classList.add("rolled")
  }
  dress()
  new MutationObserver(dress).observe(tally, { childList: true })
}

// One thread, two windows. Click the one behind and it comes to the front, as windows do.
const wins = document.querySelector("[data-wins]")
if (wins) {
  const all = [...wins.querySelectorAll(".w")]
  for (const w of all) w.addEventListener("click", () => {
    for (const o of all) { o.classList.toggle("front", o === w); o.setAttribute("aria-pressed", String(o === w)) }
  })
}

// The header: once the page has moved it becomes the short dark bar.
const mast = document.querySelector("[data-mast]")
if (mast) {
  // "ink" is the fallback for the home header's turn from paper to ink where CSS scroll timelines are missing (or motion is reduced).
  const stick = () => { mast.classList.toggle("stuck", scrollY > 8); mast.classList.toggle("ink", scrollY > 72) }
  addEventListener("scroll", stick, { passive: true })
  stick()
}

// The mark in the footer: the site's flat orange h7 with the terminal app's light passing over it (the
// ember_sweep preset of clients/tui/src/view/motion.ts, as home.ts runs it over its mark): a light crosses
// on a slant for 2.2s, then rests for 3.8s. Each pixel goes from the orange towards --sweep (set in the
// stylesheet) and back. Frames are drawn only during a crossing, while the mark is on screen and the tab
// is shown. With reduced motion, or without this file, the mark is plain orange.
const mark = document.querySelector("[data-mark]")
if (mark) {
  const MS = 2200, CYCLE = 6000, WIDTH = 4, STRENGTH = 0.9, W = Number(mark.dataset.mark)
  const hex = (h) => [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16))
  const BASE = "#ff6a1f", RGB = hex(BASE)
  const to = getComputedStyle(mark).getPropertyValue("--sweep").trim()
  const LIGHT = hex(/^#[0-9a-f]{6}$/i.test(to) ? to : "#fff3dc")
  const X1 = 0.37, X2 = 0.63, Y1 = 0, Y2 = 1   // "sine"
  const at = (a, b, s) => 3 * a * s * (1 - s) ** 2 + 3 * b * s * s * (1 - s) + s ** 3
  const ease = (x) => {
    if (x <= 0) return 0
    if (x >= 1) return 1
    let lo = 0, hi = 1, s = x
    for (let i = 0; i < 30; i++) {
      const e = at(X1, X2, s) - x
      if (Math.abs(e) < 1e-5) break
      if (e > 0) hi = s; else lo = s
      s = (lo + hi) / 2
    }
    return at(Y1, Y2, s)
  }
  const glow = (d, w) => (d >= w ? 0 : (1 - d / w) ** 1.6)
  const cells = [...mark.querySelectorAll("rect")].map((r) => ({ r, c: Number(r.dataset.c), y: Number(r.dataset.y), now: "" }))
  // One frame, `phase` ms into the cycle.
  const paint = (phase) => {
    const pos = phase < MS ? -2.5 * WIDTH + (W + 5 * WIDTH) * ease(phase / MS) : undefined
    for (const p of cells) {
      let fill = ""
      if (pos !== undefined) {
        const g = glow(Math.abs(p.c + p.y * 2 - pos), WIDTH) * STRENGTH
        if (g > 0) fill = "#" + RGB.map((v, i) => Math.round(v + (LIGHT[i] - v) * Math.min(1, g)).toString(16).padStart(2, "0")).join("")
      }
      if (fill !== p.now) { if (fill) p.r.setAttribute("fill", fill); else p.r.removeAttribute("fill"); p.now = fill }
    }
  }
  mark.paint = paint
  if (!matchMedia("(prefers-reduced-motion: reduce)").matches && "IntersectionObserver" in window) {
    let seen = false, frame = 0, timer = 0
    const stop = () => { cancelAnimationFrame(frame); clearTimeout(timer); frame = timer = 0 }
    const tick = () => {
      frame = timer = 0
      if (!seen || document.hidden) return
      const phase = performance.now() % CYCLE
      paint(phase)
      if (phase < MS) frame = requestAnimationFrame(tick)
      else timer = setTimeout(tick, CYCLE - phase)
    }
    const go = () => { stop(); if (seen && !document.hidden) tick(); else paint(MS) }
    new IntersectionObserver((e) => { seen = e[e.length - 1].isIntersecting; go() }).observe(mark)
    document.addEventListener("visibilitychange", go)
  }
}

// Status: ask for each public piece of this site from the visitor's browser and say which answer. Nothing is stored.
const ledger = document.querySelector("[data-ledger]")
if (ledger) {
  const rows = [...ledger.querySelectorAll("[data-check]")]
  const verdict = ledger.querySelector("[data-verdict]"), when = ledger.querySelector("[data-when]"), again = ledger.querySelector("[data-again]")
  const was = new Map(rows.map((li) => [li, li.querySelector(".sl-t").innerHTML]))
  const cmd = (c) => '<span class="sl-cmd"><code>' + c.replace(/https:\/\/\S{40,}/g, (u) => u.replace(/(?<=\w)\/(?=\w)/g, "/<wbr>")) + '</code><button type="button" data-cp="' + c + '">Copy</button></span>'
  const github = " It fetches the same H7 from GitHub, not from this site."
  const fix = (docs) => {
    const ways = ' <a href="' + (docs ? "/docs/guide/install/#with-a-package-manager" : "https://github.com/hkfe/h7/releases") + '">Other ways to install</a>'
    return {
      sh: "<p>Use Homebrew instead." + github + ways + "</p>" + cmd("brew tap hkfe/h7 https://github.com/hkfe/h7 &amp;&amp; brew install hkfe/h7/h7"),
      ps1: "<p>Use Scoop instead." + github + ways + "</p>" + cmd("scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json"),
      site: "<p>The homepage is not answering. H7 that is already installed is not affected.</p>",
      docs: '<p>The same pages are in the repository, <a href="https://github.com/hkfe/h7/tree/staging/docs">under docs on GitHub</a>.</p>',
      tokens: "<p>The figure on the homepage may be missing. Installing and running H7 are not affected.</p>",
    }
  }
  const list = (a) => a.length < 2 ? a.join("") : a.slice(0, -1).join(", ") + " and " + a[a.length - 1]
  const set = (li, state, word) => { li.dataset.state = state; li.querySelector(".sl-s b").textContent = word }
  const one = async (li) => {
    try {
      const r = await fetch(li.dataset.url, { cache: "no-store" })
      return r.ok && (li.dataset.check !== "tokens" || typeof (await r.json()).total === "number")
    } catch { return false }
  }
  const all = async () => {
    ledger.dataset.status = "checking"
    again.disabled = true
    verdict.textContent = "Checking."
    for (const li of rows) { set(li, "checking", "Checking"); li.querySelector(".sl-t").innerHTML = was.get(li) }
    const ok = await Promise.all(rows.map(one))
    const down = rows.filter((li, k) => !ok[k]), offline = down.length === rows.length
    const help = fix(ok[rows.findIndex((li) => li.dataset.check === "docs")])
    rows.forEach((li, k) => {
      set(li, ok[k] ? "up" : "down", ok[k] ? "Answers" : "No answer")
      if (!ok[k] && !offline) li.querySelector(".sl-t").innerHTML = help[li.dataset.check]   // the remedy, only where one is needed
    })
    ledger.dataset.status = down.length ? "down" : "up"
    verdict.textContent = offline ? "Nothing answers. That is usually your own connection." : down.length ? "Not answering: " + list(down.map((li) => li.dataset.the)) + "." : "Everything answers."
    when.textContent = "Checked at " + new Date().toLocaleTimeString() + ", from your browser."
    again.hidden = false
    again.disabled = false
  }
  again.addEventListener("click", all)
  ledger.addEventListener("click", async (e) => {
    const b = e.target.closest("[data-cp]")
    if (!b) return
    try { await navigator.clipboard.writeText(b.dataset.cp); b.textContent = "Copied"; setTimeout(() => { b.textContent = "Copy" }, 1600) } catch {}
  })
  all()
}

// The docs home: typing in "Find a page" hides the cards and index rows that do not match.
(function () {
  var box = document.querySelector("[data-find]");
  if (!box) return;
  box.hidden = false;
  var input = box.querySelector("input"), none = box.querySelector(".find-none");
  var items = [].slice.call(document.querySelectorAll("[data-f]"));
  var secs = [].slice.call(document.querySelectorAll("[data-fsec]"));
  input.addEventListener("input", function () {
    var q = input.value.trim().toLowerCase(), n = 0;
    items.forEach(function (li) {
      var ok = !q || li.textContent.toLowerCase().indexOf(q) > -1;
      li.hidden = !ok;
      if (ok) n++;
    });
    secs.forEach(function (s) { s.hidden = !s.querySelector("[data-f]:not([hidden])"); });
    none.hidden = n > 0;
  });
})();
