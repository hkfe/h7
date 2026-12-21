// `h7 web --open`: the link in the default browser. Only when asked:
// without --open nothing is opened.

import { spawn } from "node:child_process"

/** The program that opens `url` in the default browser, and its arguments. */
export function opener(url: string, platform: NodeJS.Platform = process.platform): [string, string[]] {
  // ShellExecute through url.dll: no console window, and the #fragment (the token) is kept.
  if (platform === "win32") return ["rundll32.exe", ["url.dll,FileProtocolHandler", url]]
  if (platform === "darwin") return ["open", [url]]
  return ["xdg-open", [url]]
}

/** Opens `url`, hidden and detached; says why when it cannot. */
export function openBrowser(url: string, say: (line: string) => void = () => undefined) {
  const [program, args] = opener(url)
  try {
    const child = spawn(program, args, { detached: true, stdio: "ignore", windowsHide: true })
    child.on("error", (error) => say(`h7 web: could not open a browser (${error.message}); open the link yourself`))
    child.unref()
  } catch (error) {
    say(`h7 web: could not open a browser (${(error as Error).message}); open the link yourself`)
  }
}
