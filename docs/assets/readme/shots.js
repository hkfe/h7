// Draws the README pictures. The H7 views come from the TUI's snapshot
// baselines (clients/tui/snap/baselines/*.snap): the real frames in the
// theme's real colours, drawn in JetBrains Mono (devtools/h7-snap/fonts) at
// one size. Around them goes the site's look (PR #1841): ink #0c0c0c, paper
// #ececec, one orange #ff6a1f with its darker strip #bf5017, Departure Mono
// for tags and labels, Geist Pixel for headlines, the 8px orange square that
// starts a label. No gradients, glow or blur. Headless Chromium through
// playwright-core; nothing opens on screen.
//
// To regenerate, from the repo root:
//   npm i --no-save playwright-core && npx playwright-core install chromium-headless-shell
//   node docs/assets/readme/shots.js
//
// shots.json is a list of jobs. Every picture is written at 2x.
//   {"kind": "frame", "snap", "out", "tag", "pick"?, "cols"?, "width"?, "rows"?}
//       A snapshot in the window frame. pick chooses frame rows (0-based,
//       inclusive), cols the columns; width (cells) and rows fix the size and
//       the crop is centred inside it. tag is the label on the frame's tab.
//   {"kind": "hero", ...the same}
//       A frame on the site's orange plate, which steps up in pixels.
//   {"kind": "head", "out", "label", "lines": [first, second]}
//       A section head: the label, then a two line headline with the second
//       line in orange. Written as out-dark.png and out-light.png.
//   {"kind": "strip", "out", "width"}
//       The orange pixel strip that closes the page, as SVG.
const fs = require('fs');
const path = require('path');
const { chromium } = require('playwright-core');

function parseSnap(text) {
  const lines = text.split(/\r?\n/);
  let i = 0;
  const snap = { palette: [], text: [], wide: {}, style: [] };
  let mode = 'head';
  for (; i < lines.length; i++) {
    const l = lines[i];
    if (mode === 'head') {
      if (l.startsWith('size ')) { const [w, h] = l.slice(5).split('x').map(Number); snap.w = w; snap.h = h; }
      else if (l === 'palette') mode = 'palette';
      continue;
    }
    if (l === 'text') { mode = 'text'; continue; }
    if (l === 'wide') { mode = 'wide'; continue; }
    if (l === 'style') { mode = 'style'; continue; }
    if (mode === 'palette') {
      const m = l.match(/^\s*(\d+) fg=(\S+) bg=(\S+) a=(\S*)$/);
      if (m) snap.palette[+m[1]] = { fg: m[2], bg: m[3] === '-' ? null : m[3], a: m[4] };
    } else if (mode === 'text') {
      if (l.startsWith('|')) snap.text.push(l.slice(1, l.length - 1));
    } else if (mode === 'wide') {
      const m = l.match(/^\s*(\d+): (.*)$/);
      if (m) snap.wide[+m[1]] = new Set(m[2].split(' ').map(Number));
    } else if (mode === 'style') {
      const m = l.match(/^\s*(\d+): (.*)$/);
      if (m) {
        const row = [];
        for (const run of m[2].split(' ')) { const [p, n] = run.split('*').map(Number); for (let k = 0; k < n; k++) row.push(p); }
        snap.style[+m[1]] = row;
      }
    }
  }
  const seg = new Intl.Segmenter('en', { granularity: 'grapheme' });
  snap.cells = snap.text.map((t, r) => {
    const out = [];
    const wide = snap.wide[r] || new Set();
    let col = 0;
    for (const { segment } of seg.segment(t)) {
      out[col] = { ch: segment, wide: wide.has(col), st: snap.style[r][col] };
      if (wide.has(col)) { out[col + 1] = { ch: '', cont: true, st: snap.style[r][col + 1] }; col += 2; } else col += 1;
    }
    return out;
  });
  return snap;
}

