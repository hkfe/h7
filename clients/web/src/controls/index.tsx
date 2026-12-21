// Lane W3 (controls): approval and question cards, notices, settings and
// the theme picker. The shell (../shell/App.tsx) places these; everything
// behind them lives in this folder. These are the scaffold's empty states.
//
// Hard rule: an approval card always shows the real tool input, whole
// (scrolled, never cut or replaced), drawn here from the event itself;
// no plugin piece, view or style decides what it shows.

import "./controls.css"

/** Pending approvals and questions of the open thread, above the composer. */
export function ApprovalDock() {
  return null
}

/** Notices and toasts, over the page's corner. */
export function Notices() {
  return <div class="ctl-notices" aria-live="polite" />
}

/** The sidebar's settings entry (settings and the theme picker open from it). */
export function SettingsButton() {
  return (
    <button type="button" class="ctl-settings" disabled title="Settings">
      Settings
    </button>
  )
}
