// H7 site: the changelog page. It reads fine without this file: older releases fold their
// changes away, and this only opens the fold when a link points inside it.

function reveal() {
  const id = decodeURIComponent(location.hash.slice(1))
  const target = id && document.getElementById(id)
  if (!target) return
  const fold = target.closest("details")
  if (fold && !fold.open) {
    fold.open = true
    target.scrollIntoView()
  }
}
addEventListener("hashchange", reveal)
reveal()
