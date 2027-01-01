// One headless Playwright run: screenshots and a layout check of the plugin
// library and changelog pages (and home/docs/roadmap/status for the shared edges).
//   node shoot.mjs <baseURL> <outDir> [pageFilter] [widthFilter]
import { chromium } from "playwright";
import fs from "node:fs";
import path from "node:path";

const base = process.argv[2] || "http://127.0.0.1:8791";
const out = process.argv[3] || "shots";
const pageFilter = process.argv[4] || "";
const widthFilter = process.argv[5] || "";
fs.mkdirSync(out, { recursive: true });

const VIEWPORTS = [
  [1920, 1080],
  [1440, 900],
  [1024, 768],
  [390, 844],
];

// name, url, full page?, checked?
const PAGES = [
  ["plugins", "/plugins/", true, true],
  ["plugins-q-git", "/plugins/?q=git", true, true],
  ["manager", "/plugins/manager", true, true],
  ["discord", "/plugins/discord", true, true],
  ["category-chats", "/plugins/category/chats", true, true],
  ["manager-health", "/plugins/manager/health", false, true],
  ["changelog", "/changelog/", false, true],
  ["changelog-full", "/changelog/", true, true],
  ["changelog-deep", "/changelog/#DEEP", false, true],
  ["home", "/", false, false],
  ["docs", "/docs/", false, false],
  ["roadmap", "/roadmap/", false, false],
  ["status", "/status/", false, false],
];

// What must share the header's content edges. edges: L, R or LR; box: border or content.
const EDGES = [
  // library
  [".page-head .wrap", "LR", "content", "hero content"],
  [".pl-head .wrap", "LR", "content", "plugin head"],
  [".pl-rule", "LR", "border", "hero rule"],
  [".pl-browse", "LR", "content", "sidebar + grid"],
  [".pl-filters", "L", "border", "sidebar"],
  [".pl-bar", "R", "border", "search row"],
  [".pl-grid", "R", "border", "card grid"],
  [".pl-tabs .wrap", "LR", "content", "section bar"],
  [".pl-page", "LR", "content", "plugin columns"],
  [".pl-pager", "LR", "content", "prev/next"],
  [".pl-side", "R", "border", "facts panel"],
  // changelog
  [".cl-jump", "LR", "border", "jump list"],
  [".rl-list", "LR", "border", "release list"],
  // shared
  [".foot > .wrap", "LR", "content", "footer"],
];

const report = [];
const fail = (page, vw, msg) => report.push({ page, vw, msg });

const browser = await chromium.launch({ headless: true });
let deep = null;
for (const [w, h] of VIEWPORTS) {
  if (widthFilter && String(w) !== widthFilter) continue;
  const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 1 });
  const page = await ctx.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  for (const [name, url0, full, checked] of PAGES) {
    if (pageFilter && !name.startsWith(pageFilter)) continue;
    let url = url0;
    if (url.includes("#DEEP")) {
      if (!deep) {
        await page.goto(base + "/changelog/", { waitUntil: "load" });
        // A day inside the oldest folded release that has days.
        deep = await page.evaluate(() => {
          const days = [...document.querySelectorAll(".rl:not(.rl-latest) .cl-day[id]")];
          return days.length ? days[Math.floor(days.length / 2)].id : "";
        });
      }
      url = url.replace("DEEP", deep);
    }
    await page.goto(base + url, { waitUntil: "load" });
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(150);
    const file = path.join(out, `${name}-${w}.png`);
    await page.screenshot({ path: file, fullPage: full });
    if (!checked) {
      // edges of the shared frame only
      const m = await page.evaluate(measureFrame);
      report.push({ page: name, vw: w, info: `header ${m.header} footer ${m.footer}` });
      continue;
    }
    const res = await page.evaluate(check, EDGES);
    for (const msg of res) fail(name, w, msg);
  }
  for (const e of errors) fail("js", w, e);
  await ctx.close();
}
await browser.close();

function measureFrame() {
  const cb = (el) => {
    if (!el) return "none";
    const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return `${Math.round(r.left + parseFloat(s.paddingLeft))}..${Math.round(r.right - parseFloat(s.paddingRight))}`;
  };
  return { header: cb(document.querySelector(".masthead .top")), footer: cb(document.querySelector(".foot > .wrap")) };
}

