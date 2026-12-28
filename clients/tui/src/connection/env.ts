// What a thread keeps of the shell that opened it: the toolchain
// variables, sent with `session.open`. The server allows the same names
// (`h7_core::env::ALLOW` in server/h7-core/src/env.rs, whose tests check
// this list) and drops the rest, so nothing else of the shell, its secrets
// included, leaves this window.

/** The variables sent: PATH and what picks a toolchain. Keep in step with `h7_core::env::ALLOW`. */
export const ALLOW = [
  "PATH",
  "VIRTUAL_ENV",
  "VIRTUAL_ENV_PROMPT",
  "PYTHONHOME",
  "CONDA_PREFIX",
  "CONDA_DEFAULT_ENV",
  "CONDA_SHLVL",
  "CONDA_EXE",
  "CONDA_PYTHON_EXE",
  "CONDA_PROMPT_MODIFIER",
  "PYENV_VERSION",
  "PYENV_ROOT",
  "PYENV_VIRTUAL_ENV",
  "NVM_BIN",
  "NVM_DIR",
  "NVM_INC",
  "NVM_HOME",
  "NVM_SYMLINK",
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

/** `name` with only its ASCII letters upper-cased, as the server compares names (`eq_ignore_ascii_case`). */
const asciiUpper = (name: string) => name.replace(/[a-z]+/g, (s) => s.toUpperCase())

/** This shell's variables a thread keeps: those on `ALLOW`, and those its `H7_ENV_ALLOW` names (comma-separated). Names match without ASCII case on Windows only (it has `Path`), as the server's do. */
export function shellEnv(env: NodeJS.ProcessEnv = process.env, windows = process.platform === "win32"): Record<string, string> {
  const same = (a: string, b: string) => (windows ? asciiUpper(a) === asciiUpper(b) : a === b)
  const allowName = Object.keys(env).find((k) => same(k, "H7_ENV_ALLOW"))
  const extra = (allowName ? (env[allowName] ?? "") : "")
    .split(",")
    .map((n) => n.trim())
    .filter((n) => n !== "")
  const out: Record<string, string> = {}
  for (const [name, value] of Object.entries(env)) {
    if (value === undefined) continue
    if (ALLOW.some((a) => same(a, name)) || extra.some((e) => same(e, name))) out[name] = value
  }
  return out
}
