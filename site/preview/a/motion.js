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
