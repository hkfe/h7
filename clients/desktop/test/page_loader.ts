// Lets a test draw the page's components: bun makes React's calls of their
// JSX, so they are compiled as in vite.config.ts, but for the small page of
// ./page.ts in place of a browser's.

import { join } from "node:path"

import solid from "vite-plugin-solid"

const browser = join(import.meta.dir, "../node_modules/solid-js/dist/solid.js")
const renderer = join(import.meta.dir, "page_renderer.ts")
type Compile = (this: object, source: string, id: string) => Promise<{ code: string }>
const compile = solid({ hot: false, dev: false, solid: { generate: "universal", moduleName: renderer } }).transform as unknown as Compile

Bun.plugin({
  name: "solid",
  setup(build) {
    // Outside of a browser solid-js is the one for servers, which draws once and follows no signal.
    build.onLoad({ filter: /[\\/]solid-js[\\/]dist[\\/]server\.js$/ }, () => ({ contents: `export * from ${JSON.stringify(browser)}`, loader: "js" }))
    // Its `Dynamic` makes a browser's elements.
    build.onLoad({ filter: /[\\/]solid-js[\\/]web[\\/]dist[\\/]server\.js$/ }, () => ({ contents: `export { Dynamic } from ${JSON.stringify(renderer)}`, loader: "js" }))
    build.onLoad({ filter: /[\\/]src[\\/]ui[\\/][^\\/]+\.tsx$/ }, async ({ path }) => ({
      contents: (await compile.call({}, await Bun.file(path).text(), path)).code,
      loader: "ts",
    }))
  },
})
