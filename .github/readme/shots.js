// Draws the README pictures from the TUI's snapshot baselines
// (clients/tui/snap/baselines/*.snap): the real frames, in the theme's real
// colours, each in the same window frame, with one font (JetBrains Mono from
// devtools/h7-snap/fonts) at one size. Headless Chromium through
// playwright-core; nothing opens on screen.
//
// To regenerate, from the repo root:
//   npm i --no-save playwright-core && npx playwright-core install chromium-headless-shell
//   node .github/readme/shots.js
//
// shots.json: [{ "snap", "out", "width"?, "rows"?: n, "cols"?: [from, to], "pick"?: [[from, to], ...] }]
// pick chooses the frame rows (0-based, inclusive) and cols the columns. width
// (in cells) and rows fix the picture's size; the crop is centred inside it.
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

const FONTS = path.join(__dirname, '..', '..', 'devtools', 'h7-snap', 'fonts');
const face = (file, weight) => `@font-face{font-family:"JetBrains Mono";font-weight:${weight};src:url(data:font/ttf;base64,${fs.readFileSync(path.join(FONTS, file)).toString('base64')})}`;
const PAGE = () => `<!doctype html><html><head><style>${face('JetBrainsMono-Regular.ttf', 400)}${face('JetBrainsMono-Bold.ttf', 700)}</style></head><body style="margin:0;background:transparent">
<canvas id="c"></canvas>
<script>
window.draw = (job) => {
  const { snap, opts } = job;
  const DPR = 2;
  const FS = 14, FONT = '"JetBrains Mono", monospace';
  const c = document.getElementById('c');
  const x = c.getContext('2d');
  x.font = FS + 'px ' + FONT;
  const CW = x.measureText('M').width;
  const CH = Math.round(FS * 1.42);
  const r0 = 0, r1 = snap.h - 1;
  const [c0, c1] = opts.cols || [0, snap.w - 1];
  const rows = r1 - r0 + 1, cols = c1 - c0 + 1;
  const PAD = 20, BAR = 30;
  const gridW = cols * CW, gridH = rows * CH;
  const innerW = (opts.width || cols) * CW, innerH = (opts.rows || rows) * CH;
  const W = Math.ceil(innerW + PAD * 2);
  const offX = Math.round((innerW - gridW) / 2), offY = Math.round((innerH - gridH) / 2);
  const H = Math.ceil(BAR + innerH + PAD * 2);
  c.width = W * DPR; c.height = H * DPR; c.style.width = W + 'px'; c.style.height = H + 'px';
  x.scale(DPR, DPR);
  const BG = '#0d0d0d';
  // window
  const rr = (X, Y, w, h, r) => { x.beginPath(); x.moveTo(X + r, Y); x.arcTo(X + w, Y, X + w, Y + h, r); x.arcTo(X + w, Y + h, X, Y + h, r); x.arcTo(X, Y + h, X, Y, r); x.arcTo(X, Y, X + w, Y, r); x.closePath(); };
  rr(0.5, 0.5, W - 1, H - 1, 10); x.fillStyle = BG; x.fill(); x.strokeStyle = '#3d3d3d'; x.lineWidth = 1; x.stroke();
  x.beginPath(); x.moveTo(1, BAR - 0.5); x.lineTo(W - 1, BAR - 0.5); x.strokeStyle = '#262626'; x.stroke();
  x.font = '600 12px "JetBrains Mono", monospace'; x.fillStyle = '#7a7a7a'; x.textAlign = 'center'; x.textBaseline = 'middle';
  x.fillText('h7', W / 2, BAR / 2 + 0.5);
  x.textAlign = 'left';
  x.save();
  x.translate(PAD + offX, BAR + PAD + offY);
  const pal = snap.palette;
  const fgOf = (p) => { const s = pal[p]; let fg = s.fg, bg = s.bg || BG; if (s.a.includes('r')) [fg, bg] = [bg, fg]; return { fg, bg: s.a.includes('r') || s.bg ? bg : null, a: s.a }; };
  // backgrounds
  for (let r = 0; r < rows; r++) for (let k = 0; k < cols; k++) {
    const cell = snap.cells[r0 + r][c0 + k]; if (!cell) continue;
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
    const cell = snap.cells[r0 + r][c0 + k]; if (!cell || cell.cont || cell.ch === ' ' || cell.ch === '') continue;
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
  x.restore();
  return { W, H };
};
</script></body></html>`;

(async () => {
  const root = path.join(__dirname, '..', '..');
  const spec = JSON.parse(fs.readFileSync(path.join(__dirname, 'shots.json'), 'utf8'));
  const browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ deviceScaleFactor: 1 });
  await page.setContent(PAGE());
  await page.evaluate(() => Promise.all([document.fonts.load('400 14px "JetBrains Mono"'), document.fonts.load('700 14px "JetBrains Mono"')]));
  for (const job of spec) {
    const snap = parseSnap(fs.readFileSync(path.join(root, 'clients', 'tui', 'snap', 'baselines', job.snap + '.snap'), 'utf8'));
    if (job.pick) { snap.cells = job.pick.flatMap(([a, b]) => snap.cells.slice(a, b + 1)); snap.h = snap.cells.length; }
    const { W, H } = await page.evaluate((j) => window.draw(j), { snap, opts: job });
    const data = await page.evaluate(() => document.getElementById('c').toDataURL('image/png'));
    fs.writeFileSync(path.join(__dirname, job.out + '.png'), Buffer.from(data.split(',')[1], 'base64'));
    console.log(job.out, W * 2, H * 2);
  }
  await browser.close();
})();