function check(EDGES) {
  const out = [];
  const vis = (el) => {
    if (!el) return false;
    const r = el.getBoundingClientRect();
    const s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.visibility !== "hidden" && s.display !== "none";
  };
  const box = (el, kind) => {
    const r = el.getBoundingClientRect(), s = getComputedStyle(el);
    if (kind === "content")
      return { l: r.left + parseFloat(s.paddingLeft) + parseFloat(s.borderLeftWidth), r: r.right - parseFloat(s.paddingRight) - parseFloat(s.borderRightWidth), t: r.top, b: r.bottom };
    return { l: r.left, r: r.right, t: r.top, b: r.bottom };
  };
  const top = document.querySelector(".masthead .top");
  const H = box(top, "content");
  const W = document.documentElement.clientWidth;
  // 1. shared edges
  for (const [sel, edges, kind, label] of EDGES) {
    for (const el of document.querySelectorAll(sel)) {
      if (!vis(el)) continue;
      const b = box(el, kind);
      if (edges.includes("L") && Math.abs(b.l - H.l) > 1) out.push(`${label} (${sel}) left ${b.l.toFixed(1)} != header ${H.l.toFixed(1)}`);
      if (edges.includes("R") && Math.abs(b.r - H.r) > 1) out.push(`${label} (${sel}) right ${b.r.toFixed(1)} != header ${H.r.toFixed(1)}`);
    }
  }
  // 2. horizontal overflow
  if (document.documentElement.scrollWidth > W + 1) out.push(`page scrolls sideways: ${document.documentElement.scrollWidth} > ${W}`);
  const scrollers = (el) => {
    for (let p = el.parentElement; p; p = p.parentElement) {
      const o = getComputedStyle(p).overflowX;
      if (o === "auto" || o === "scroll" || o === "hidden" || o === "clip") return true;
    }
    return false;
  };
  for (const el of document.querySelectorAll("main *, .pl-hero *, .page-head *, .pl-head *")) {
    if (!vis(el)) continue;
    const r = el.getBoundingClientRect();
    if ((r.right > W + 1 || r.left < -1) && !scrollers(el)) out.push(`overflows the viewport: ${el.tagName.toLowerCase()}.${[...el.classList].join(".")} ${r.left.toFixed(0)}..${r.right.toFixed(0)}`);
  }
  // text that overflows its own box (clipped or spilling)
  for (const el of document.querySelectorAll(".pl-card *, .pl-facts *, .pl-bar *, .cl-entry *, .rl-when *")) {
    if (!vis(el) || el.children.length) continue;
    if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX === "visible" && el.clientWidth > 0 && getComputedStyle(el).display !== "inline")
      out.push(`text spills out of ${el.tagName.toLowerCase()}.${[...el.classList].join(".")}: ${el.scrollWidth} > ${el.clientWidth}`);
  }
  // 3. cards on a shared grid: same row -> same y for the description, tag row and footer
  const cards = [...document.querySelectorAll(".pl-grid > li")].filter(vis);
  const rows = {};
  for (const c of cards) (rows[Math.round(c.getBoundingClientRect().top)] ||= []).push(c);
  for (const [y, row] of Object.entries(rows)) {
    if (row.length < 2) continue;
    for (const sel of [".pl-card-top", ".pl-desc", ".pl-svcs", ".pl-card-foot"]) {
      const ys = row.map((c) => c.querySelector(sel)).filter(Boolean).map((e) => e.getBoundingClientRect().top);
      if (ys.length && Math.max(...ys) - Math.min(...ys) > 1) out.push(`cards in the row at y=${y}: ${sel} tops differ (${ys.map((v) => v.toFixed(0)).join(", ")})`);
    }
    const hs = row.map((c) => c.getBoundingClientRect().height);
    if (Math.max(...hs) - Math.min(...hs) > 1) out.push(`cards in the row at y=${y}: heights differ`);
  }
  // all cards share one column width
  const ws = cards.map((c) => c.getBoundingClientRect().width);
  if (ws.length && Math.max(...ws) - Math.min(...ws) > 1) out.push(`card widths differ: ${Math.min(...ws).toFixed(0)}..${Math.max(...ws).toFixed(0)}`);
  // 4. no overlapping boxes among siblings that should stand apart
  const groups = [
    ".pl-bar > *", ".pl-grid > li", ".pl-browse > *", ".pl-page > *", ".pl-head .wrap > *", ".pl-card-top > *",
    ".pl-card > *", ".pl-pager > *", ".rl > *", ".cl-jump > *", ".page-head .wrap > *", ".pl-facts > div", ".top > *",
  ];
  const hit = (a, b) => a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 1 && b.top < a.bottom - 1;
  for (const g of groups) {
    const els = [...document.querySelectorAll(g)].filter(vis).filter((e) => getComputedStyle(e).position !== "absolute");
    for (let i = 0; i < els.length; i++)
      for (let j = i + 1; j < els.length; j++) {
        if (els[i].parentElement !== els[j].parentElement) continue;
        const a = els[i].getBoundingClientRect(), b = els[j].getBoundingClientRect();
        if (hit(a, b)) out.push(`overlap in ${g}: ${els[i].className || els[i].tagName} / ${els[j].className || els[j].tagName}`);
      }
  }
  // the pager and the side panel never touch
  const pager = document.querySelector(".pl-pager"), side = document.querySelector(".pl-side");
  if (pager && side && vis(pager) && vis(side) && hit(pager.getBoundingClientRect(), side.getBoundingClientRect())) out.push("side panel overlaps the pager");
  // 5. the head art stays clear of the head's text
  const hb = document.querySelector(".hb");
  if (hb && vis(hb)) {
    const s = getComputedStyle(hb);
    const ac = parseFloat(s.getPropertyValue("--ac")) || 12;
    const artL = W - (Math.max(parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--pad")) || 0, 0) + 0) - ac * 36;
    const artB = hb.getBoundingClientRect().top + ac * 10;
    for (const el of document.querySelectorAll(".page-head h1, .page-head .lede, .page-head .label, .pl-head h1, .pl-crumb, .pl-stats, .pl-lede")) {
      if (!vis(el)) continue;
      const r = el.getBoundingClientRect();
      // text width, not the block's
      const range = document.createRange();
      range.selectNodeContents(el);
      const tr = range.getBoundingClientRect();
      if (tr.right > artL && tr.top < artB) out.push(`head text under the art: ${el.tagName.toLowerCase()}.${el.className} right ${tr.right.toFixed(0)} > art ${artL.toFixed(0)}`);
    }
  }
  // 6. the changelog: no raw Markdown in summaries or entries
  for (const el of document.querySelectorAll(".rl summary, .cl-entry, .cl-overall, .rl-when")) {
    const t = el.innerText;
    if (/^\s*[-*+] /m.test(t) || /\*\*|__|`/.test(t)) out.push(`raw Markdown in ${el.tagName.toLowerCase()}.${el.className}: ${JSON.stringify(t.slice(0, 60))}`);
  }
  // a list marker drawn by a stylesheet reads as Markdown too
  for (const el of document.querySelectorAll("summary")) {
    if (!vis(el)) continue;
    const c = getComputedStyle(el, "::before").content;
    if (/^"[-+*] ?"$/.test(c)) out.push(`summary drawn with a Markdown bullet ${c}: ${JSON.stringify(el.innerText.slice(0, 40))}`);
  }
  // a deep link lands open and in view
  if (location.hash) {
    const t = document.getElementById(decodeURIComponent(location.hash.slice(1)));
    if (!t) out.push(`deep link target missing: ${location.hash}`);
    else {
      const d = t.closest("details");
      if (d && !d.open) out.push("deep link target is folded");
      const r = t.getBoundingClientRect();
      if (r.top < 0 || r.top > innerHeight) out.push(`deep link target not in view (top ${r.top.toFixed(0)})`);
    }
  }
  return out;
}

const bad = report.filter((r) => r.msg);
for (const r of report) console.log(`${r.msg ? "FAIL" : "info"} ${r.page}@${r.vw}: ${r.msg || r.info}`);
console.log(`\n${bad.length} problem(s)`);
fs.writeFileSync(path.join(out, "report.json"), JSON.stringify(report, null, 2));
