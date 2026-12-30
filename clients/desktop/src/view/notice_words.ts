// What a notice of the server says in plain words, where its own are for
// who wrote the plugin: codes, addresses and commands. Its own words stay
// under the line, to open.

/** The line that stands for a notice's text; none where the text is plain as it is. */
export function plainNotice(text: string): string | undefined {
  if (text.includes("[h7/actor_undelivered]")) return "Some messages were lost when a part of H7 stopped"
  if (!text.includes("[h7/plugin_error]")) return undefined
  // After the plugin's address, in the copy that has it.
  const name = /(?:^|\s)([a-z0-9][a-z0-9_-]*) stopped: /.exec(text)?.[1]
  if (name === undefined) return undefined
  const stopped = `The ${name} plugin stopped`
  if (text.includes("it stays stopped")) return `${stopped}. To start it again, write /plugin reload ${name}`
  if (text.includes("it may restart")) return `${stopped}, and may restart by itself`
  return `${stopped} and will restart by itself`
}
