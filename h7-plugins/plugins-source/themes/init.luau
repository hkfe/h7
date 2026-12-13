-- themes: installs a pack of theme files into <h7 home>/themes and adds /theme, a picker that
-- previews a theme on your window at once and keeps it (h7.ui.theme.set) only if you say so.

local PICK_ID = "theme"
local CONFIRM_ID = "theme-confirm"
local SUBCOMMANDS = { "list", "reset" }

local function join(dir: string, name: string): string
    if string.match(dir, "[/\\]$") then
        return dir .. name
    end
    return dir .. "/" .. name
end

local PACK_DIR = join(h7.plugin.dir, "themes")
local THEMES_DIR = join(h7.home, "themes")
local DATA_DIR = join(join(h7.home, "plugin-data"), h7.plugin.name)

local function try_read(path: string): string?
    local ok, text = pcall(h7.fs.read, path)
    if ok and type(text) == "string" then
        return text
    end
    return nil
end

local function try_exists(path: string): boolean
    local ok, found = pcall(h7.fs.exists, path)
    return ok and found == true
end

local function message(e: any): string
    if type(e) == "table" and e.message then
        return tostring(e.message)
    end
    return tostring(e)
end

local function valid_name(name: string): boolean
    return #name > 0 and #name <= 64 and string.match(name, "^[%w_-]+$") ~= nil
end

----------------------------------------------------------------------------------------------
-- The pack

-- The names of the themes this plugin carries, sorted.
local function pack(): { string }
    local names = {}
    local ok, entries = pcall(h7.fs.list, PACK_DIR)
    if ok then
        for _, entry in entries do
            local name = string.match(entry.name, "^(.+)%.toml$")
            if entry.kind == "file" and name and valid_name(name) then
                table.insert(names, name)
            end
        end
    end
    table.sort(names)
    return names
end

local PACK = pack()

local function in_pack(name: string): boolean
    return table.find(PACK, name) ~= nil
end

local function themes_dir_exists(): boolean
    return try_exists(THEMES_DIR)
end

type InstallReport = {
    installed: { string },
    updated: { string },
    kept: { string },
    same: { string },
    failed: { string },
}

-- Copies the pack into the themes folder. A file is written when it is missing, or when it is
-- still exactly what this plugin last wrote (an update); one you changed is kept. `force` names
-- the only themes to look at, written whatever is there (/theme reset).
local function install(force: { [string]: boolean }?): InstallReport
    local report: InstallReport = { installed = {}, updated = {}, kept = {}, same = {}, failed = {} }
    for _, name in PACK do
        if force and not force[name] then
            continue
        end
        local bundled = try_read(join(PACK_DIR, name .. ".toml"))
        if bundled == nil then
            table.insert(report.failed, name)
            continue
        end
        local target = join(THEMES_DIR, name .. ".toml")
        local copy = join(DATA_DIR, name .. ".toml")
        local current = try_read(target)
        if current == nil and try_exists(target) then
            -- There but unreadable: never write over it.
            table.insert(report.kept, name)
            continue
        end
        local last = try_read(copy)
        local write = false
        local list = report.installed
        if force then
            write = current ~= bundled
            list = if current == nil then report.installed else report.updated
            if not write then
                table.insert(report.same, name)
            end
        elseif current == nil then
            write = true
        elseif current == bundled then
            write = false
        elseif last ~= nil and current == last then
            write = true
            list = report.updated
        else
            table.insert(report.kept, name)
        end
        if write then
            local ok, e = pcall(h7.fs.write, target, bundled)
            if ok then
                table.insert(list, name)
            else
                h7.log.warn("cannot write " .. name .. ".toml: " .. message(e))
                table.insert(report.failed, name)
                continue
            end
        end
        if (write or current == bundled) and last ~= bundled then
            local ok, e = pcall(h7.fs.write, copy, bundled)
            if not ok then
                h7.log.warn("cannot keep a copy of " .. name .. ".toml: " .. message(e))
            end
        end
    end
    return report
end

local function missing_folder_text(): string
    return "the themes folder "
        .. THEMES_DIR
        .. " does not exist yet. Create it (mkdir), then run /theme reset to install the themes"
end

----------------------------------------------------------------------------------------------
-- Choosing

local function current_theme(): string
    return h7.ui.theme.get()
end

type Theme = { name: string, description: string?, pack: boolean }

-- Every theme there is to pick: ember, then the theme files, by name.
local function available(): { Theme }
    local list = {}
    for _, theme in h7.ui.theme.list() do
        table.insert(list, { name = theme.name, description = theme.description, pack = in_pack(theme.name) })
    end
    return list
end

local function find(name: string): Theme?
    for _, theme in available() do
        if theme.name == name then
            return theme
        end
    end
    return nil
end

-- Makes `name` the theme: h7 writes it into config.toml and every open window redraws with it.
local function apply(name: string): (boolean, string?)
    local ok, e = pcall(h7.ui.theme.set, name)
    if not ok then
        return false, message(e)
    end
    return true, nil
end

-- Shows `name` on the window `client` only (nil: back to the configured theme there).
local function preview(client: number, name: string?)
    local ok, e = pcall(h7.ui.theme.preview, name, { client = client })
    if not ok then
        h7.log.warn("cannot preview " .. tostring(name) .. ": " .. message(e))
    end
end

local open_picker: (ctx: any, original: string, trying: string?) -> ()

