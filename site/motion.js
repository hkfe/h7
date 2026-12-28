// Movement on the homepage. Without this file, or with reduced motion, the page is complete and still.
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const moves = !calm.matches && "IntersectionObserver" in window;

// The app at work: real pictures of its interface, each step only what changed (img/home/film/film.json).
const FILM = "/img/home/film/";
const HOLD = [900, 700, 800, 260, 260, 1100, 900, 1300, 1400, 900, 1000, 1000, 280, 280, 280, 280, 900, 5000];
const FIRST = 5; // the step the still picture shows

async function play(figure) {
  const size = matchMedia("(max-width: 599px)").matches ? "narrow" : matchMedia("(max-width: 1023px)").matches ? "medium" : "wide";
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
      // Back to the start, through a short dip so that it does not jump.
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
    canvas.classList.remove("dip");
    wait();
  });
  new IntersectionObserver(([entry]) => { seen = entry.isIntersecting; wait(); }, { threshold: 0.25 }).observe(figure);
  // Another size of window has another film: show the still picture, which fits.
  matchMedia("(max-width: 599px)").addEventListener("change", stop);
  matchMedia("(max-width: 1023px)").addEventListener("change", stop);
  calm.addEventListener("change", stop);
  function stop() { paused = true; clearTimeout(timer); still.classList.remove("dip"); canvas.remove(); button.hidden = true; }
}
const figure = document.querySelector(".film");
if (moves && figure) {
  const start = () => play(figure).catch(() => {}); // the still picture stays
  if (document.readyState === "complete") start(); else addEventListener("load", start, { once: true });
}

// Parts come in as they are reached.
if (moves) {
  const parts = document.querySelectorAll(".line p, .install h2, .facts, .get");
  const reached = new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) if (isIntersecting) { target.classList.remove("wait"); reached.unobserve(target); }
  }, { rootMargin: "0px 0px -12% 0px" });
  for (const part of parts) {
    if (part.getBoundingClientRect().top < innerHeight) continue;
    part.classList.add("rise", "wait");
    reached.observe(part);
  }
}

// The second half of each large line fills with colour as the page moves on.
const lines = moves ? [...document.querySelectorAll(".line h2 span")] : [];
if (lines.length) {
  let asked = false;
  const fill = () => {
    asked = false;
    for (const line of lines) {
      const part = Math.min(1, Math.max(0, (innerHeight * 0.92 - line.getBoundingClientRect().top) / (innerHeight * 0.45)));
      line.style.setProperty("--fill", `${(part * 100).toFixed(1)}%`);
    }
  };
  const ask = () => { if (!asked) { asked = true; requestAnimationFrame(fill); } };
  for (const line of lines) line.classList.add("fills");
  addEventListener("scroll", ask, { passive: true });
  addEventListener("resize", ask);
  fill();
}
