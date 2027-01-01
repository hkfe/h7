// Docs frame check: the reframed pages and the shared header/footer.
import { chromium } from "playwright";
import fs from "node:fs";
const base = process.argv[2] || "http://127.0.0.1:8791";
const out = process.argv[3] || "docs-shots";
fs.mkdirSync(out, { recursive: true });
const PAGES = ["/docs/guide/debugging", "/docs/plugins/api/limits", "/docs/plugins/api/tree", "/docs/plugins/api/problems", "/docs/plugins/dev-loop", "/docs/plugins/errors", "/docs/plugins/", "/docs/", "/docs/guide/config/", "/"];
const VW = [[1920, 1080], [1440, 900], [1024, 768], [390, 844]];
const b = await chromium.launch({ headless: true });
let n = 0;
for (const [w, h] of VW) {
  const p = await b.newPage({ viewport: { width: w, height: h } });
  for (const url of PAGES) {
    await p.goto(base + url, { waitUntil: "load" });
    await p.evaluate(() => document.fonts.ready);
    const name = url.replace(/\//g, "_") || "home";
    if ([1920, 390].includes(w)) await p.screenshot({ path: `${out}/${name}-${w}.png` });
    const res = await p.evaluate(async () => {
      const bad = [];
      const W = document.documentElement.clientWidth;
      const top = document.querySelector(".masthead .top");
      if (!top) { bad.push("no current header"); return bad; }
      if (document.querySelector(".site-header")) bad.push("old header");
      const s = getComputedStyle(top), r = top.getBoundingClientRect();
      const L = r.left + parseFloat(s.paddingLeft), R = r.right - parseFloat(s.paddingRight);
      if (document.documentElement.scrollWidth > W + 1) bad.push(`scrolls sideways ${document.documentElement.scrollWidth}`);
      const vis = (e) => { const q = e.getBoundingClientRect(), c = getComputedStyle(e); return q.width > 0 && q.height > 0 && c.visibility !== "hidden" && c.display !== "none" && !e.closest("details:not([open]) > :not(summary)"); };
      for (const e of top.querySelectorAll("*")) {
        if (!vis(e)) continue;
        const q = e.getBoundingClientRect();
        if (q.right > R + 1 || q.left < L - 1) bad.push(`header item ${e.tagName}.${e.className} ${q.left.toFixed(1)}..${q.right.toFixed(1)} outside ${L}..${R}`);
      }
      for (const e of document.querySelectorAll("main pre, main .code, main table")) {
        if (!vis(e)) continue;
        const q = e.getBoundingClientRect();
        if (q.right > W + 1) bad.push(`code/table past the viewport: ${q.right.toFixed(0)}`);
      }
      // scroll to the end: the side menu and toc must not overlap the footer
      window.scrollTo(0, document.documentElement.scrollHeight);
      await new Promise((r) => setTimeout(r, 100));
      const foot = document.querySelector(".foot");
      for (const sel of ["nav.side", "nav.toc"]) {
        const e = document.querySelector(sel);
        if (!e || !foot || !vis(e)) continue;
        const a = e.getBoundingClientRect(), f = foot.getBoundingClientRect();
        if (a.bottom > f.top + 1 && a.top < f.bottom) bad.push(`${sel} overlaps the footer (${a.bottom.toFixed(0)} > ${f.top.toFixed(0)})`);
      }
      // footer items inside the column
      for (const e of document.querySelectorAll(".foot .wrap *")) {
        if (!vis(e) || e.closest("svg")) continue;
        const q = e.getBoundingClientRect();
        if (q.right > R + 1 || q.left < L - 1) bad.push(`footer item ${e.tagName}.${e.className} ${q.left.toFixed(0)}..${q.right.toFixed(0)} outside ${L.toFixed(0)}..${R.toFixed(0)}`);
      }
      return bad;
    });
    for (const m of res) { n++; console.log(`FAIL ${url}@${w}: ${m}`); }
  }
  await p.close();
}
await b.close();
console.log(`${n} problem(s)`);