const ROOT = path.join(__dirname, '..', '..', '..');
const font = (dir, file) => fs.readFileSync(path.join(dir, file)).toString('base64');
const MONO = path.join(ROOT, 'devtools', 'h7-snap', 'fonts');
const OWN = path.join(__dirname, 'fonts');
const PAGE = () => `<!doctype html><html><head><style>
@font-face{font-family:"JetBrains Mono";font-weight:400;src:url(data:font/ttf;base64,${font(MONO, 'JetBrainsMono-Regular.ttf')})}
@font-face{font-family:"JetBrains Mono";font-weight:700;src:url(data:font/ttf;base64,${font(MONO, 'JetBrainsMono-Bold.ttf')})}
@font-face{font-family:"Departure Mono";src:url(data:font/woff2;base64,${font(OWN, 'departure-mono-400.woff2')})}
@font-face{font-family:"Geist Pixel";src:url(data:font/woff2;base64,${font(OWN, 'geist-pixel-Square.woff2')})}
</style></head><body style="margin:0;background:transparent">
<canvas id="c"></canvas>
<script>
const DPR = 2;
const INK = '#0c0c0c', PAPER = '#ececec', EMBER = '#ff6a1f', UNDER = '#bf5017', LINE = '#383838', GREY = '#868686', NIGHT2 = '#b0b0b0';
const FS = 14, FONT = '"JetBrains Mono", monospace', PIXEL = '"Departure Mono", monospace';
// The window frame: a tab with its tag, a 1px edge, the ink body and the
// darker strip under it, offset down and right.
const PAD = 20, TAB = 22, DROP = 8;
const c = document.getElementById('c');
const x = c.getContext('2d');
const size = (W, H) => { c.width = W * DPR; c.height = H * DPR; x.setTransform(DPR, 0, 0, DPR, 0, 0); x.clearRect(0, 0, W, H); };
const metrics = () => { x.font = FS + 'px ' + FONT; return { CW: x.measureText('M').width, CH: Math.round(FS * 1.42) }; };

// The frame's outer size for a grid of cells.
window.frameSize = (opts, rows, cols) => {
  const { CW, CH } = metrics();
  const w = Math.ceil((opts.width || cols) * CW + PAD * 2), h = Math.ceil((opts.rows || rows) * CH + PAD * 2);
  return { w, h, W: w + DROP, H: TAB + h + DROP };
};

// Draws a frame with its top-left corner (the tab's) at X, Y.
function frame(snap, opts, X, Y) {
  const { CW, CH } = metrics();
  const rows = snap.h, [c0, c1] = opts.cols || [0, snap.w - 1], cols = c1 - c0 + 1;
  const { w, h } = window.frameSize(opts, rows, cols);
  const top = Y + TAB;
  x.fillStyle = UNDER; x.fillRect(X + DROP, top + DROP, w, h);
  x.fillStyle = LINE; x.fillRect(X, top, w, h);
  x.fillStyle = INK; x.fillRect(X + 1, top + 1, w - 2, h - 2);
  // The tab: ink, edged like the frame, open into it.
  x.font = '11px ' + PIXEL;
  const [mark, ...rest] = opts.tag.split(' ');
  const word = ' ' + rest.join(' ');
  const tw = Math.ceil(x.measureText(mark + word).width) + 20;
  x.fillStyle = LINE; x.fillRect(X, Y, tw, TAB + 1);
  x.fillStyle = INK; x.fillRect(X + 1, Y + 1, tw - 2, TAB + 1);
  x.textBaseline = 'middle'; x.textAlign = 'left';
  x.fillStyle = EMBER; x.fillText(mark, X + 10, Y + TAB / 2 + 1);
  x.fillStyle = NIGHT2; x.fillText(word, X + 10 + x.measureText(mark).width, Y + TAB / 2 + 1);
  const gridW = cols * CW, gridH = rows * CH;
  const offX = Math.round(((opts.width || cols) * CW - gridW) / 2), offY = Math.round(((opts.rows || rows) * CH - gridH) / 2);
  x.save();
  x.translate(X + PAD + offX, top + PAD + offY);
  grid(snap, c0, rows, cols, CW, CH);
  x.restore();
}

function grid(snap, c0, rows, cols, CW, CH) {
  const pal = snap.palette;
  const fgOf = (p) => { const s = pal[p]; let fg = s.fg, bg = s.bg || INK; if (s.a.includes('r')) [fg, bg] = [bg, fg]; return { fg, bg: s.a.includes('r') || s.bg ? bg : null, a: s.a }; };
  for (let r = 0; r < rows; r++) for (let k = 0; k < cols; k++) {
    const cell = snap.cells[r][c0 + k]; if (!cell) continue;
    const st = fgOf(cell.st); if (st.bg) { x.fillStyle = st.bg; x.fillRect(k * CW - 0.3, r * CH - 0.3, CW + 0.6, CH + 0.6); }
  }
  const box = (ch, X, Y, color) => {
    const cx = X + CW / 2, cy = Y + CH / 2, lw = 1.1;
    x.strokeStyle = color; x.fillStyle = color; x.lineWidth = lw; x.lineCap = 'butt';
    const L = (a, b, c2, d) => { x.beginPath(); x.moveTo(a, b); x.lineTo(c2, d); x.stroke(); };
    const H_ = () => L(X, cy, X + CW, cy), V_ = () => L(cx, Y, cx, Y + CH);
    const R = Math.min(CW, CH) / 2;
    switch (ch) {
      case '─': H_(); return true; case '│': V_(); return true;
      case '━': x.lineWidth = 2.2; H_(); return true; case '┃': x.lineWidth = 2.2; V_(); return true;
      case '┌': L(cx, cy, X + CW, cy); L(cx, cy, cx, Y + CH); return true;
      case '┐': L(X, cy, cx, cy); L(cx, cy, cx, Y + CH); return true;
      case '└': L(cx, Y, cx, cy); L(cx, cy, X + CW, cy); return true;
      case '┘': L(cx, Y, cx, cy); L(X, cy, cx, cy); return true;
      case '├': V_(); L(cx, cy, X + CW, cy); return true; case '┤': V_(); L(X, cy, cx, cy); return true;
      case '┬': H_(); L(cx, cy, cx, Y + CH); return true; case '┴': H_(); L(cx, Y, cx, cy); return true;
      case '┼': H_(); V_(); return true;
      case '╭': x.beginPath(); x.moveTo(X + CW, cy); x.arcTo(cx, cy, cx, Y + CH, R * 0.9); x.lineTo(cx, Y + CH); x.stroke(); return true;
      case '╮': x.beginPath(); x.moveTo(X, cy); x.arcTo(cx, cy, cx, Y + CH, R * 0.9); x.lineTo(cx, Y + CH); x.stroke(); return true;
      case '╰': x.beginPath(); x.moveTo(cx, Y); x.arcTo(cx, cy, X + CW, cy, R * 0.9); x.lineTo(X + CW, cy); x.stroke(); return true;
      case '╯': x.beginPath(); x.moveTo(cx, Y); x.arcTo(cx, cy, X, cy, R * 0.9); x.lineTo(X, cy); x.stroke(); return true;
      case '█': x.fillRect(X - 0.2, Y - 0.2, CW + 0.4, CH + 0.4); return true;
      case '▀': x.fillRect(X - 0.2, Y - 0.2, CW + 0.4, CH / 2 + 0.2); return true;
      case '▄': x.fillRect(X - 0.2, Y + CH / 2, CW + 0.4, CH / 2 + 0.2); return true;
      case '▌': x.fillRect(X, Y - 0.2, CW / 2, CH + 0.4); return true;
      case '▐': x.fillRect(X + CW / 2, Y - 0.2, CW / 2, CH + 0.4); return true;
      case '▁': x.fillRect(X, Y + CH * 7 / 8, CW, CH / 8); return true;
      case '▔': x.fillRect(X, Y, CW, CH / 8); return true;
      case '▂': case '▃': case '▅': case '▆': case '▇': { const n = '▁▂▃▄▅▆▇'.indexOf(ch) + 1; x.fillRect(X - 0.2, Y + CH * (8 - n) / 8, CW + 0.4, CH * n / 8 + 0.2); return true; }
      case '░': x.globalAlpha *= 0.28; x.fillRect(X, Y + CH * 0.15, CW, CH * 0.7); return true;
      case '▒': x.globalAlpha *= 0.5; x.fillRect(X, Y + CH * 0.15, CW, CH * 0.7); return true;
    }
    return false;
  };
  x.textBaseline = 'middle';
  for (let r = 0; r < rows; r++) for (let k = 0; k < cols; k++) {
    const cell = snap.cells[r][c0 + k]; if (!cell || cell.cont || cell.ch === ' ' || cell.ch === '') continue;
    const st = fgOf(cell.st);
    const X = k * CW, Y = r * CH;
    x.globalAlpha = st.a.includes('d') ? 0.55 : 1;
    if (st.a.includes('h')) continue;
    if (box(cell.ch, X, Y, st.fg)) { x.globalAlpha = 1; continue; }
    x.font = (st.a.includes('i') ? 'italic ' : '') + (st.a.includes('b') ? '700 ' : '400 ') + FS + 'px ' + FONT;
    x.fillStyle = st.fg;
    const w = cell.wide ? CW * 2 : CW;
    const mw = x.measureText(cell.ch).width;
    if (mw > w * 1.05) { x.save(); x.translate(X, 0); x.scale(w / mw, 1); x.fillText(cell.ch, 0, Y + CH / 2 + 0.5); x.restore(); }
    else x.fillText(cell.ch, X + (w - mw) / 2, Y + CH / 2 + 0.5);
    if (st.a.includes('u')) x.fillRect(X, Y + CH - 2, w, 1);
    if (st.a.includes('s')) x.fillRect(X, Y + CH / 2, w, 1);
    x.globalAlpha = 1;
  }
}

const cellsOf = (snap, opts) => { const [c0, c1] = opts.cols || [0, snap.w - 1]; return [snap.h, c1 - c0 + 1]; };

window.drawFrame = ({ snap, opts }) => {
  const f = window.frameSize(opts, ...cellsOf(snap, opts));
  size(f.W, f.H);
  frame(snap, opts, 0, 0);
  return { W: f.W, H: f.H };
};

// The plate: orange that steps up into the page in 12px pixels, as the
// site's bands do, with the frame standing on it.
window.drawHero = ({ snap, opts }) => {
  const f = window.frameSize(opts, ...cellsOf(snap, opts));
  const W = opts.canvas, P = 12, SKY = 3 * P, FOOT = 4 * P;
  const H = SKY + P + f.H + FOOT;
  size(W, H);
  const base = SKY + P;
  x.fillStyle = EMBER; x.fillRect(0, base, W, H - base);
  // Steps along the edge (x, width in pixels), and lone pixels above them.
  const steps = [[2, 9], [17, 6], [31, 12], [52, 4], [63, 10], [82, 7]];
  const lone = [[9, 2], [44, 1], [74, 2]];
  const unit = W / 90;
  for (const [s, n] of steps) x.fillRect(Math.round(s * unit), base - P, Math.round(n * unit), P);
  for (const [s, up] of lone) x.fillRect(Math.round(s * unit), base - P - up * P, P, P);
  frame(snap, opts, Math.round((W - f.W) / 2), base + P);
  return { W, H };
};

window.drawHead = ({ label, lines, mode }) => {
  const HS = 34, LH = Math.round(HS * 0.98), LABEL = 24;
  x.font = HS + 'px "Geist Pixel"';
  const W = Math.ceil(Math.max(...lines.map((l) => x.measureText(l).width))) + 4;
  const H = LABEL + LH * lines.length + 6;
  size(W, H);
  x.fillStyle = EMBER; x.fillRect(0, 4, 8, 8);
  x.font = '11px ' + PIXEL; x.fillStyle = GREY; x.textBaseline = 'middle'; x.textAlign = 'left';
  x.fillText(label, 16, 8.5);
  x.font = HS + 'px "Geist Pixel"'; x.textBaseline = 'alphabetic';
  lines.forEach((l, i) => { x.fillStyle = i === lines.length - 1 ? EMBER : mode === 'dark' ? PAPER : INK; x.fillText(l, 0, LABEL + LH * (i + 1) - 6); });
  return { W, H };
};
</script></body></html>`;

