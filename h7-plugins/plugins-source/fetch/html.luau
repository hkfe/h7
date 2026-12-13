-- HTML to readable text: headings, paragraphs, lists, code blocks, tables and links survive as
-- light Markdown; scripts, styles, navigation and markup go. On an H7 with `h7.text` (GAP-12) the
-- conversion is native; otherwise one pass over the tags here, without a DOM.

local M = {}

local ENTITIES = {
    amp = "&", lt = "<", gt = ">", quot = "\"", apos = "'", nbsp = " ", ensp = " ", emsp = " ",
    thinsp = " ", ndash = "–", mdash = "—", hellip = "…", lsquo = "‘", rsquo = "’", ldquo = "“",
    rdquo = "”", laquo = "«", raquo = "»", bull = "•", middot = "·", copy = "©", reg = "®",
    trade = "™", deg = "°", times = "×", divide = "÷", plusmn = "±", larr = "←", rarr = "→",
    uarr = "↑", darr = "↓", harr = "↔", rArr = "⇒", lArr = "⇐", le = "≤", ge = "≥", ne = "≠",
    para = "¶", sect = "§", euro = "€", pound = "£", yen = "¥", cent = "¢", shy = "", zwj = "",
    zwnj = "", lrm = "", rlm = "", Tab = " ", NewLine = "\n", colon = ":", lpar = "(", rpar = ")",
    lsqb = "[", rsqb = "]", lcub = "{", rcub = "}", vert = "|", grave = "`", ast = "*",
    num = "#", dollar = "$", percent = "%", excl = "!", quest = "?", equals = "=", plus = "+",
    period = ".", comma = ",", semi = ";", sol = "/", bsol = "\\", lowbar = "_", Hat = "^",
}

local function codepoint(n: number): string
    if n == 0 or n > 0x10FFFF or (n >= 0xD800 and n <= 0xDFFF) then
        return "\u{FFFD}"
    end
    return utf8.char(n)
end

-- `&amp;`, `&#38;` and `&#x26;` to their characters; unknown names stay as written.
function M.decode(s: string): string
    if not string.find(s, "&", 1, true) then
        return s
    end
    return (string.gsub(s, "&(#?[%w]+);", function(e)
        if string.sub(e, 1, 1) == "#" then
            local hex = string.match(e, "^#[xX](%x+)$")
            local n = if hex then tonumber(hex, 16) else tonumber(string.sub(e, 2))
            if n then
                return codepoint(n)
            end
            return nil
        end
        return ENTITIES[e]
    end))
end

-- Elements dropped with everything inside them.
local DROP = {
    script = true, style = true, noscript = true, template = true, svg = true, math = true,
    iframe = true, object = true, canvas = true, select = true, button = true, nav = true,
    footer = true, head = true, dialog = true,
}
-- Of those, the ones whose content is raw text (no tags inside to count).
local RAW = { script = true, style = true, noscript = true, template = true }

-- Elements that start and end a block: a line break before and after.
local BLOCK = {
    p = 2, div = 1, section = 2, article = 2, main = 2, header = 1, aside = 2, blockquote = 2,
    figure = 2, figcaption = 1, table = 2, ul = 2, ol = 2, dl = 2, dt = 1, dd = 1, tr = 1,
    form = 2, fieldset = 2, details = 2, summary = 1, address = 2, caption = 1, center = 2,
}
local VOID = {
    br = true, hr = true, img = true, input = true, meta = true, link = true, wbr = true,
    area = true, base = true, col = true, embed = true, source = true, track = true,
}
local LANGS = {
    rust = true, python = true, py = true, javascript = true, js = true, typescript = true,
    ts = true, go = true, bash = true, sh = true, shell = true, console = true, json = true,
    toml = true, yaml = true, yml = true, c = true, cpp = true, java = true, kotlin = true,
    swift = true, ruby = true, php = true, html = true, css = true, sql = true, lua = true,
    luau = true, powershell = true, diff = true, xml = true, csharp = true, cs = true,
}

-- Links longer than this keep their text and lose the URL.
local MAX_URL = 200

local function attribute(attrs: string, name: string): string?
    local value = string.match(attrs, "%f[%w-]" .. name .. "%s*=%s*\"([^\"]*)\"")
        or string.match(attrs, "%f[%w-]" .. name .. "%s*=%s*'([^']*)'")
        or string.match(attrs, "%f[%w-]" .. name .. "%s*=%s*([^%s\"'>]+)")
    if value then
        return M.decode(value)
    end
    return nil
