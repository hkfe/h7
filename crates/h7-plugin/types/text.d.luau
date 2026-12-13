-- Luau definitions of h7.text (GAP-12). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
-- `width`: wrap lines at this many columns (20 to 10000; default: no wrapping). `links = false`:
-- links keep their text only (default: `[text](url)`, as written in the page).
export type HtmlToTextOptions = { width: number?, links: boolean? }
export type HtmlText = { text: string, title: string? }
--- members
text.html_to_text: (html: string, opts: HtmlToTextOptions?) -> HtmlText
