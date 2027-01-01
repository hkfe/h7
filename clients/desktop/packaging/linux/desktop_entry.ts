// Reads a .desktop file: how the menu shows H7 and starts it.

/** The keys of its `[Desktop Entry]`, which must come first. */
export function readEntry(text: string): Record<string, string> {
  const lines = text.split("\n").filter((line) => line.trim() !== "" && !line.startsWith("#"))
  if (lines[0] !== "[Desktop Entry]") throw new Error(`a desktop file starts with [Desktop Entry], not ${lines[0]}`)
  const keys: Record<string, string> = {}
  for (const line of lines.slice(1)) {
    if (line.startsWith("[")) break
    const at = line.indexOf("=")
    if (at < 1) throw new Error(`not a line of a desktop file: ${line}`)
    const key = line.slice(0, at).trim()
    if (key in keys) throw new Error(`the desktop file has ${key} twice`)
    keys[key] = line.slice(at + 1).trim()
  }
  return keys
}

/** What is wrong with H7's. The name of the program is also the icon's, and
 * what a window tells the desktop it belongs to. */
export function entryProblems(text: string): string[] {
  const entry = readEntry(text)
  const wanted: Record<string, string> = {
    Type: "Application",
    Name: "H7",
    Exec: "h7-desktop",
    Icon: "h7-desktop",
    StartupWMClass: "h7-desktop",
    Terminal: "false",
    Categories: "Development;",
  }
  const problems = Object.entries(wanted)
    .filter(([key, value]) => entry[key] !== value)
    .map(([key, value]) => `desktop file: ${key} is ${entry[key] ?? "missing"}, not ${value}`)
  if (!entry.Comment) problems.push("desktop file: Comment is missing")
  if (text.includes("{{")) problems.push("desktop file: tauri left a {{placeholder}} in it")
  return problems
}
