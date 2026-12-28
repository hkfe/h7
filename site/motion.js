// The app at work. Without this file, or with reduced motion, the still picture stays and the page is complete.
// Real pictures of the interface, each step only what changed (img/home/film/film.json).
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const FILM = "/img/home/film/";
const HOLD = [900, 700, 800, 260, 260, 1100, 900, 1300, 1400, 900, 1000, 1000, 280, 280, 280, 280, 900, 5000];
const FIRST = 5; // the step the still picture shows

async function play(figure) {
  const narrow = matchMedia("(max-width: 599px)"), medium = matchMedia("(max-width: 1023px)");
  const size = narrow.matches ? "narrow" : medium.matches ? "medium" : "wide";
  const { w, h, steps } = (await (await fetch(FILM + "film.json")).json())[size];
  const pictures = await Promise.all(steps.map((step) => Promise.all(step.map(async ([file, x, y]) => {
    const image = new Image();
    image.src = FILM + file;
    await image.decode();
    return [image, x, y];
  }))));
  const canvas = Object.assign(document.createElement("canvas"), { width: w, height: h });
  canvas.setAttribute("aria-hidden", "true");
  const pen = canvas.getContext("2d");
  const draw = (n) => pictures[n].forEach(([image, x, y]) => pen.drawImage(image, x, y));
  for (let n = 0; n <= FIRST; n++) draw(n);
  const still = figure.querySelector("img");
  figure.querySelector(".window").append(canvas);

  let step = FIRST, timer, seen = false, paused = false;
  const next = () => {
    if (step === steps.length - 1) {
      canvas.classList.add("dip");
      still.classList.add("dip");
      timer = setTimeout(() => { step = 0; draw(0); canvas.classList.remove("dip"); wait(); }, 350);
      return;
    }
    draw(++step);
    wait();
  };
  const wait = () => { clearTimeout(timer); if (seen && !paused) timer = setTimeout(next, HOLD[step]); };
  const button = figure.querySelector(".pause");
  button.hidden = false;
  button.addEventListener("click", () => {
    paused = !paused;
    button.textContent = paused ? "Play" : "Pause";
    button.setAttribute("aria-pressed", String(paused));
    figure.classList.toggle("paused", paused);
    canvas.classList.remove("dip");
    wait();
  });
  new IntersectionObserver(([entry]) => { seen = entry.isIntersecting; wait(); }, { threshold: 0.25 }).observe(figure);
  const stop = () => { paused = true; clearTimeout(timer); still.classList.remove("dip"); canvas.remove(); button.hidden = true; };
  narrow.addEventListener("change", stop);
  medium.addEventListener("change", stop);
  calm.addEventListener("change", stop);
}

const figure = document.querySelector(".film");
if (!calm.matches && "IntersectionObserver" in window && figure) {
  const start = () => play(figure).catch(() => {});
  if (document.readyState === "complete") start(); else addEventListener("load", start, { once: true });
}

// The mark is a block of keys: they rise one after another, go down under the pointer, and a click sends a wave.
const mark = document.querySelector(".big-mark");
if (mark && !calm.matches) {
  const DEPTH = 0.42;
  const keys = [...mark.querySelectorAll("g")].map((g) => {
    const [side, under, top] = g.children;
    const x = +top.getAttribute("x"), y = +top.getAttribute("y");
    return { side, under, top, x, y, down: 0.9, shown: -1 };
  });
  let pointer = null, frame = 0;
  let waves = [{ x: 0, y: 0, from: performance.now(), rise: true }];
  const draw = (key) => {
    const a = key.down * DEPTH, x = key.x + a, y = key.y + a, X = key.x + DEPTH, Y = key.y + DEPTH;
    key.side.setAttribute("points", `${x + 1},${y} ${X + 1},${Y} ${X + 1},${Y + 1} ${x + 1},${y + 1}`);
    key.under.setAttribute("points", `${x},${y + 1} ${x + 1},${y + 1} ${X + 1},${Y + 1} ${X},${Y + 1}`);
    key.top.setAttribute("x", x);
    key.top.setAttribute("y", y);
    key.shown = key.down;
  };
  const step = (now) => {
    frame = 0;
    waves = waves.filter((wave) => now - wave.from < 1600);
    let busy = waves.length > 0;
    for (const key of keys) {
      const away = (p) => Math.hypot(key.x + 0.5 - p.x, key.y + 0.5 - p.y);
      let goal = pointer ? Math.max(0, 1 - away(pointer) / 2.6) : 0;
      for (const wave of waves) {
        const behind = (now - wave.from) / 60 - away(wave);
        if (wave.rise ? behind < 0 : behind > 0 && behind < 2.5) goal = Math.max(goal, 0.9);
      }
      key.down += (goal - key.down) * (goal > key.down ? 0.45 : 0.16);
      if (Math.abs(goal - key.down) < 0.004) key.down = goal; else busy = true;
      if (key.down !== key.shown) draw(key);
    }
    if (busy) ask();
  };
  const ask = () => { frame ||= requestAnimationFrame(step); };
  const at = (event) => {
    const box = mark.getBoundingClientRect(), view = mark.viewBox.baseVal;
    return { x: (event.clientX - box.left) / box.width * view.width, y: (event.clientY - box.top) / box.height * view.height };
  };
  mark.addEventListener("pointermove", (event) => { if (event.pointerType === "mouse") { pointer = at(event); ask(); } });
  mark.addEventListener("pointerleave", () => { pointer = null; ask(); });
  mark.addEventListener("click", (event) => { waves.push({ ...at(event), from: performance.now() }); ask(); });
  keys.forEach(draw);
  ask();
}
