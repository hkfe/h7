// `h7`: the terminal UI. For now it only shows its header line; it will
// attach to h7-server.

import { createCliRenderer } from "@opentui/core"
import { render, useKeyboard, useRenderer } from "@opentui/solid"

const VERSION = "0.1.0"

export function Header(props: { folder: string }) {
  return (
    <text>
      <span style={{ dim: true }}>{">_ "}</span>
      <span style={{ bold: true }}>h7</span>
      <span style={{ dim: true }}>{` v${VERSION} · ${props.folder}`}</span>
    </text>
  )
}

function App() {
  const renderer = useRenderer()
  useKeyboard((key) => {
    if (key.ctrl && key.name === "c") renderer.destroy()
  })
  return <Header folder={process.cwd()} />
}

if (import.meta.main) {
  const renderer = await createCliRenderer({
    screenMode: "split-footer",
    footerHeight: 1,
    externalOutputMode: "capture-stdout",
    exitOnCtrlC: false,
    clearOnShutdown: false,
  })
  await render(() => <App />, renderer)
}
