// What a thread keeps of the shell that opened it: the toolchain
// variables, sent with `session.open`. The server allows the same names
// (`h7_core::env::ALLOW` in server/h7-core/src/env.rs) and drops the rest,
// so nothing else of the shell, its secrets included, leaves this window.

/** The variables sent: PATH and what picks a toolchain. Keep in step with `h7_core::env::ALLOW`. */
export const ALLOW = [
  "PATH",
  "VIRTUAL_ENV",
  "CONDA_PREFIX",
  "CONDA_DEFAULT_ENV",
  "PYENV_VERSION",
  "NVM_BIN",
  "NVM_DIR",
  "VOLTA_HOME",
  "FNM_MULTISHELL_PATH",
  "GOPATH",
  "GOROOT",
  "CARGO_HOME",
  "RUSTUP_HOME",
  "RUSTUP_TOOLCHAIN",
  "JAVA_HOME",
  "H7_ENV_ALLOW",
]

/** This shell's variables a thread keeps: those on `ALLOW`, and those its `H7_ENV_ALLOW` names (comma-separated). Names match without case (Windows has `Path`). */
export function shellEnv(env: NodeJS.ProcessEnv = process.env): Record<string, string> {
  const allowName = Object.keys(env).find((k) => k.toUpperCase() === "H7_ENV_ALLOW")
  const extra = (allowName ? (env[allowName] ?? "") : "")
    .split(",")
    .map((n) => n.trim().toUpperCase())
    .filter((n) => n !== "")
  const out: Record<string, string> = {}
  for (const [name, value] of Object.entries(env)) {
    if (value === undefined) continue
    const upper = name.toUpperCase()
    if (ALLOW.includes(upper) || extra.includes(upper)) out[name] = value
  }
  return out
}
