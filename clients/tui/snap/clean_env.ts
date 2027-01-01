// Imported first by the snapshot runners (snap/run.ts, scripts/render-readme-images.tsx),
// before the TUI's modules: a frame never shows the environment it was
// drawn in. chrome.ts reads H7_DEV when it loads, so a run from an
// `h7 dev` shell would put the dev badge in every frame.

/** What the TUI reads from its environment that would change a frame. */
export const DEV_ENV = ["H7_DEV", "H7_DEV_LABEL"]

/** `env` without `DEV_ENV`, in place. */
export function forgetDev(env: Record<string, string | undefined>): void {
  for (const key of DEV_ENV) delete env[key]
}

forgetDev(process.env)