end

local function language(attrs: string): string?
    local class = attribute(attrs, "class")
    if class == nil then
        return nil
    end
    local named = string.match(class, "language%-([%w+#-]+)") or string.match(class, "lang%-([%w+#-]+)")
    if named then
        return string.lower(named)
    end
    for word in string.gmatch(class, "[%w+#-]+") do
        if LANGS[string.lower(word)] then
            return string.lower(word)
        end
    end
    return nil
end

-- `href` made absolute against `base`; nil for anchors, scripts and mail links.
function M.resolve(href: string, base: string?): string?
    href = string.gsub(href, "^%s+", "")
    href = string.gsub(href, "%s+$", "")
    if href == "" or string.sub(href, 1, 1) == "#" then
        return nil
    end
    local scheme = string.match(href, "^(%a[%w+.-]*):")
    if scheme then
        scheme = string.lower(scheme)
        return if scheme == "http" or scheme == "https" then href else nil
    end
    if base == nil then
        return nil
    end
    local origin, path = string.match(base, "^(%a[%w+.-]*://[^/?#]+)([^?#]*)")
    if origin == nil then
        return nil
    end
    -- The query and fragment are not path: they ride along unchanged.
    local suffix = string.match(href, "[?#].*$") or ""
    href = string.sub(href, 1, #href - #suffix)
    if string.sub(href, 1, 2) == "//" then
        return (string.match(base, "^(%a[%w+.-]*:)") or "https:") .. href .. suffix
    end
    if href == "" then
        return origin .. (if path == "" then "/" else path) .. suffix
    end
    if string.sub(href, 1, 1) == "/" then
        return origin .. href .. suffix
    end
    local dir = string.match(path, "^(.*/)") or "/"
    local parts = {}
    for part in string.gmatch(dir .. href, "[^/]+") do
        table.insert(parts, part)
    end
    local out = {}
    for i, part in parts do
        if part == ".." then
            if #out > 0 then
                table.remove(out)
            end
        elseif part ~= "." then
            table.insert(out, part)
        end
    end
    local last = parts[#parts]
    local directory = string.sub(href, -1) == "/" or last == "." or last == ".."
    local tail = if directory and #out > 0 then "/" else ""
    return origin .. "/" .. table.concat(out, "/") .. tail .. suffix
end

-- The end of the tag that starts at `lt` (the index of its `>`), quotes respected; nil when the
-- tag never closes.
local function tag_end(html: string, lt: number): number?
    local i = lt + 1
    local quote: string? = nil
    while true do
        if quote then
            local close = string.find(html, quote, i, true)
            if close == nil then
                return nil
            end
            i = close + 1
            quote = nil
        else
            local at = string.find(html, "[\"'>]", i)
            if at == nil then
                return nil
            end
            local c = string.sub(html, at, at)
            if c == ">" then
                return at
            end
            quote = c
            i = at + 1
        end
    end
end

-- The part of the page that holds its content: <main>, else <article>, else <body>, else all.
local function content(html: string, lower: string): (string, string)
    for _, name in { "main", "article", "body" } do
        local open = string.find(lower, "<" .. name .. "[%s>]")
        if open then
            local close = nil
            local from = open
            while true do
                local at = string.find(lower, "</" .. name .. "%s*>", from)
                if at == nil then
                    break
                end
                close = at
                from = at + 1
            end
            local stop = if close then close - 1 else #html
            return string.sub(html, open, stop), string.sub(lower, open, stop)
        end
    end
    return html, lower
end

export type Page = { title: string?, text: string }

-- `html` as readable text. `base` (the page's URL) makes links absolute; `links = false` drops
-- them and keeps their text.
-- The page's <title>, decoded, spaces collapsed; nil when it has none.
local function title_of(html: string, lower_all: string): string?
    local s, e = string.find(lower_all, "<title[^>]*>")
    if not (s and e) then
        return nil
    end
    local close = string.find(lower_all, "</title", e, true)
    if not close then
        return nil
    end
    local title_text = M.decode(string.sub(html, e + 1, close - 1))
    title_text = string.gsub(title_text, "%s+", " ")
    title_text = string.gsub(title_text, "^ ", "")
    title_text = string.gsub(title_text, " $", "")
    return if title_text == "" then nil else title_text
end

-- H7's native converter (`h7.text`, GAP-12) on the content part, then links made absolute.
local function native_to_text(html: string, lower_all: string, base: string?, keep_links: boolean): Page
    local body = content(html, lower_all)
    local text = h7.text.html_to_text(body, { links = keep_links }).text
    if keep_links then
        text = string.gsub(text, "%[([^%]\n]*)%]%(([^%)%s]*)%)", function(label, href)
            local url = M.resolve(href, base)
            if url == nil then
                return label
            end
            return "[" .. label .. "](" .. url .. ")"
        end)
    end
    return { title = title_of(html, lower_all), text = text }
end

local NATIVE = h7.has("text")

function M.to_text(html: string, opts: { base: string?, links: boolean? }?): Page
    local base = if opts then opts.base else nil
    local keep_links = not (opts and opts.links == false)
    local lower_all = string.lower(html)
    if NATIVE then
        return native_to_text(html, lower_all, base, keep_links)
    end
    local title_text = title_of(html, lower_all)
    local body, lower = content(html, lower_all)

    local out = {}
    local newlines = 2 -- how many line breaks the output ends with; 2 at the start: no leading gap
    local pre = 0
    local drop: string? = nil
    local drop_depth = 0
    local lists = {} -- { ordered: boolean, n: number }
    local links = {} -- { href: string?, at: number }
    local cells = {} -- per open row: cells seen
    local fence_lang: string? = nil
    local fence_open = false

    local function emit(s: string)
        if s == "" then
            return
        end
        table.insert(out, s)
        local trailing = string.match(s, "\n*$") or ""
        if #trailing == #s then
            newlines += #trailing
        else
            newlines = #trailing
        end
    end
    local function breaks(n: number)
        if newlines < n then
            emit(string.rep("\n", n - newlines))
        end
    end
    local function text(raw: string)
        if pre > 0 then
            emit(M.decode(raw))
            return
        end
        local s = string.gsub(raw, "[ \t\r\n\f]+", " ")
        s = M.decode(s)
        s = string.gsub(s, "\u{00A0}", " ")
        if newlines > 0 then
            s = string.gsub(s, "^ +", "")
        elseif string.sub(s, 1, 1) == " " and #out > 0 and string.sub(out[#out], -1) == " " then
            s = string.sub(s, 2)
        end
        emit(s)
    end

    local function open_tag(name: string, attrs: string)
        local level = string.match(name, "^h([1-6])$")
        if level then
            breaks(2)
            emit(string.rep("#", tonumber(level) :: number) .. " ")
            return
        end
        if name == "pre" then
            breaks(2)
            fence_lang = language(attrs)
            fence_open = false
            pre += 1
            return
        end
        if name == "code" then
            if pre > 0 then
                if not fence_open and fence_lang == nil then
                    fence_lang = language(attrs)
                end
            else
                emit("`")
            end
            return
        end
        if name == "a" then
            -- Links inside code stay plain code; very long URLs (tracking, prefilled forms) go.
            local href = if keep_links and pre == 0 then attribute(attrs, "href") else nil
            local url = if href then M.resolve(href, base) else nil
            if url and #url > MAX_URL then
                url = nil
            end
            table.insert(links, { href = url, at = #out + 1 })
            return
        end
        if pre > 0 and not fence_open then
            -- A tag inside <pre> before any text: the fence still waits for its language.
            return
        end
        if name == "br" then
            emit("\n")
            newlines = math.max(newlines, 1)
            return
        end
        if name == "hr" then
            breaks(2)
            emit("---")
            breaks(2)
            return
        end
        if name == "li" then
            breaks(1)
            local list = lists[#lists]
            local indent = string.rep("  ", math.max(#lists - 1, 0))
            if list and list.ordered then
                list.n += 1
                emit(indent .. tostring(list.n) .. ". ")
            else
                emit(indent .. "- ")
            end
            return
        end
        if name == "ul" or name == "ol" then
            if #lists == 0 then
                breaks(2)
            else
                breaks(1)
            end
            local start = tonumber(attribute(attrs, "start") or "") or 1
            table.insert(lists, { ordered = name == "ol", n = start - 1 })
            return
        end
        if name == "tr" then
            breaks(1)
            table.insert(cells, 0)
            return
        end
        if name == "td" or name == "th" then
            local n = cells[#cells]
            if n then
                if n > 0 then
                    emit(" | ")
                end
                cells[#cells] = n + 1
            end
            return
        end
        if name == "img" then
            local alt = attribute(attrs, "alt")
            if alt and string.find(alt, "%S") then
                text("[" .. alt .. "]")
            end
            return
        end
        if name == "dd" then
            breaks(1)
            emit("  ")
            return
        end
        local block = BLOCK[name]
        if block then
            breaks(block)
        end
    end

    local function close_tag(name: string)
        if string.match(name, "^h[1-6]$") then
            breaks(2)
            return
        end
        if name == "pre" then
            if pre > 0 then
                pre -= 1
                if fence_open then
                    breaks(1)
                    emit("```")
                end
                fence_open = false
                fence_lang = nil
                breaks(2)
            end
            return
        end
        if name == "code" then
            if pre == 0 then
                emit("`")
            end
            return
        end
        if name == "ul" or name == "ol" then
            table.remove(lists)
            breaks(if #lists == 0 then 2 else 1)
            return
        end
        if name == "tr" then
            table.remove(cells)
            breaks(1)
            return
        end
        if name == "a" then
            local link = table.remove(links)
            if link and link.href then
                local inner = table.concat(out, "", link.at)
                if string.find(inner, "%S") and not string.find(inner, "\n") and inner ~= link.href then
                    for i = #out, link.at, -1 do
                        out[i] = nil
                    end
                    emit("[" .. inner .. "](" .. link.href .. ")")
                end
            end
            return
        end
        local block = BLOCK[name]
        if block then
            breaks(block)
        end
    end

    local i = 1
    local n = #body
    while i <= n do
        local lt = string.find(body, "<", i, true)
        if lt == nil then
            if drop == nil then
                if pre > 0 and not fence_open then
                    emit("```" .. (fence_lang or "") .. "\n")
                    fence_open = true
                end
                text(string.sub(body, i))
            end
            break
        end
        if lt > i and drop == nil then
            local chunk = string.sub(body, i, lt - 1)
            if pre > 0 and not fence_open then
                -- Leading whitespace of a <pre> is layout, not code.
                chunk = string.gsub(chunk, "^\r?\n", "")
                if chunk ~= "" then
                    emit("```" .. (fence_lang or "") .. "\n")
                    fence_open = true
                end
            end
            text(chunk)
        end
        if string.sub(body, lt, lt + 3) == "<!--" then
            local close = string.find(body, "-->", lt + 4, true)
            i = if close then close + 3 else n + 1
            continue
        end
        local second = string.sub(body, lt + 1, lt + 1)
        if second == "!" or second == "?" then
            local close = string.find(body, ">", lt + 2, true)
            i = if close then close + 1 else n + 1
            continue
        end
        local closing, name = string.match(lower, "^<(/?)([%a][%w:-]*)", lt)
        if name == nil then
            -- A lone `<` is text.
            if drop == nil then
                if pre > 0 and not fence_open then
                    emit("```" .. (fence_lang or "") .. "\n")
                    fence_open = true
                end
                text("<")
            end
            i = lt + 1
            continue
        end
        local gt = tag_end(body, lt)
        if gt == nil then
            break
        end
        local attrs = string.sub(body, lt + 1 + #closing + #name, gt - 1)
        i = gt + 1
        if drop then
            if name == drop then
                if closing == "/" then
                    drop_depth -= 1
                    if drop_depth == 0 then
                        drop = nil
                    end
                elseif string.sub(attrs, -1) ~= "/" then
                    drop_depth += 1
                end
            end
            continue
        end
        if closing == "" and DROP[name] then
            if RAW[name] then
                local close = string.find(lower, "</" .. name .. "%s*>", i)
                if close then
                    local after = string.find(lower, ">", close, true)
                    i = (after or n) + 1
                else
                    i = n + 1
                end
            elseif string.sub(attrs, -1) ~= "/" then
                drop = name
                drop_depth = 1
            end
            continue
        end
        if closing == "/" then
            close_tag(name)
        else
            open_tag(name, attrs)
            if string.sub(attrs, -1) == "/" and not VOID[name] then
                close_tag(name)
            end
        end
    end
    if pre > 0 and fence_open then
        breaks(1)
        emit("```")
    end

    local result = table.concat(out)
    result = string.gsub(result, "[ \t]+\n", "\n")
    result = string.gsub(result, "\n\n\n+", "\n\n")
    result = string.gsub(result, "^%s+", "")
    result = string.gsub(result, "%s+$", "")
    return { title = title_text, text = result }
end

return M