// The closing strip, in 12px pixels like the site's footer.
function strip(width) {
  const P = 12, H = 3 * P, unit = width / 90;
  const steps = [[0, 7], [12, 3], [20, 11], [38, 5], [49, 9], [64, 4], [72, 13], [88, 2]];
  const lone = [[16, 1], [45, 1], [69, 1], [86, 1]];
  const r = (X, Y, w, h) => `<rect x="${Math.round(X)}" y="${Y}" width="${Math.round(w)}" height="${h}"/>`;
  const body = [r(0, 2 * P, width, P), ...steps.map(([s, n]) => r(s * unit, P, n * unit, P)), ...lone.map(([s]) => r(s * unit, 0, P, P))];
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${H}" viewBox="0 0 ${width} ${H}" shape-rendering="crispEdges" role="img" aria-label=""><g fill="#ff6a1f">${body.join('')}</g></svg>\n`;
}

(async () => {
  const spec = JSON.parse(fs.readFileSync(path.join(__dirname, 'shots.json'), 'utf8'));
  const browser = await chromium.launch({ headless: true, executablePath: process.env.H7_CHROMIUM || undefined });
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  await page.setContent(PAGE());
  await page.evaluate(() => Promise.all(['400 14px "JetBrains Mono"', '700 14px "JetBrains Mono"', '11px "Departure Mono"', '34px "Geist Pixel"'].map((f) => document.fonts.load(f))));
  const save = async (name) => {
    const data = await page.evaluate(() => document.getElementById('c').toDataURL('image/png'));
    fs.writeFileSync(path.join(__dirname, name), Buffer.from(data.split(',')[1], 'base64'));
  };
  for (const job of spec) {
    if (job.kind === 'strip') { fs.writeFileSync(path.join(__dirname, job.out + '.svg'), strip(job.width)); console.log(job.out + '.svg'); continue; }
    if (job.kind === 'head') {
      for (const mode of ['dark', 'light']) {
        const { W, H } = await page.evaluate((j) => window.drawHead(j), { ...job, mode });
        await save(`${job.out}-${mode}.png`); console.log(`${job.out}-${mode}`, W * 2, H * 2);
      }
      continue;
    }
    const snap = parseSnap(fs.readFileSync(path.join(ROOT, 'clients', 'tui', 'snap', 'baselines', job.snap + '.snap'), 'utf8'));
    if (job.pick) { snap.cells = job.pick.flatMap(([a, b]) => snap.cells.slice(a, b + 1)); snap.h = snap.cells.length; }
    const fn = job.kind === 'hero' ? 'drawHero' : 'drawFrame';
    const { W, H } = await page.evaluate(([f, j]) => window[f](j), [fn, { snap, opts: job }]);
    await save(job.out + '.png'); console.log(job.out, W * 2, H * 2);
  }
  await browser.close();
})();