local function confirm(ctx: any, original: string, name: string)
    local client = ctx.client
    local items = {
        { label = "Keep " .. name, value = "keep" },
        { label = "Try another…", value = "again" },
    }
    if name ~= original then
        table.insert(items, { label = "Back to " .. original, value = "back" })
    end
    h7.ui.pick({
        id = CONFIRM_ID,
        title = "Trying " .. name .. " (Esc goes back to " .. original .. ")",
        client = client,
        items = items,
        on_pick = function(choice, pctx)
            if choice == "keep" then
                local ok, problem = apply(name)
                if ok then
                    pctx.notice("theme: " .. name .. " it is")
                else
                    preview(client, nil)
                    pctx.notice("theme: " .. tostring(problem), "error")
                end
            elseif choice == "again" then
                open_picker(pctx, original, name)
            else
                preview(client, nil)
            end
        end,
        on_cancel = function()
            preview(client, nil)
        end,
    })
end

open_picker = function(ctx: any, original: string, trying: string?)
    local current = trying or original
    -- The one on screen first, so Enter on it is "keep".
    local items = {}
    for _, theme in available() do
        local hint = theme.description or ""
        if theme.name == original then
            hint = "in use · " .. hint
        end
        local item = { label = theme.name, hint = hint, value = theme.name }
        if theme.name == current then
            table.insert(items, 1, item)
        else
            table.insert(items, item)
        end
    end
    h7.ui.pick({
        id = PICK_ID,
        title = "Theme (Enter tries it, Esc keeps " .. original .. ")",
        placeholder = "filter themes",
        client = ctx.client,
        items = items,
        on_pick = function(name, pctx)
            preview(ctx.client, if name == original then nil else name)
            confirm(pctx, original, name)
        end,
        on_cancel = function()
            if trying and trying ~= original then
                preview(ctx.client, nil)
            end
        end,
    })
end

local function report_text(report: InstallReport): string
    local parts = {}
    if #report.installed > 0 then
        table.insert(parts, "installed " .. table.concat(report.installed, ", "))
    end
    if #report.updated > 0 then
        table.insert(parts, "updated " .. table.concat(report.updated, ", "))
    end
    if #report.kept > 0 then
        table.insert(parts, "kept your edited " .. table.concat(report.kept, ", "))
    end
    if #report.same > 0 and #parts == 0 and #report.failed == 0 then
        table.insert(parts, table.concat(report.same, ", ") .. (if #report.same == 1 then " is" else " are") .. " already the original")
    end
    if #report.failed > 0 then
        table.insert(parts, "could not write " .. table.concat(report.failed, ", "))
    end
    if #parts == 0 then
        return "the themes are up to date"
    end
    return table.concat(parts, "; ")
end

----------------------------------------------------------------------------------------------
-- Loading: install the pack once the folder is there.

if themes_dir_exists() then
    local report = install(nil)
    if #report.installed + #report.updated + #report.failed > 0 then
        h7.log.info(report_text(report))
    end
else
    h7.log.warn(missing_folder_text())
end

h7.command("theme", {
    description = "Pick a theme (list, reset [name], or a theme's name)",
    args = {
        {
            name = "args",
            type = "rest",
            optional = true,
            description = "a theme's name, list, or reset [name]",
            complete = function(prefix)
                local out = {}
                for _, word in SUBCOMMANDS do
                    if string.sub(word, 1, #prefix) == prefix then
                        table.insert(out, word)
                    end
                end
                for _, theme in available() do
                    if string.sub(theme.name, 1, #prefix) == prefix then
                        table.insert(out, theme.name)
                    end
                end
                return out
            end,
        },
    },
}, function(args, ctx)
    local line = if type(args) == "table" and type(args.args) == "string" then args.args else ""
    line = string.gsub(line, "^%s+", "")
    line = string.gsub(line, "%s+$", "")
    local word, rest = string.match(line, "^(%S*)%s*(.-)$")
    word = word or ""

    if word == "" then
        if not themes_dir_exists() then
            ctx.notice("theme: " .. missing_folder_text(), "warn")
        end
        if ctx.client == nil then
            ctx.notice("theme: in use: " .. current_theme() .. ". /theme <name> picks one")
            return
        end
        open_picker(ctx, current_theme(), nil)
        return
    end

    if word == "list" then
        local current = current_theme()
        local lines = {}
        for _, theme in available() do
            local mark = if theme.name == current then "* " else "  "
            table.insert(lines, mark .. theme.name .. (if theme.description then " - " .. theme.description else ""))
        end
        ctx.notice("themes:\n" .. table.concat(lines, "\n"))
        return
    end

    if word == "reset" then
        if not themes_dir_exists() then
            ctx.notice("theme: " .. missing_folder_text(), "error")
            return
        end
        local force: { [string]: boolean } = {}
        if rest ~= "" then
            if not in_pack(rest) then
                ctx.notice("theme: " .. rest .. " is not one of this plugin's themes: " .. table.concat(PACK, ", "), "error")
                return
            end
            force[rest] = true
        else
            for _, name in PACK do
                force[name] = true
            end
        end
        local report = install(force)
        ctx.notice("theme: " .. report_text(report), if #report.failed > 0 then "error" else "info")
        return
    end

    if not valid_name(word) or rest ~= "" then
        ctx.notice("theme: usage: /theme [name | list | reset [name]]", "warn")
        return
    end
    if find(word) == nil then
        local names = {}
        for _, theme in available() do
            table.insert(names, theme.name)
        end
        ctx.notice("theme: no theme " .. word .. " (there are " .. table.concat(names, ", ") .. ")", "error")
        return
    end
    local ok, problem = apply(word)
    if ok then
        ctx.notice("theme: " .. word)
    else
        ctx.notice("theme: " .. tostring(problem), "error")
    end
end)
