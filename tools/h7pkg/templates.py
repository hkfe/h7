"""Files for ``h7 plugin new``. The build ships only Python files."""

from __future__ import annotations

from string import Template

MANIFEST = """\
schema = 2
name = "$name"
version = "0.1.0"
description = "$description"

[h7]
api = "^1.0"

[commands.$name]
description = "$description"
"""

MINIMAL = """\
--!strict

h7.command("$name", "$description", function(_args, ctx)
  ctx.notify("Hello from $name!")
end)
"""

UI = """\
--!strict

h7.command("$name", "$description", function(_args, ctx)
  ctx.list("$name", {
    title = "Choose a greeting",
    placement = "popup",
    columns = { { key = "greeting", flex = true } },
    rows = {
      { id = "Hello", cells = { greeting = "Hello" } },
      { id = "Hi", cells = { greeting = "Hi" } },
    },
    keys = { { "enter", "greet" }, { "esc", "cancel" } },
  }, function(key, view)
    local greeting = view.row
    if key == "enter" and greeting then
      view.close("$name")
      view.notify(greeting .. " from $name!")
    elseif key == "esc" then
      view.close("$name")
    end
  end)
end)
"""

HOOK = """\
--!strict

h7.approvals.on_request(function(_req, _ctx)
  return nil -- Pass the request on without changing it.
end)

local calls = 0
h7.on("tool_call", function(_event, _ctx)
  calls += 1
end)

h7.command("$name", "$description", function(_args, ctx)
  ctx.notify("Tool calls since load: " .. tostring(calls))
end)
"""

SPEC = """\
--!strict

h7test.describe("/$name", function()
  h7test.it("$behavior", function()
    local notices = h7test.command("$name", "")
    h7test.expect(#notices):to_equal($count)
  end)
end)
"""

# Only the test runner is untyped. Declaring h7 here would shadow the
# definition file that luau-lsp loads from the editor's settings.
LUAURC = """\
{
  "globals": ["h7test"]
}
"""

VSCODE = """\
{
  "luau-lsp.types.definitionFiles": { "h7": ".h7-types/h7.d.luau" }
}
"""

GITIGNORE = ".h7-types/\n"

README = """\
# $name

$description with `/$name` in H7.

## Development

Run `h7 plugin types` in this folder to refresh the H7 definitions.
In your editor's luau-lsp settings, map `h7` to `.h7-types/h7.d.luau`
under `types.definitionFiles`. The VS Code template sets this for you.

Edit `init.luau` and run `h7 plugin test` to check `tests/init.spec.luau`.
"""

CHANGELOG = """\
# Changelog

## 0.1.0

- $description with `/$name`.
"""

TEMPLATES = {
    "minimal": (MINIMAL, "Say hello", "shows a greeting", 1),
    "ui": (UI, "Choose a greeting", "waits for a selection before greeting", 0),
    "hook": (HOOK, "Count tool calls", "reports the tool count", 1),
}


def files(name: str, template: str, editor: str | None) -> dict[str, str]:
    init, description, behavior, count = TEMPLATES[template]
    contents = {
        "plugin.toml": MANIFEST,
        "init.luau": init,
        "tests/init.spec.luau": SPEC,
        ".luaurc": LUAURC,
        ".gitignore": GITIGNORE,
        "README.md": README,
        "CHANGELOG.md": CHANGELOG,
    }
    if editor == "vscode":
        contents[".vscode/settings.json"] = VSCODE
    return {
        path: Template(text).substitute(name=name, description=description, behavior=behavior, count=count)
        for path, text in contents.items()
    }
