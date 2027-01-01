// "<N> tokens processed using H7". The page already carries the number; this keeps it true.
// GET /api/tokens -> { total, updated_at }. Until the endpoint answers, BASELINE (1,284,553,902) is shown.
// The figure is set, not animated: nothing on the page moves by itself. Each digit sits on its own key.
const BASELINE = 1284553902
const box = document.querySelector("[data-tokens]"), num = document.querySelector("[data-tokens-n]")
if (box && num) {
  const fmt = new Intl.NumberFormat("en-GB")
  const show = (total) => {
    if (!Number.isFinite(total) || total <= 0) return
    const text = fmt.format(total)
    box.hidden = false
    num.setAttribute("aria-label", text)
    num.replaceChildren(...[...text].map((c) => Object.assign(document.createElement(c === "," ? "s" : "i"), { textContent: c })))
  }
  const load = async () => {
    try {
      const r = await fetch("/api/tokens", { headers: { accept: "application/json" } })
      if (!r.ok) throw 0
      show(Number((await r.json()).total))
      return true
    } catch {
      show(BASELINE)
      return false
    }
  }
  load().then((live) => { if (live) setInterval(load, 30000) })
}
