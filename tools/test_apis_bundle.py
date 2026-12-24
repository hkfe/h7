"""apis/ and the type bundle made from it, .github/scripts/apis_bundle.py.

The layout checks run on the real apis/ folder; the bundle checks also run on
a small fixture. luau-lsp itself runs in CI (the `luau` job), not here.
"""

import importlib.util
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "apis_bundle.py"

spec = importlib.util.spec_from_file_location("apis_bundle", SCRIPT)
apis_bundle = importlib.util.module_from_spec(spec)
sys.modules["apis_bundle"] = apis_bundle  # dataclasses look it up
spec.loader.exec_module(apis_bundle)

APIS = ROOT / "apis"


def block(rel: str, header: str) -> list[str]:
    """The lines of a type in apis/rel, from its header line to its `end` or
    closing `}`."""
    lines = (APIS / rel).read_text(encoding="utf-8").splitlines()
    start = lines.index(header)
    close = "end" if header.startswith("declare") else "}"
    return lines[start + 1:lines.index(close, start)]


def tags(rel: str, header: str) -> dict[str, list[str]]:
    """Each member of a type, by name, with the doc lines above it. An
    overload is keyed by its name and its place ("Update#2"), so each
    signature's doc is checked on its own."""
    found: dict[str, list[str]] = {}
    doc: list[str] = []
    for line in block(rel, header):
        text = line.strip()
        if text.startswith("---"):
            doc.append(text)
            continue
        if text and ":" in text:
            name = text.removeprefix("function ").split(":")[0].split("(")[0].strip()
            key, n = name, 1
            while key in found:
                n += 1
                key = f"{name}#{n}"
            found[key] = doc
        doc = []
    return found


def write(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


INDEX = (
    'epoch = 2\nshared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n'
    '[sets]\ncore = ["UI"]\nplugin = ["Log"]\n'
    '[sensitivity]\nbasic = "listed together"\npowerful = "one line each, marked"\n'
)
LOG_TOML = (
    'name = "Log"\nkey = "log"\nversion = "2.0.0"\nset = "plugin"\nsensitivity = "basic"\n'
    'plain = "Logs"\nprimitive = "h7.log"\n'
    '[scopes.write]\nplain = "Writes"\nsensitivity = "powerful"\n'
)
LOG = (
    "--!strict\ndeclare extern type Log with\n"
    "\t--- @scope write\n\t--- @since 2.0\n\tfunction Put(self, text: string): ()\n"
    "\t--- @signal\n\t--- @since 2.0\n\tWritten: Signal<string>\n"
    "end\n"
)


def fixture(root: Path) -> None:
    write(root, "apis.toml", INDEX)
    write(root, "_shared/Core.d.luau", "--!strict\n-- core\nexport type Json = any\n")
    write(root, "_test/T.d.luau", "--!strict\ndeclare function it(name: string): ()\n")
    write(root, "ui/service.toml", 'name = "UI"\nkey = "ui"\nversion = "2.0.0"\nset = "core"\nsensitivity = "basic"\n'
          'plain = "Draws UI"\nprimitive = "h7.ui"\n')
    write(root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\nend\n")
    write(root, "ui/View.d.luau", "--!strict\nexport type Props = {}\n")
    write(root, "ui/CHANGELOG.md", "# UI\n\n## [2.0.0]\n\n### Added\n- UI.\n")
    write(root, "log/service.toml", LOG_TOML)
    write(root, "log/Log.d.luau", LOG)
    write(root, "log/CHANGELOG.md", "# Log\n\n## [2.0.0]\n\n### Added\n- Log.\n")


class LayoutTest(unittest.TestCase):
    """The real apis/ folder."""

    def test_the_real_folder_is_valid(self):
        self.assertEqual(apis_bundle.check(APIS), [])

    def test_27_services_in_five_sets(self):
        services = apis_bundle.services(APIS)
        self.assertEqual(len(services), 27)
        index = tomllib.loads((APIS / "apis.toml").read_text(encoding="utf-8"))
        self.assertEqual(index["epoch"], 2)
        self.assertEqual(list(index["sets"]), ["core", "capability", "plugin", "power", "extra"])

    def test_every_service_has_a_changelog_entry_for_its_version(self):
        for svc in apis_bundle.services(APIS):
            text = (APIS / svc.key / "CHANGELOG.md").read_text(encoding="utf-8")
            self.assertIn(f"## [{svc.version}]", text, svc.key)
            self.assertTrue(svc.version.startswith("2."), svc.key)


    def test_sessions_bypass_is_powerful(self):
        meta = tomllib.loads((APIS / "sessions" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["scopes"]["bypass"].get("sensitivity"), "powerful")

    def test_author_bundle_has_no_test_harness(self):
        self.assertNotIn("H7Test", apis_bundle.bundle(APIS))
        self.assertIn("declare H7Test", apis_bundle.bundle(APIS, test=True))

    def test_every_scope_is_tagged(self):
        # check() refuses an untagged scope; spot-check the tags it reads,
        # on the members that need them.
        members = tags("sessions/Sessions.d.luau", "declare extern type Session with")
        for name in ("Send", "Steer", "Interrupt", "SetModel", "SetMode", "SetEffort"):
            self.assertIn("--- @scope drive", members[name], name)
        self.assertIn('--- @scope bypass if mode is "bypassPermissions"', members["SetMode"])
        self.assertIn("--- @signal", (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8"))

    def test_approvals_narrow_loads_eagerly(self):
        # §9.4: a narrower can never be missed.
        meta = tomllib.loads((APIS / "approvals" / "service.toml").read_text(encoding="utf-8"))
        self.assertIs(meta["scopes"]["narrow"].get("eager"), True)
        self.assertNotIn("eager", meta["scopes"]["observe"])

    def test_session_fields_need_read(self):
        # A Session reaches plugins through Window.Session and others, so
        # every field but Id carries the read scope itself.
        lines = (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8").splitlines()
        start = lines.index("declare extern type Session with")
        doc: list[str] = []
        fields = 0
        for line in lines[start + 1:lines.index("end", start)]:
            if line.lstrip().startswith("---"):
                doc.append(line.strip())
                continue
            if line.startswith("\t") and ":" in line and not line.lstrip().startswith("function"):
                name = line.strip().split(":")[0]
                fields += 1
                if name != "Id":
                    self.assertIn("--- @scope read", doc, name)
            doc = []
        self.assertGreater(fields, 10)

    def test_usage_limits_have_every_reset_time(self):
        # The two windows, and rate_limit_event's top-level resetsAt for the
        # limit that blocks turns (P-STATUS-04 "limited · resets 14:05").
        fields = [line.strip() for line in block("sessions/Sessions.d.luau", "export type UsageLimits = {")]
        for field in ("SessionResetsAtMs: number?,", "WeeklyResetsAtMs: number?,", "ResetsAtMs: number?,", "Limited: boolean,"):
            self.assertIn(field, fields)

    def test_exec_env_cannot_pick_the_program(self):
        doc = " ".join(line.strip() for line in block("exec/Exec.d.luau", "export type RunSpec = {"))
        for words in ("resolved against the", "before Env is applied", "PATH", "LD_*", "DYLD_*", "h7/exec_denied"):
            self.assertIn(words, doc)

    def test_storage_getters_name_the_type_at_the_call(self):
        # `local t: Record<T> = Storage:GetRecord(...)` infers Record<unknown>.
        members = tags("storage/Storage.d.luau", "declare extern type Storage with")
        self.assertIn('---   local titles = Storage:GetStore<<TitleState>>("titles")', members["GetStore"])
        self.assertIn('---   local titles = Storage:GetRecord<<TitleState>>("titles")', members["GetRecord"])
        example = (APIS / "storage" / "examples" / "typed.luau").read_text(encoding="utf-8")
        self.assertIn("GetRecord<<TitleState>>", example)
        self.assertIn("GetStore<<number>>", example)

    def test_optional_lists_tell_unset_from_empty(self):
        self.assertIn("\tfunction MaybeList(self, key: string): ReadValue<{ string }?>",
                      block("settings/Settings.d.luau", "declare extern type Settings with"))
        self.assertIn("MaybeList: (self: SettingsView, key: string) -> ReadValue<{ string }?>,",
                      [line.strip() for line in block("settings/Settings.d.luau", "export type SettingsView = {")])

    def test_decorations_take_the_rows_a_real_host_draws(self):
        # No batch rows in 2.0: a folded batch is the client's own line, so
        # a decoration takes its tool rows. Custom rows draw themselves.
        text = (APIS / "ui" / "UI.d.luau").read_text(encoding="utf-8")
        self.assertNotIn('"batch"', text)
        self.assertIn('export type DecoratedRowKind = "user" | "assistant" | "thinking" | "tool" | "notice"', text)
        self.assertIn("Rows: DecoratedRowKind | { DecoratedRowKind },", text)
        members = tags("ui/UI.d.luau", "declare extern type ChatRow with")
        self.assertNotIn("Batch", members)
        self.assertIn("--- @scope sessions.read", members["Result"])
        self.assertIn('Rows = "tool"', (APIS / "ui" / "examples" / "tool-label.luau").read_text(encoding="utf-8"))

    def test_json_has_no_nil_and_null_is_opaque(self):
        core = (APIS / "_shared" / "Core.d.luau").read_text(encoding="utf-8")
        self.assertIn("export type Json = boolean | number | string | JsonNull | JsonArray | JsonObject", core)
        self.assertIn("declare extern type JsonNull with", core)
        self.assertIn("\tnull: JsonNull", (APIS / "_shared" / "Global.d.luau").read_text(encoding="utf-8"))
        fails = {p.name for p in apis_bundle.fail_files(APIS)}
        self.assertLessEqual({"json-no-nil-tool-output.luau", "json-no-nil-in-array.luau", "json-null-is-not-any.luau"}, fails)

    def test_json_doc_matches_what_type_checks(self):
        # luau-lsp 1.71.0 refuses a typed record and accepts an unannotated
        # table holding a function; the doc says both, and each shape has a
        # fixture (positive in examples, negative in _fail).
        core = (APIS / "_shared" / "Core.d.luau").read_text(encoding="utf-8")
        doc = core[core.index("--- JSON data as plugins store"):core.index("export type Json =")]
        self.assertNotIn("{ dirty: boolean } is accepted", doc)
        for words in ("a value typed Json, JsonObject or JsonArray", "--- local r: { dirty: boolean }, is refused: type it JsonObject",
                      "inline or in such a local, type-checks", "apis/tools/examples/json-shapes.luau"):
            self.assertIn(words, doc)
        example = (APIS / "tools" / "examples" / "json-shapes.luau").read_text(encoding="utf-8")
        for words in ("local inferred = {", "local status: JsonObject =", "{ Json = status }", 'Net:Post("https://example.com/status", status)'):
            self.assertIn(words, example)
        fails = {p.name for p in apis_bundle.fail_files(APIS)}
        self.assertLessEqual({"json-typed-record.luau", "json-typed-record-tool-output.luau", "json-typed-record-net-body.luau"}, fails)
        # The function fixtures use maps, so they fail on the function, not
        # on the record rule.
        for name in ("json-no-function-in-object.luau", "json-no-function-in-nested-object.luau", "net-body-no-function.luau"):
            self.assertIn("[string]: () -> ()", (APIS / "_fail" / name).read_text(encoding="utf-8"), name)

    def test_clipboard_prompt_covers_commands(self):
        meta = tomllib.loads((APIS / "clipboard" / "service.toml").read_text(encoding="utf-8"))
        self.assertIn("command", meta["scopes"]["read"]["plain"])
        read = " ".join(line.removeprefix("--- ") for line in tags("clipboard/Clipboard.d.luau", "declare extern type Clipboard with")["Read"])
        self.assertIn("command the user invoked", read)
        # Idle and Complete get an Invocation too; only a user's Run counts,
        # for its own window, and only while it runs. A Run is not a task
        # (views.rs calls it), so it cannot Await: the doc says use Then.
        for words in ("call it inside a CommandSpec or MapSpec Run, for inv.Window, before that Run returns",
                      "A Run cannot Await (h7/not_async) and a Tasks:Spawn runs after it, so take the text with Then",
                      "`Clipboard:Read(inv.Window):Then(function(text) ... end)`",
                      "IdleSpec.Run, CommandSpec.Complete, a timer, a signal, a task, another window",
                      "it reads nothing and the Future gives nil"):
            self.assertIn(words, read)

    def test_settings_for_stays_in_the_workspace(self):
        # Settings is basic with no scopes; For reads <folder>/.h7/config.toml,
        # so a UNC path would be an SMB call with no grant.
        doc = " ".join(line.removeprefix("--- ") for line in tags("settings/Settings.d.luau", "declare extern type Settings with")["For"])
        for words in ("A string folder must be in $workspace", "same home and network-path rules as Git.d.luau's header",
                      "outside it, For returns the plain settings with no folder file applied and makes no file call"):
            self.assertIn(words, doc)
        git = (APIS / "git" / "Git.d.luau").read_text(encoding="utf-8")
        self.assertIn("network share, device or drive-relative path on Windows is refused", " ".join(
            line.removeprefix("--").strip() for line in git[:git.index("--- @since")].splitlines()))


    def test_profiler_has_what_the_profile_tab_sorts_by(self):
        # Plugin-wide, on PluginCost itself: EntryCost's fields do not count,
        # and a p95 cannot be added up from the entries.
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type PluginCost = {")]
        for field in ("LoadMs: number?,", "Trigger: string?,", "Calls: number,", "P95Ms: number?,", "TotalMs: number,",
                      "RecomputesPerSec: number,", "MemoryBytes: number,"):
            self.assertIn(field, fields)

    def test_chat_row_content_needs_sessions_read(self):
        # A row reaches any plugin with UI (decorations) or Input (keys), so
        # its content carries the scope itself, like Session's fields.
        members = tags("ui/UI.d.luau", "declare extern type ChatRow with")
        for name in ("Tool", "Result", "Thinking"):
            self.assertIn("--- @scope sessions.read", members[name], name)
        for name in ("Id", "Kind", "Session", "Live"):
            self.assertNotIn("--- @scope sessions.read", members[name], name)

    def test_turn_result_has_the_turns_usage(self):
        fields = [line.strip() for line in block("sessions/Sessions.d.luau", "export type TurnResult = {")]
        for field in ("Id: string,", "AtMs: number,", "Model: string?,", "InputTokens: number?,", "OutputTokens: number?,",
                      "CacheReadTokens: number?,", "CacheCreationTokens: number?,"):
            self.assertIn(field, fields)

    def test_manager_can_edit_any_plugin(self):
        # §15.2-15.7: every management member is manage-only; only Export
        # and Get (a plugin's own exports and its dependencies) are not.
        members = tags("plugins/Plugins.d.luau", "declare extern type Plugins with")
        for name in ("All", "Costs", "Log", "Health", "Registry", "Detail", "Install", "Update", "Update#2", "Remove", "Enable",
                     "SettingsOf", "SaveSettings", "KeysOf", "Rebind", "Grants", "Revoke", "Reload"):
            self.assertIn("--- @scope manage", members[name], name)
        self.assertEqual(sorted(n for n, doc in members.items() if "--- @scope manage" not in doc), ["Export", "Get"])
        self.assertIn("Conflicts: { string },", [line.strip() for line in block("input/Input.d.luau", "export type Binding = {")])

    def test_logs_are_structured(self):
        # §15.7: every plugin interleaved newest first, filtered by level.
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type LogEntry = {")]
        for field in ("AtMs: number,", "Seq: number,", "Level: Level,", "Plugin: string,", "Text: string,"):
            self.assertIn(field, fields)
        self.assertIn("\tfunction Log(self, query: LogQuery?): ReadValue<{ LogEntry }>", block("plugins/Plugins.d.luau", "declare extern type Plugins with"))

    def test_agents_start_with_bypass_needs_sessions_bypass(self):
        members = tags("agents/Agents.d.luau", "declare extern type Agents with")
        self.assertIn('--- @scope sessions.bypass if spec.Mode is "bypassPermissions"', members["Start"])
        self.assertIn("--- @scope start", members["Start"])

    def test_plugins_manage_is_official_only(self):
        meta = tomllib.loads((APIS / "plugins" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["scopes"]["manage"].get("tiers"), ["official"])

    def test_manage_prompt_names_everything_it_grants(self):
        # The consent text covers each manage member, not only install.
        plain = tomllib.loads((APIS / "plugins" / "service.toml").read_text(encoding="utf-8"))["scopes"]["manage"]["plain"]
        granted = {"Install": "Installs", "Update": "updates", "Remove": "removes", "Reload": "reloads",
                   "Enable": "turns plugins on or off", "Log": "reads every plugin's logs", "Health": "health",
                   "SaveSettings": "changes any plugin's settings", "Rebind": "key bindings",
                   "Revoke": "revokes the approval rules a plugin's install added"}
        members = tags("plugins/Plugins.d.luau", "declare extern type Plugins with")
        for name, words in granted.items():
            self.assertIn("--- @scope manage", members[name], name)
            self.assertIn(words, plain, name)

    def test_typed_exports_type_check(self):
        # Spec 8.1: a provider declares its Exports type; a value annotated
        # with it must be accepted (a { [string]: any } parameter refuses it).
        self.assertIn("\tfunction Export(self, api: {}): ()", block("plugins/Plugins.d.luau", "declare extern type Plugins with"))
        example = (APIS / "plugins" / "examples" / "export-typed.luau").read_text(encoding="utf-8")
        for words in ("export type Exports = {", "local api: Exports = {", "Plugins:Export(api)"):
            self.assertIn(words, example)
        self.assertIn("export-not-a-table.luau", {p.name for p in apis_bundle.fail_files(APIS)})

    def test_table_cells_accept_typed_maps(self):
        self.assertIn("Cells: { read [string]: Node | string },",
                      [line.strip() for line in block("ui/View.d.luau", "export type TableRow = {")])
        example = (APIS / "ui" / "examples" / "typed-cells.luau").read_text(encoding="utf-8")
        for words in ("local texts: { [string]: string }", "local nodes: { [string]: Node }", "Cells = texts", "Cells = nodes"):
            self.assertIn(words, example)
        self.assertIn("table-cells-boolean.luau", {p.name for p in apis_bundle.fail_files(APIS)})

    def test_mixed_tool_output_is_rejected(self):
        # The type cannot refuse { Text = "x", Error = "y" } without also
        # refusing { Text = "x" .. name }, so the rule is a run-time one.
        text = (APIS / "tools" / "Tools.d.luau").read_text(encoding="utf-8")
        doc = " ".join(line.removeprefix("---").strip() for line in text[:text.index("export type ToolOutput")].splitlines()[-7:])
        for words in ("Exactly one of the three: a result with two or more (or none) is rejected when the handler returns",
                      '"h7/tool_output: return one of Text, Json or Error"', "a line naming the tool"):
            self.assertIn(words, doc)

    def test_setting_fields_keep_group_and_advanced(self):
        # settings_form.rs sends group and advanced; discord uses both.
        rust = (ROOT / "server" / "h7-lua" / "src" / "settings_form.rs").read_text(encoding="utf-8")
        self.assertIn("group: s.group.clone(),", rust)
        self.assertIn("advanced: s.advanced,", rust)
        discord = (ROOT / "plugins" / "discord" / "plugin.toml").read_text(encoding="utf-8")
        self.assertIn('group = "Privacy"', discord)
        self.assertIn("advanced = true", discord)
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type SettingField = {")]
        self.assertIn("Group: string?,", fields)
        self.assertIn("Advanced: boolean,", fields)

    def test_examples_and_fail_snippets_are_found(self):
        examples = {p.relative_to(APIS).as_posix() for p in apis_bundle.example_files(APIS)}
        self.assertLessEqual({"tools/examples/json-output.luau", "net/examples/json-body.luau", "ui/examples/render-live.luau"}, examples)
        fails = {p.name for p in apis_bundle.fail_files(APIS)}
        # One expectation per file, so each case is checked on its own.
        self.assertLessEqual({"json-no-function.luau", "json-no-function-in-array.luau", "json-no-function-in-object.luau",
                              "json-no-function-in-nested-object.luau", "net-body-no-function.luau",
                              "computed-one-argument.luau", "computed-no-argument.luau", "array-keeps-its-type.luau"}, fails)
        for path in apis_bundle.fail_files(APIS):
            self.assertEqual(len(apis_bundle.EXPECT.findall(path.read_text(encoding="utf-8"))), 1, path.name)

    def test_backend_hooks_are_not_basic(self):
        # Hook payloads carry raw prompts and tool input and output.
        meta = tomllib.loads((APIS / "backends" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["scopes"]["hooks"].get("sensitivity"), "powerful")

    def test_motion_spec_carries_reduced(self):
        fields = [line.strip() for line in block("theme/Theme.d.luau", "export type MotionSpec = {")]
        self.assertIn("Reduced: boolean?,", fields)

    def test_workspace_paths_stay_in_the_workspace(self):
        members = tags("workspace/Workspace.d.luau", "declare extern type Workspace with")
        for name in ("Describe", "FindUp"):
            self.assertTrue(any("$workspace" in line for line in members[name]), name)
        self.assertIn("\tfunction Describe(self, path: string): Folder?", block("workspace/Workspace.d.luau", "declare extern type Workspace with"))

    def test_settings_save_can_reset_and_rev_is_opaque(self):
        lines = block("plugins/Plugins.d.luau", "declare extern type Plugins with")
        self.assertIn("\tfunction SaveSettings(self, name: string, values: JsonObject, rev: string, reset: { string }?): Future<boolean>", lines)
        self.assertIn("Rev: string,", [line.strip() for line in block("plugins/Plugins.d.luau", "export type SettingsForm = {")])

    def test_manager_has_detail_data(self):
        # §15.3-15.5: README, captures, permission diff, update notes.
        members = tags("plugins/Plugins.d.luau", "declare extern type Plugins with")
        self.assertIn("--- @scope manage", members["Detail"])
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type PluginDetail = {")]
        for field in ("Readme: string?,", "Captures: { Capture },", "Permissions: { Permission },",
                      "PermissionDiff: { PermissionChange }?,", "Previous: string?,",
                      "PreviousDiff: { PermissionChange }?,", "Notes: string?,"):
            self.assertIn(field, fields)

    def test_manager_can_revoke_install_grants(self):
        # §9.4: /plugins > detail > Permissions revokes by = "install:<name>"
        # rules; nothing in Plugins can add one.
        lines = block("plugins/Plugins.d.luau", "declare extern type Plugins with")
        self.assertIn("\tfunction Grants(self, name: string): ReadValue<{ InstallGrant }>", lines)
        self.assertIn("\tfunction Revoke(self, name: string, rule: string): Future<boolean>", lines)
        self.assertIn("--- only: nothing here adds a rule. Fails with h7/grant_unknown unless",
                      tags("plugins/Plugins.d.luau", "declare extern type Plugins with")["Revoke"])
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type InstallGrant = {")]
        for field in ("Rule: string,", "Tool: string,", "Scope: string,"):
            self.assertIn(field, fields)
        self.assertIn("Note: string?,", [line.strip() for line in block("plugins/Plugins.d.luau", "export type RegistryEntry = {")])

    def test_overloads_are_keyed_apart(self):
        members = tags("plugins/Plugins.d.luau", "declare extern type Plugins with")
        self.assertIn("--- Update one plugin. When the new version's permissions differ, its Job", members["Update"])
        self.assertIn("--- With no name: every plugin with an update, a Job each. Core prompts", members["Update#2"])

    def test_plugin_jobs_wait_for_core_consent(self):
        # §4.5, §9.4, §15.5: core draws the install and update prompt; a Job
        # waits for it, and the user may decline.
        job = " ".join(line.strip() for line in block("plugins/Plugins.d.luau", "export type Job = {"))
        self.assertIn('"checking" | "confirming" | "installing"', job)
        self.assertIn('"done" | "declined" | "failed"', job)
        text = (APIS / "plugins" / "Plugins.d.luau").read_text(encoding="utf-8")
        self.assertIn("Core draws that prompt, not the plugin that", text)
        members = tags("plugins/Plugins.d.luau", "declare extern type Plugins with")
        self.assertTrue(any("core's install" in line for line in members["Install"]))
        self.assertTrue(any("core's update prompt" in line for line in members["Update"]))
        self.assertTrue(any("once per plugin whose permissions changed" in line for line in members["Update#2"]))
        self.assertIn('"declined"', (APIS / "plugins" / "examples" / "update.luau").read_text(encoding="utf-8"))

    def test_approval_cards_stay_on_top(self):
        # §9.5 on every surface that could cover or restyle a card.
        ui = tags("ui/UI.d.luau", "declare extern type UI with")
        for name in ("Split", "Float", "Screen"):
            self.assertTrue(any("card" in line for line in ui[name]), name)
        self.assertIn("--- approval and question cards, never over them (spec 9.5).", ui["Split"])
        theme = " ".join(tags("theme/Theme.d.luau", "declare extern type Theme with")["Register"])
        for words in ("h7/theme_contrast", "under 3:1", "fg on bg"):
            self.assertIn(words, theme)
        keys = " ".join(tags("input/Input.d.luau", "declare extern type Input with")["Map"])
        for words in ("is never given to a", "whatever its tier", "h7/key_reserved", "core's card keys come first"):
            self.assertIn(words, keys)
        self.assertNotIn("A key H7 reserves, or one", keys)
        # Map and Binding agree: a reserved key leaves Binding.Keys, and
        # Conflicts shows "h7" for it, not a tier contest it could win.
        self.assertIn("Binding.Keys leaves it out", keys)
        conflicts = " ".join(line.strip() for line in block("input/Input.d.luau", "export type Binding = {"))
        self.assertIn('"h7"', conflicts)
        self.assertIn("which no plugin keeps", conflicts)
        self.assertNotIn("(or H7's own)", conflicts)

    def test_saver_closes_on_any_key(self):
        # P-SAVER-01: any key returns, and does not run its bound action.
        spec = " ".join(line.strip() for line in block("ui/UI.d.luau", "export type ScreenSpec = {"))
        self.assertIn("AnyKeyCloses: boolean?,", spec)
        for words in ("any key closes the screen", "not to Keys, not to the action it is bound to"):
            self.assertIn(words, spec)
        example = (APIS / "ui" / "examples" / "saver.luau").read_text(encoding="utf-8")
        self.assertIn("AnyKeyCloses = true", example)

    def test_revoke_example_revokes_one_grant(self):
        # Unticking revokes the grant it was on, not every grant in a loop.
        example = (APIS / "plugins" / "examples" / "detail.luau").read_text(encoding="utf-8")
        self.assertIn("local function onUntick(grant: InstallGrant): Future<boolean>", example)
        loop = example[example.index('for _, grant in Plugins:Grants("git"):Get() do'):]
        self.assertNotIn("Revoke", loop[:loop.index("\nend\n")])

    def test_tool_handler_limits(self):
        # Spec 7.1: 1000 ms per handler slice; 30 s (up to 600 s) wall cap.
        doc = " ".join(line.strip().removeprefix("--- ") for line in block("tools/Tools.d.luau", "export type ToolSpec = {")
                       if line.strip().startswith("---"))
        for words in ("each slice of the handler between yields gets 1000 ms (the call budget)",
                      "the whole call, waits included, gets 30 s", "at most 600000 ms, 600 s"):
            self.assertIn(words, doc)
        self.assertNotIn("the call budget is 30 s", doc)

    def test_lazy_tools_declare_their_input(self):
        # Spec 7.3 and 10.1: tools/list shows a lazy plugin's tools before
        # it loads, so the schema is in plugin.toml.
        text = (APIS / "tools" / "Tools.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- A JSON Schema")].splitlines())
        # Spec 13.1's fixed layout holds no schema file.
        self.assertNotIn(".json", header)
        for words in ('input = { type = "object", properties = { path = { type = "string" } }, required = ["path"] }',
                      "input is the tool's JSON Schema, inline in plugin.toml", "the fixed folder layout (spec 13.1)",
                      "tools/list sends it before the plugin loads", "With no input the tool takes none"):
            self.assertIn(words, header)
        fields = [line.strip() for line in block("tools/Tools.d.luau", "export type ToolSpec = {")]
        self.assertIn("Input: JsonSchema?,", fields)
        doc = " ".join(f.removeprefix("--- ") for f in fields if f.startswith("---"))
        self.assertIn("Default: the manifest's input. When given it must equal it (as JSON), else Register raises h7/tool_schema", doc)
        example = (APIS / "tools" / "examples" / "required-args.luau").read_text(encoding="utf-8")
        self.assertIn('required = ["name"]', example)
        self.assertIn('required = { "name" }', example)

    def test_background_ended_says_why(self):
        # hub.rs sends turn_ended, ended (the process exited first) and dropped.
        lines = (APIS / "agents" / "Agents.d.luau").read_text(encoding="utf-8").splitlines()
        for variant in ('\t{ Reason: "turn_ended", Turn: TurnResult }', '\t| { Reason: "ended", Text: string? }',
                        '\t| { Reason: "dropped", Text: string }'):
            self.assertIn(variant, lines)
        self.assertIn("\tBackgroundEnded: Signal<Session, BackgroundEnd>", lines)
        example = (APIS / "agents" / "examples" / "background-ended.luau").read_text(encoding="utf-8")
        self.assertIn('elseif done.Reason == "ended" then', example)
        # hub.rs tell_origin sends one per TurnEnded and per Ended, then a
        # drop: the doc gives that order, not "once per thread".
        doc = " ".join(tags("agents/Agents.d.luau", "declare extern type Agents with")["BackgroundEnded"])
        self.assertNotIn("once per thread", doc)
        for words in ("Fires several times per thread", "turn_ended", "for each turn", "ended when its process exits",
                      "then dropped if no chat"):
            self.assertIn(words, doc)
        self.assertIn("once for each turn that ends", example)

    def test_read_only_grants_claim_no_more(self):
        # The prompt shows the service's plain for every grant: a read-only
        # grant must not read as if it could start, refuse, rename or read
        # full text. Those claims live in the stronger scopes' plains.
        stronger = {
            "agents": ("read", "start", ("Starts", "with your account")),
            "approvals": ("observe", "narrow", ("refuse", "make H7 ask")),
            "chat": ("read", "write", ("Renames", "pins")),
            "history": ("usage", "read", ("every stored chat", "including its text")),
            "sessions": ("read", "drive", ("Sends", "stops")),
            "git": ("read", "write", ("Adds", "removes")),
        }
        for key, (weak, strong, words) in stronger.items():
            with self.subTest(key=key):
                meta = tomllib.loads((APIS / key / "service.toml").read_text(encoding="utf-8"))
                read_only = meta["plain"] + ": " + meta["scopes"][weak]["plain"]
                for word in words:
                    self.assertNotIn(word, read_only)
                    self.assertIn(word, meta["scopes"][strong]["plain"])

    def test_a_folded_batch_has_its_own_focus_id(self):
        # An open batch shows its line and its calls' rows at once, so the
        # test harness focuses the line by an id of its own.
        self.assertIn('"batch:<first tool call id>"', (APIS / "_test" / "H7Test.d.luau").read_text(encoding="utf-8"))

    def test_optional_settings_of_every_type(self):
        # The manifest allows optional = true with no default for any type.
        members = block("settings/Settings.d.luau", "declare extern type Settings with")
        view = [line.strip() for line in block("settings/Settings.d.luau", "export type SettingsView = {")]
        for name, kind in (("MaybeBool", "boolean"), ("MaybeNumber", "number"), ("MaybeString", "string"), ("MaybeList", "{ string }")):
            self.assertIn(f"\tfunction {name}(self, key: string): ReadValue<{kind}?>", members)
            self.assertIn(f"{name}: (self: SettingsView, key: string) -> ReadValue<{kind}?>,", view)

    def test_tokens_cover_the_tui_palette(self):
        # Register needs every Token, so a palette role the TUI draws with
        # must be a Token, or plugin themes cannot colour it.
        import re
        ts = (ROOT / "clients" / "tui" / "src" / "view" / "palette.ts").read_text(encoding="utf-8")
        body = ts[ts.index("export const FALLBACK: Palette = {"):]
        roles = set(re.findall(r"^  ([a-z0-9_]+): \"#", body[:body.index("\n}")], re.M))
        theme = (APIS / "theme" / "Theme.d.luau").read_text(encoding="utf-8")
        tokens = set(re.findall(r'"([a-z0-9_]+)"', theme[theme.index("export type Token ="):theme.index("export type Preset")]))
        self.assertGreater(len(roles), 60)
        self.assertEqual(roles - tokens, set())

    def test_palette_needs_every_token(self):
        # An index signature would accept {}: Palette has every Token as a
        # required field, and Register documents the run-time error.
        import re
        theme = (APIS / "theme" / "Theme.d.luau").read_text(encoding="utf-8")
        tokens = set(re.findall(r'"([a-z0-9_]+)"', theme[theme.index("export type Token ="):theme.index("export type Palette")]))
        fields = re.findall(r"([a-z0-9_]+): string,", "\n".join(block("theme/Theme.d.luau", "export type Palette = {")))
        self.assertEqual(len(fields), len(set(fields)))
        self.assertEqual(set(fields), tokens)
        self.assertIn("\tfunction Register(self, name: string, palette: Palette): Handle", theme.splitlines())
        self.assertNotIn("{ [Token]: string }", theme)
        self.assertIn("h7/theme_incomplete when a Token is missing, a key is not a Token",
                      " ".join(line.removeprefix("--- ") for line in tags("theme/Theme.d.luau", "declare extern type Theme with")["Register"]))
        self.assertLessEqual({"palette-empty.luau", "palette-missing-token.luau"}, {p.name for p in apis_bundle.fail_files(APIS)})
        self.assertIn("palette.luau", {p.name for p in apis_bundle.example_files(APIS)})

    def test_git_counts_each_changed_file_once(self):
        # P-GIT-05 "main ●3": Staged and Unstaged overlap.
        fields = [line.strip() for line in block("git/Git.d.luau", "export type GitStatus = {")]
        self.assertIn("Changed: number,", fields)
        self.assertIn("--- Changed > 0.", fields)
        self.assertIn("--- overlap: a partially staged file counts in both. Do not add them up", fields)
        self.assertIn("status.Changed", (APIS / "git" / "examples" / "changed.luau").read_text(encoding="utf-8"))

    def test_git_sample_needs_no_sessions_read(self):
        # samples/git grants ui, settings and git:read. Session.Cwd needs
        # sessions.read, so Git and Settings take the Session itself.
        session = tags("sessions/Sessions.d.luau", "declare extern type Session with")
        self.assertIn("--- @scope read", session["Cwd"])
        git = (APIS / "git" / "Git.d.luau").read_text(encoding="utf-8").splitlines()
        self.assertIn("\tfunction Watch(self, folder: string | Session): ReadValue<GitStatus?>", git)
        self.assertIn("\tfunction Status(self, folder: string | Session): Future<GitStatus?>", git)
        settings = (APIS / "settings" / "Settings.d.luau").read_text(encoding="utf-8").splitlines()
        self.assertIn("\tfunction For(self, folder: string | Session): SettingsView", settings)
        example = (APIS / "git" / "examples" / "changed.luau").read_text(encoding="utf-8")
        self.assertIn("Git:Watch(session)", example)
        self.assertIn("Settings:For(session)", example)
        self.assertNotIn(".Cwd", example.replace("session.Cwd (which needs read)", ""))
        self.assertNotIn('Git:Watch("/', example)

    def test_git_folders_stay_in_the_workspace(self):
        # service.toml says "your threads' folders"; AddWorktree writes a
        # checkout, so it gets the Fs:Write refusals too.
        text = (APIS / "git" / "Git.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        for words in ("a string folder must be in $workspace", "compared as Fs compares paths",
                      "Outside it Watch and Status give nil, and Worktrees and the write calls fail with h7/git_denied"):
            self.assertIn(words, header)
        members = tags("git/Git.d.luau", "declare extern type Git with")
        add = " ".join(line.removeprefix("--- ") for line in members["AddWorktree"])
        # P-WT-01: <repo>.worktrees/ or the worktrees plugin's `dir`, which
        # may be on another drive (plugins/worktrees/plugin.toml).
        for words in ("path must be in a worktree root, else it fails with h7/git_denied", "The roots: $workspace;",
                      "<MainRoot>.worktrees/", "the plugin's own $data",
                      "the folder the calling plugin's `dir` setting names, which the user sets in config.toml",
                      "on any drive, but never the user's home or a folder holding it", "never a path Fs:Write refuses"):
            self.assertIn(words, add)
        self.assertIn("[settings.dir]", (ROOT / "plugins" / "worktrees" / "plugin.toml").read_text(encoding="utf-8"))
        # RemoveWorktree deletes a folder (and its ignored files): the same roots.
        remove = " ".join(line.removeprefix("--- ") for line in members["RemoveWorktree"])
        for words in ("path must be in a worktree root, as for AddWorktree, else it fails with h7/git_denied",
                      "deletes its ignored files"):
            self.assertIn(words, remove)

    def test_worktrees_have_their_status(self):
        # Spec 16.2: /wt shows a dirty marker and ahead/behind for every
        # worktree, also a sibling with no thread (outside $workspace).
        fields = [line.strip() for line in block("git/Git.d.luau", "export type Worktree = {")]
        for field in ("Changed: number?,", "Dirty: boolean?,", "Upstream: string?,", "Ahead: number?,", "Behind: number?,"):
            self.assertIn(field, fields)
        text = (APIS / "git" / "Git.d.luau").read_text(encoding="utf-8")
        doc = " ".join(line.removeprefix("---").strip() for line in text[:text.index("export type Worktree = {")].splitlines()[-6:])
        for words in ("Worktrees reads it through the repository in $workspace", "a worktree outside it",
                      "still has its /wt dirty marker and ahead/behind", "nil when Prunable"):
            self.assertIn(words, doc)
        example = (APIS / "git" / "examples" / "worktrees.luau").read_text(encoding="utf-8")
        for words in ("wt.Dirty", "wt.Ahead", "wt.Behind", "Git:Worktrees(repo)"):
            self.assertIn(words, example)

    def test_add_worktree_takes_a_starting_revision(self):
        # dispatch adds its worktree from origin/<base>, so local unpushed
        # commits stay out of the new branch.
        self.assertIn('Git:AddWorktree(clone.folder, branch, path, "origin/" .. issue.base)',
                      (ROOT / "plugins" / "dispatch" / "src" / "agent.luau").read_text(encoding="utf-8"))
        self.assertIn("\tfunction AddWorktree(self, folder: string, branch: string, path: string, from: string?): Future<Worktree>",
                      block("git/Git.d.luau", "declare extern type Git with"))
        add = " ".join(line.removeprefix("--- ") for line in tags("git/Git.d.luau", "declare extern type Git with")["AddWorktree"])
        for words in ('at from (a revision such as "origin/main", default HEAD)', "h7/git_branch_exists"):
            self.assertIn(words, add)
        example = (APIS / "git" / "examples" / "worktrees.luau").read_text(encoding="utf-8")
        self.assertIn('Git:AddWorktree(repo, "issue-42", "C:/src/app.worktrees/issue-42", "origin/main")', example)

    def test_git_prunes_worktrees_without_exec(self):
        # Spec 16.2: /wt prune with git:write and no Exec.
        self.assertIn("\tfunction PruneWorktrees(self, folder: string | Session): Future<boolean>",
                      block("git/Git.d.luau", "declare extern type Git with"))
        self.assertIn("--- @scope write", tags("git/Git.d.luau", "declare extern type Git with")["PruneWorktrees"])
        self.assertIn("Git:PruneWorktrees(", (ROOT / "plugins" / "worktrees" / "src" / "init.luau").read_text(encoding="utf-8"))
        self.assertIn("Git:PruneWorktrees(session)", (APIS / "git" / "examples" / "prune.luau").read_text(encoding="utf-8"))

    def test_exec_picks_a_thread_not_a_folder(self):
        # R6: two threads in one folder can have different environments, so
        # Cwd cannot choose between them; Session does.
        fields = [line.strip() for line in block("exec/Exec.d.luau", "export type RunSpec = {")]
        self.assertIn("Session: Session?,", fields)
        doc = " ".join(f.removeprefix("--- ") for f in fields if f.startswith("---"))
        for words in ("The thread whose environment the program runs in", "no sessions.read needed",
                      "never one guessed from Cwd", "Default: Session's folder, else the H7 home."):
            self.assertIn(words, doc)
        example = (APIS / "exec" / "examples" / "two-threads.luau").read_text(encoding="utf-8")
        self.assertIn("for _, session in folder.Sessions do", example)
        self.assertIn("Session = session", example)

    def test_exec_has_checks_a_threads_path(self):
        # Run depends on RunSpec.Session, so Has can pick it too.
        self.assertIn("\tfunction Has(self, program: string, session: Session?): boolean",
                      block("exec/Exec.d.luau", "declare extern type Exec with"))
        doc = " ".join(line.removeprefix("--- ") for line in tags("exec/Exec.d.luau", "declare extern type Exec with")["Has"])
        for words in ("PATH of session's environment, as Run would resolve it", "Default as RunSpec.Session",
                      "with none, H7's own environment"):
            self.assertIn(words, doc)

    def test_json_objects_are_accepted_read_only(self):
        # JsonObject is { read [string]: Json }: a writable map parameter
        # would refuse it and any typed map.
        log = "\n".join(block("log/Log.d.luau", "declare extern type Log with"))
        for name in ("Info", "Warn", "Error"):
            self.assertIn(f"function {name}(self, message: string, fields: JsonObject?): ()", log)
        self.assertIn("values: JsonObject, rev: string", "\n".join(block("plugins/Plugins.d.luau", "declare extern type Plugins with")))
        example = (APIS / "log" / "examples" / "typed-fields.luau").read_text(encoding="utf-8")
        for words in ("local names: { [string]: string }", "local fields: JsonObject", 'Log:Info("status", names)',
                      'SaveSettings("working", counts'):
            self.assertIn(words, example)
        # It saves working's own settings, and the second save waits for
        # the first (the same Rev twice gives h7/stale_form).
        manifest = tomllib.loads((ROOT / "plugins" / "working" / "plugin.toml").read_text(encoding="utf-8"))
        self.assertLessEqual({"every_s", "extra_words"}, set(manifest["settings"]))
        saves = example[example.index("SaveSettings("):]
        self.assertIn(":Then(function(saved: boolean?", saves)
        self.assertNotIn("dirty", saves)
        self.assertIn('SaveSettings("working", words, form:Get().Rev)', saves)

    def test_empty_array_is_written_without_a_literal(self):
        doc = " ".join(line.strip().removeprefix("--- ") for line in block("_shared/Global.d.luau", "declare extern type H7 with"))
        self.assertIn("For an empty array write h7:Array(), not h7:Array({})", doc)
        self.assertIn("array-empty-literal.luau", {p.name for p in apis_bundle.fail_files(APIS)})

    def test_exec_env_names_ignore_case_on_windows(self):
        doc = " ".join(line.strip().removeprefix("--- ") for line in block("exec/Exec.d.luau", "export type RunSpec = {"))
        for words in ("PATH, PATHEXT and loader variables", "Names are compared ignoring case on Windows",
                      "so Path and pathext are refused there too"):
            self.assertIn(words, doc)

    def test_bindings_can_be_read_per_window(self):
        # 6.7: a repo's .h7 may unbind in its folder, and one plugin
        # instance serves every window (7.2), so two windows can differ.
        members = tags("input/Input.d.luau", "declare extern type Input with")
        self.assertIn("BindingsIn", members)
        lines = (APIS / "input" / "Input.d.luau").read_text(encoding="utf-8").splitlines()
        self.assertIn("\tfunction BindingsIn(self, win: Window): ReadValue<{ Binding }>", lines)
        self.assertIn("\tfunction KeysFor(self, action: string, win: Window?): ReadValue<{ string }>", lines)
        self.assertIn('Source is never "folder" here', " ".join(members["Bindings"]))
        plugins = (APIS / "plugins" / "Plugins.d.luau").read_text(encoding="utf-8").splitlines()
        self.assertIn("\tfunction KeysOf(self, name: string, win: Window?): ReadValue<{ Binding }>", plugins)
        example = (APIS / "input" / "examples" / "hints-per-window.luau").read_text(encoding="utf-8")
        self.assertIn("for _, win in Windows.All:Get() do", example)
        self.assertIn('Input:KeysFor("git.status", win)', example)

    def test_setting_fields_say_if_they_can_be_unset(self):
        # settings_form.rs change_for: unsetting an optional text setting
        # with a default saves "", resetting removes the key.
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type SettingField = {")]
        self.assertIn("Optional: boolean,", fields)
        doc = " ".join(f.removeprefix("--- ") for f in fields if f.startswith("---"))
        for words in ('(h7.null in SaveSettings values) saves "" for a string, path or model', "MaybeString reads as nil",
                      "reset removes the key, back to the default", "Another kind with a default cannot be unset"):
            self.assertIn(words, doc)
        save = " ".join(tags("plugins/Plugins.d.luau", "declare extern type Plugins with")["SaveSettings"])
        self.assertIn("h7.null as a value unsets an --- Optional key", save)
        maybe = " ".join(tags("settings/Settings.d.luau", "declare extern type Settings with")["MaybeString"])
        self.assertIn('nil when a string, path or model setting is set to ""', maybe)
        example = (APIS / "plugins" / "examples" / "settings-unset.luau").read_text(encoding="utf-8")
        self.assertIn("{ [key] = h7.null }", example)
        self.assertIn("field.Optional", example)
        self.assertIn("{ key })", example)
        # The setting it unsets exists, is optional and has a default.
        manifest = tomllib.loads((ROOT / "plugins" / "discord" / "plugin.toml").read_text(encoding="utf-8"))
        client_id = manifest["settings"]["client_id"]
        self.assertEqual((client_id["type"], client_id["optional"]), ("string", True))
        self.assertIn("default", client_id)
        for words in ('SettingsOf("discord")', 'SaveSettings("discord"', 'MaybeString("client_id")'):
            self.assertIn(words, example)
        self.assertNotIn("notify_cmd", example)

    def test_setting_fields_keep_list_items_and_rules(self):
        # settings_form.rs draws a list of enum items as a multi-choice with
        # labels, and checks every rule the manifest declares.
        fields = [line.strip() for line in block("plugins/Plugins.d.luau", "export type SettingField = {")]
        for field in ("Choices: { SettingChoice }?,", "Item: SettingItem?,", "Unique: boolean?,", "MinItems: number?,",
                      "MaxItems: number?,", "Min: number?,", "Max: number?,", "Pattern: string?,", "MinLen: number?,",
                      "MaxLen: number?,", "Dir: boolean?,", "MustExist: boolean?,"):
            self.assertIn(field, fields)
        item = [line.strip() for line in block("plugins/Plugins.d.luau", "export type SettingItem = {")]
        self.assertIn('Type: "bool" | "int" | "float" | "string" | "enum" | "path" | "model",', item)
        self.assertIn("Choices: { SettingChoice }?,", item)
        self.assertIn("export type SettingChoice = { Value: string, Label: string }",
                      (APIS / "plugins" / "Plugins.d.luau").read_text(encoding="utf-8"))
        # The example's setting is what the discord manifest declares.
        manifest = tomllib.loads((ROOT / "plugins" / "discord" / "plugin.toml").read_text(encoding="utf-8"))
        images = manifest["settings"]["model_images"]
        self.assertEqual((images["type"], images["item"]["type"], images["unique"]), ("list", "enum", True))
        self.assertEqual(images["item"]["labels"], ["Opus", "Sonnet", "Haiku"])
        example = (APIS / "plugins" / "examples" / "settings-list.luau").read_text(encoding="utf-8")
        for words in ('SettingsOf("discord")', 'field.Key == "model_images"', 'item.Type == "enum"', "choice.Label",
                      "field.Unique"):
            self.assertIn(words, example)

    def test_examples_never_await_at_module_load(self):
        # task.rs prepare throws NotAsync for a yield outside a task.
        for path in apis_bundle.example_files(APIS):
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if line and not line[0].isspace() and not line.startswith("--"):
                    self.assertNotIn(":Await(", line, f"{path.relative_to(APIS).as_posix()}:{number}")

    def test_node_is_opaque(self):
        view = (APIS / "ui" / "View.d.luau").read_text(encoding="utf-8")
        self.assertIn("declare extern type Node with", view)
        self.assertNotIn("_node", view)
        self.assertIn("node-is-opaque.luau", {p.name for p in apis_bundle.fail_files(APIS)})

    def test_net_header_maps_are_read_only(self):
        # A typed { [string]: string } is then accepted (typed-headers.luau).
        text = (APIS / "net" / "Net.d.luau").read_text(encoding="utf-8")
        self.assertEqual(text.count("{ read [string]: string | Secret }?"), 3)
        self.assertNotIn("{ [string]: string | Secret }", text)
        example = (APIS / "net" / "examples" / "typed-headers.luau").read_text(encoding="utf-8")
        self.assertIn("local headers: { [string]: string } =", example)

    def test_fs_prompt_has_a_clause_per_path_list(self):
        meta = tomllib.loads((APIS / "fs" / "service.toml").read_text(encoding="utf-8"))
        self.assertNotIn("{", meta["plain"])
        self.assertEqual(meta["params"]["read"]["plain"], "reads {read}")
        self.assertEqual(meta["params"]["write"]["plain"], "writes {write}")

    def test_fs_home_is_limited_by_tier(self):
        # Spec 9.2: $home only from Verified up (or a local plugin); the
        # generated registry reads the limit from service.toml, not a comment.
        meta = tomllib.loads((APIS / "fs" / "service.toml").read_text(encoding="utf-8"))
        for name in ("read", "write"):
            self.assertEqual(meta["params"][name]["token_tiers"], {"$home": ["official", "verified", "unverified"]}, name)
        self.assertNotIn("community", str(meta["params"]))
        # A thread in ~ (or C:\Users, a drive root) would put home in
        # $workspace: for those tiers it adds nothing, in Fs and in Git.
        def flat(rel: str) -> str:
            text = (APIS / rel).read_text(encoding="utf-8")
            return " ".join(line.lstrip("#-").strip() for line in text.splitlines())
        self.assertIn("A thread folder that is the user's home or holds it (C:\\Users, a drive root, /) adds nothing for "
                      "a plugin whose tier may not use $home (token_tiers)", flat("fs/service.toml"))
        fs = flat("fs/Fs.d.luau")
        for words in ("$workspace is every folder a thread runs in, and below.",
                      "A thread folder that is the user's home or holds it (C:\\Users, a drive root, /) adds nothing to "
                      "$workspace for a plugin whose tier may not use $home", "Git and Workspace use this same $workspace"):
            self.assertIn(words, fs)
        self.assertIn("For a tier that may not use $home, a thread in the user's home or a folder holding it adds nothing",
                      flat("git/Git.d.luau"))

    def test_fs_write_refuses_paths_past_the_gate(self):
        # Spec 9.4: claude reads its own allow rules (.claude/, launched with
        # project settings) and H7's [approvals] before the gate sees a call.
        header = (APIS / "fs" / "Fs.d.luau").read_text(encoding="utf-8")
        for words in ("H7's home", "except the plugin's own $data", "a .claude/ folder, in any folder or in the user's home",
                      "a folder's .h7/", "~/.claude.json (its mcpServers start programs)",
                      "CLAUDE_CONFIG_DIR is set, anything under that folder",
                      "any path with a .git part, file or folder, at any depth", "a linked\n--     worktree's .git file",
                      ".git/modules/<n>/config", "~/.gitconfig", "git/config under\n--     XDG_CONFIG_HOME", "h7/fs_denied",
                      "a folder's .mcp.json (claude loads its servers"):
            self.assertIn(words, header)
        # Other spellings of a refused path are refused too.
        flat = " ".join(line.removeprefix("--").strip() for line in header.splitlines() if line.startswith("--"))
        for words in ("the check runs on the real path of the deepest parent that exists",
                      "Names are compared ignoring case on Windows and macOS, so .Claude/ and .GIT are the same",
                      "On Windows a name ending in a dot or a space, or a ':' anywhere after the drive",
                      "fails with h7/fs_denied", "an 8.3 short name (PROGRA~1) is resolved to its long name"):
            self.assertIn(words, flat)
        self.assertIn("--- h7/fs_denied outside write, and on the paths the header lists.",
                      tags("fs/Fs.d.luau", "declare extern type Fs with")["Write"])

    def test_fs_refuses_network_paths_from_their_text(self):
        # v1 readable() refuses non-drive prefixes: resolving \\host\share
        # would send the user's credentials to that computer.
        self.assertIn("matches!(prefix.kind(), Prefix::Disk(_))",
                      (ROOT / "server" / "h7-lua" / "src" / "api.rs").read_text(encoding="utf-8"))
        def flat(rel: str) -> str:
            text = (APIS / rel).read_text(encoding="utf-8")
            return " ".join(line.removeprefix("--").strip() for line in text.splitlines() if line.startswith("--"))
        fs = flat("fs/Fs.d.luau")
        for words in ("a network share (\\\\server\\share\\...), a device path (\\\\?\\, \\\\.\\) or a drive-relative path (C:x)",
                      "decided from the text before any file call",
                      "under a $workspace folder that is itself such a path"):
            self.assertIn(words, fs)
        self.assertIn("refused from its text, before any file or git call", flat("git/Git.d.luau"))
        self.assertIn("gives nil from its text, before any file call", flat("workspace/Workspace.d.luau"))

    def test_fs_read_cannot_see_more_than_history(self):
        # read = ["$home"] is only sensitive; chats and sign-ins stay behind
        # History (powerful) and Secrets.
        header = " ".join(line.removeprefix("--").strip()
                          for line in (APIS / "fs" / "Fs.d.luau").read_text(encoding="utf-8").splitlines()
                          if line.startswith("--"))
        for words in ("Read, Exists and List never look, whatever read lists,",
                      "H7's home (<home>: secrets.toml, run/, other plugins' plugin-data), except the plugin's own $data",
                      "~/.claude/projects/, ~/.claude/.credentials.json and ~/.claude.json",
                      "CLAUDE_CONFIG_DIR", "~/.codex/sessions/ and ~/.codex/auth.json (or under CODEX_HOME)",
                      "Chats are read through History (powerful), not through Fs."):
            self.assertIn(words, header)
        meta = tomllib.loads((APIS / "history" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["sensitivity"], "powerful")

    def test_fs_data_is_not_the_storage_folder(self):
        # store.rs keeps store.json and .purge in <home>/plugin-data/<name>.
        store = (ROOT / "server" / "h7-lua" / "src" / "store.rs").read_text(encoding="utf-8")
        self.assertIn('dir.join("store.json")', store)
        self.assertIn('dir.join(".purge")', store)
        toml = (APIS / "fs" / "service.toml").read_text(encoding="utf-8")
        self.assertIn("(<home>/plugin-data/<name>/files)", toml)
        self.assertIn("do not count against the [storage] quota", " ".join(l.lstrip("#").strip() for l in toml.splitlines()))
        header = " ".join(line.removeprefix("--").strip()
                          for line in (APIS / "fs" / "Fs.d.luau").read_text(encoding="utf-8").splitlines()
                          if line.startswith("--"))
        self.assertIn("$data is <home>/plugin-data/<name>/files: Storage keeps store.json and its purge markers one level up",
                      header)

    def test_a_plugin_cannot_widen_its_own_workspace(self):
        # A new thread's folder joins $workspace: Agents:Start refuses one
        # outside it, and Window:NewChat (basic, drive) takes only an open
        # thread's folder.
        cwd = " ".join(line.strip().removeprefix("--- ")
                       for line in block("agents/Agents.d.luau", "export type StartSpec = {")
                       if line.strip().startswith("---"))
        for words in ("Must be in $workspace", "compared as Fs compares paths", "h7/agents_denied",
                      "~/.ssh or the Startup folder",
                      # A worktree beside a repository in $workspace, as /dispatch makes.
                      "or be a linked worktree (as Git:Worktrees lists it) of a repository in $workspace",
                      "in a worktree root, as for Git:AddWorktree"):
            self.assertIn(words, cwd)
        start = " ".join(line.removeprefix("--- ") for line in tags("agents/Agents.d.luau", "declare extern type Agents with")["Start"])
        self.assertIn("Fails with h7/agents_denied when spec.Cwd is neither in $workspace nor a worktree StartSpec.Cwd allows.", start)
        new_chat = " ".join(line.removeprefix("--- ") for line in tags("windows/Windows.d.luau", "declare extern type Window with")["NewChat"])
        for words in ("cwd must be the folder of an open thread", "compared as Fs compares paths",
                      "so a plugin cannot widen its own $workspace", "a subfolder too, fails with h7/unavailable"):
            self.assertIn(words, new_chat)

    def test_find_up_takes_one_plain_name(self):
        # v1 find_up allows one Component::Normal, never a path or a share.
        self.assertIn("let plain = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();",
                      (ROOT / "server" / "h7-lua" / "src" / "api.rs").read_text(encoding="utf-8"))
        doc = " ".join(line.removeprefix("--- ") for line in tags("workspace/Workspace.d.luau", "declare extern type Workspace with")["FindUp"])
        for words in ('name is one plain name, such as ".git"', 'empty, ".", "..", or a name with /, \\ or :',
                      "gives nil before any file call"):
            self.assertIn(words, doc)

    def test_exec_programs_are_bare_and_exe_only(self):
        # v1 run.rs: a bare name, only <name>.exe on Windows (a .cmd or .bat
        # runs through cmd.exe), WindowsApps skipped.
        run = (ROOT / "server" / "h7-core" / "src" / "run.rs").read_text(encoding="utf-8")
        for words in ("&& b.len() <= 64", "(b[0].is_ascii_alphanumeric() || b[0] == b'_')",
                      ".all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))", 'format!("{cmd}.exe")', 'eq_ignore_ascii_case("WindowsApps")',
                      ".filter(|dir| dir.is_absolute())"):
            self.assertIn(words, run)
        fields = block("exec/Exec.d.luau", "export type RunSpec = {")
        doc = " ".join(line.strip().removeprefix("--- ") for line in fields[:fields.index("\tProgram: string,")])
        for words in ("A bare name, matched exactly against plugin.toml's list", "1-64 characters from A-Z a-z 0-9 - _ .",
                      "not starting with '.'", "h7/exec_denied", "absolute folders only",
                      "On Windows only <name>.exe is found (no PATHEXT", "WindowsApps folders (Store stubs) are skipped",
                      "h7/exec_not_found"):
            self.assertIn(words, doc)

    def test_git_arguments_are_never_options(self):
        # git fetch --upload-pack=<cmd> runs a program: Git write must not
        # give Exec.
        text = (APIS / "git" / "Git.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        for words in ("String arguments are never read as git options",
                      "A branch must pass `git check-ref-format --branch` and not start with '-'",
                      "from goes after --end-of-options", "remote must be the name of a remote configured in that repository",
                      "Anything else fails with h7/git_denied before git runs."):
            self.assertIn(words, header)
        members = tags("git/Git.d.luau", "declare extern type Git with")
        for name in ("AddWorktree", "DeleteBranch", "Fetch"):
            self.assertIn("h7/git_denied", " ".join(members[name]), name)
        self.assertIn("--end-of-options", " ".join(members["AddWorktree"]))

    def test_model_names_follow_v1(self):
        # The model goes into the backend CLI's arguments (v1 model_name).
        api = (ROOT / "server" / "h7-lua" / "src" / "api.rs").read_text(encoding="utf-8")
        for words in ("(1..=64).contains(&model.len())", "&& !model.starts_with('-')", '"._-[]".contains(c)'):
            self.assertIn(words, api)
        spec = " ".join(line.strip().removeprefix("--- ") for line in block("model/Model.d.luau", "export type CompleteSpec = {"))
        for words in ("1-64 characters from A-Z a-z 0-9 . _ - [ ], not starting with '-'", "h7/model_invalid",
                      "An enabled backend's id"):
            self.assertIn(words, spec)
        self.assertIn("h7/model_invalid", " ".join(tags("model/Model.d.luau", "declare extern type Model with")["Complete"]))

    def test_model_keeps_v1_complete_isolation(self):
        # v1 h7.complete: headless, no tools, no MCP servers, no hooks, only
        # the user's settings, nothing saved, a time limit, 4 calls at once.
        rust = (ROOT / "server" / "h7-claude" / "src" / "complete.rs").read_text(encoding="utf-8")
        for words in ('"-p",', '"--tools",\n        "",', '"--strict-mcp-config",', '"--setting-sources",\n        "user",',
                      '"--no-session-persistence",', '{"disableAllHooks":true}', "Duration::from_secs(60)",
                      "MAX_IN_FLIGHT: usize = 4;"):
            self.assertIn(words, rust)
        text = (APIS / "model" / "Model.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        self.assertNotIn("every backend", header)
        for words in ("A call runs headless, with no tools, no MCP servers, no hooks, "
                      "only the user's own settings (never a folder's) and nothing saved.",
                      "Only the claude backend gives this today; another backend serves Model once it gives the same, "
                      "each point tested.",
                      "At most 4 calls run at once, for all plugins together; one more fails at once with h7/too_many"):
            self.assertIn(words, header)
        spec = " ".join(line.strip().removeprefix("--- ") for line in block("model/Model.d.luau", "export type CompleteSpec = {"))
        self.assertIn("Default 60000; at most 600000, else h7/model_invalid.", spec)
        self.assertIn("h7/too_many", " ".join(tags("model/Model.d.luau", "declare extern type Model with")["Complete"]))

    def test_surface_keys_never_take_reserved_keys(self):
        # Input:Map and Plugins:Rebind refuse them; surfaces do too, and a
        # saver's any-key still lets quit and interrupt run.
        text = (APIS / "ui" / "UI.d.luau").read_text(encoding="utf-8")
        keys = text[text.index("--- Keys handled while a surface has focus"):text.index("export type SurfaceKeys")]
        self.assertNotIn('"ctrl+d"', keys)
        self.assertNotIn('"ctrl+c"', keys)
        for words in ("is never", "a surface key, as with Map and Rebind", "core's action runs"):
            self.assertIn(words, keys)
        spec = " ".join(line.strip() for line in block("ui/UI.d.luau", "export type ScreenSpec = {"))
        for words in ("ctrl+c, ctrl+d", "screen and still runs its own action", "quit and interrupt always"):
            self.assertIn(words, spec)
        reserved = " ".join(tags("input/Input.d.luau", "declare extern type Input with")["Map"])
        self.assertIn("ctrl+c, ctrl+d", reserved)

    def test_tool_call_subjects_match_the_approvals_plugin(self):
        # Spec 16.2: approvals v2 matches on the canonical call, unchanged in
        # policy. Target is a command's first line; Subjects is every text
        # the v1 matcher globs, so a deny on line 2 still matches.
        import fnmatch
        import re
        fields = block("sessions/Sessions.d.luau", "export type ToolCall = {")
        self.assertIn("\tSubjects: { string },", fields)
        doc = " ".join(line.strip().removeprefix("--- ") for line in fields if line.strip().startswith("---"))
        self.assertIn("the whole command, then each part split at ;, &, | and line breaks, trimmed", doc)
        self.assertIn("Never match a policy on it; use Subjects.", doc)
        # The v2 plugin matches Subjects as given; the test harness fills
        # them by the rule above, as the v1 plugin split commands.
        harness = (ROOT / "server" / "h7-lua" / "src" / "harness" / "fake.luau").read_text(encoding="utf-8")
        self.assertIn('string.gmatch(input.command, "[^;&|\\n]+")', harness)
        plugin = (ROOT / "plugins" / "approvals" / "src" / "match.luau").read_text(encoding="utf-8")
        self.assertIn("call.Subjects", plugin)
        self.assertIn("and on Windows also lowercased (match a path pattern there after the same two steps", doc)
        self.assertIn('pat = string.gsub(pat, "\\\\", "/")', plugin)
        self.assertIn("pat = string.lower(pat)", plugin)

        def path_subject(path: str, windows: bool) -> str:
            path = path.replace("\\", "/")
            return path.lower() if windows else path

        # A mixed-case Windows path matches a pattern written in other case.
        pattern = path_subject("C:/Repo/*.ENV", True)
        self.assertTrue(fnmatch.fnmatchcase(path_subject("c:\\REPO\\.env", True), pattern))
        self.assertFalse(fnmatch.fnmatchcase(path_subject("/repo/.env", False), "/Repo/*.ENV"))

        def subjects(command: str) -> list[str]:
            # The rule Subjects documents.
            parts = [part.strip() for part in re.split(r"[;&|\n]", command)]
            return [command, *(p for p in parts if p and p != command)]

        command = "git status\nrm -rf build"
        target = command.splitlines()[0]
        self.assertFalse(fnmatch.fnmatchcase(target, "rm -rf *"))
        self.assertTrue(any(fnmatch.fnmatchcase(text, "rm -rf *") for text in subjects(command)))
        self.assertEqual(subjects("a && b | c; d"), ["a && b | c; d", "a", "b", "c", "d"])

    def test_worktrees_can_open_a_live_thread(self):
        # P-WT-02: Enter opens a live thread with no window, and the planned
        # grants have workspace and windows:drive but not sessions:read.
        fields = [line.strip() for line in block("workspace/Workspace.d.luau", "export type Folder = {")]
        self.assertIn("Sessions: { Session },", fields)
        self.assertIn("--- is a read-only stand-in with only an Id, which is enough for", fields)
        self.assertIn("--- Window:OpenSession, Window:OpenAgent and Windows:Showing (the", fields)
        session = tags("sessions/Sessions.d.luau", "declare extern type Session with")
        self.assertNotIn("--- @scope read", session["Id"])
        self.assertIn("\tfunction OpenSession(self, session: Session): ()",
                      (APIS / "windows" / "Windows.d.luau").read_text(encoding="utf-8").splitlines())

    def test_sessions_read_prompt_names_messages(self):
        # read also gives Queued, UserSent, TextFinished and ThinkingFinished.
        meta = tomllib.loads((APIS / "sessions" / "service.toml").read_text(encoding="utf-8"))
        plain = meta["scopes"]["read"]["plain"]
        for words in ("reads your messages", "the agent's replies", "queued but not sent yet"):
            self.assertIn(words, plain)
        text = (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8")
        for member in ("Queued", "UserSent", "TextFinished", "ThinkingFinished"):
            self.assertIn(f"\t{member}:", text)

    def test_chat_read_prompt_names_tool_commands_and_output(self):
        # Transcript gives tool entries: the whole ToolCall and the output.
        meta = tomllib.loads((APIS / "chat" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["scopes"]["read"]["plain"],
                         "Reads your chats' names and their messages, including the commands the agent ran "
                         "and their output, such as file contents")
        text = (APIS / "chat" / "Chat.d.luau").read_text(encoding="utf-8")
        self.assertIn('Type: "tool", Id: string, Call: ToolCall, Result: ToolResult?', text)

    def test_secret_is_opaque_and_per_plugin(self):
        core = (APIS / "_shared" / "Core.d.luau").read_text(encoding="utf-8")
        self.assertIn("declare extern type Secret with", core)
        self.assertNotIn("export type Secret", core)
        doc = " ".join(tags("secrets/Secrets.d.luau", "declare extern type Secrets with")["Get"])
        for words in ("this plugin's own secret settings", "another plugin's secrets are out of"):
            self.assertIn(words, doc)
        self.assertIn("secret-is-opaque.luau", {p.name for p in apis_bundle.fail_files(APIS)})

    def test_saver_uses_the_lasting_idle_trigger(self):
        # Windows.Opened misses windows open before an install or reload.
        example = (APIS / "ui" / "examples" / "saver.luau").read_text(encoding="utf-8")
        self.assertIn("Input:Idle({", example)
        self.assertNotIn("Windows.Opened", example)

    def test_typed_storage_example_matches_its_store(self):
        # The header declares titles as a thread record that needs at_ms.
        header = (APIS / "storage" / "Storage.d.luau").read_text(encoding="utf-8")
        self.assertIn('scope = "thread"', header)
        self.assertIn('at_ms = "number"', header)
        example = (APIS / "storage" / "examples" / "typed.luau").read_text(encoding="utf-8")
        self.assertIn("at_ms: number", example)
        self.assertIn("at_ms = now", example)
        self.assertIn("titles:Set(session,", example)
        self.assertNotIn('titles:Get("")', example)
        self.assertNotIn('titles:Set("",', example)

    def test_contributing_names_the_theme_python_rule(self):
        # changes.py runs the python tests for the TUI palette.
        text = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        self.assertIn("`src/view/palette.ts`: python too", text)


class CheckTest(unittest.TestCase):
    """What check() refuses, on a fixture."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def test_fixture_is_valid(self):
        self.assertEqual(apis_bundle.check(self.root), [])

    def test_missing_changelog(self):
        (self.root / "log" / "CHANGELOG.md").unlink()
        self.assertTrue(any("log/CHANGELOG.md" in p for p in apis_bundle.check(self.root)))

    def test_changelog_without_the_version(self):
        write(self.root, "log/CHANGELOG.md", "# Log\n\n## [1.0.0]\n")
        self.assertTrue(any("2.0.0" in p for p in apis_bundle.check(self.root)))

    def test_key_must_match_folder(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('key = "log"', 'key = "logs"'))
        self.assertTrue(any("key" in p for p in apis_bundle.check(self.root)))

    def test_set_must_match_index(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('set = "plugin"', 'set = "core"'))
        self.assertTrue(any("set" in p for p in apis_bundle.check(self.root)))

    def test_folder_not_in_index(self):
        write(self.root, "stray/service.toml", 'name = "Stray"\nkey = "stray"\nversion = "2.0.0"\nset = "core"\n')
        self.assertTrue(any("stray" in p for p in apis_bundle.check(self.root)))

    def test_shared_files_must_be_top_level(self):
        # Under [sets] they would read as a set of services.
        write(self.root, "apis.toml", 'epoch = 2\n[sets]\ncore = ["UI"]\nplugin = ["Log"]\n'
              'shared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n[sensitivity]\nbasic = "x"\n')
        problems = apis_bundle.check(self.root)
        self.assertTrue(any("shared" in p and "top level" in p for p in problems), problems)

    def test_declare_class_is_refused(self):
        # Luau replaced it with `declare extern type <Name> with`.
        write(self.root, "log/Log.d.luau", "--!strict\ndeclare class Log\nend\n")
        problems = apis_bundle.check(self.root)
        self.assertTrue(any("log/Log.d.luau" in p and "declare extern type" in p for p in problems), problems)

    def test_definition_must_be_strict(self):
        write(self.root, "log/Log.d.luau", "declare extern type Log with\nend\n")
        self.assertTrue(any("--!strict" in p for p in apis_bundle.check(self.root)))


class CheckMoreTest(unittest.TestCase):
    """Bad input is reported as a problem line, never raised."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def problems(self):
        return apis_bundle.check(self.root)

    def assertProblem(self, *parts):
        problems = self.problems()
        self.assertTrue(any(all(part in p for part in parts) for p in problems), problems)

    def test_missing_service_toml(self):
        (self.root / "log" / "service.toml").unlink()
        self.assertProblem("log/service.toml", "missing")

    def test_epoch_must_be_2(self):
        write(self.root, "apis.toml", INDEX.replace("epoch = 2", "epoch = 3"))
        self.assertProblem("epoch must be 2")

    def test_name_must_match_index(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('name = "Log"', 'name = "Logs"'))
        self.assertProblem("log/service.toml", "name is 'Logs'")

    def test_missing_main_definition(self):
        (self.root / "log" / "Log.d.luau").unlink()
        self.assertProblem("apis/log/Log.d.luau", "missing")

    def test_version_must_be_a_string(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('version = "2.0.0"', "version = 2"))
        self.assertProblem("log/service.toml", "version must be a string")

    def test_version_must_be_full_semver_in_the_epoch(self):
        for bad in ("2.x", "2", "2.0", "2.0.0-rc1", "20.0.0"):
            write(self.root, "log/service.toml", LOG_TOML.replace('version = "2.0.0"', f'version = "{bad}"'))
            write(self.root, "log/CHANGELOG.md", f"# Log\n\n## [{bad}]\n")
            self.assertProblem("log/service.toml", f"version {bad!r}")

    def test_stray_files_in_a_service_folder(self):
        write(self.root, "ui/README.md", "# UI\n")
        write(self.root, "ui/docs/a.md", "a\n")
        self.assertProblem("apis/ui/README.md", "service folder holds only")
        self.assertProblem("apis/ui/docs", "service folder holds only")

    def test_stray_file_at_the_top(self):
        write(self.root, "stray.toml", "x = 1\n")
        self.assertProblem("apis/stray.toml", "only apis.toml")

    def test_stray_entries_in_underscore_folders_and_examples(self):
        write(self.root, "_docs/README.md", "# docs\n")
        write(self.root, "_shared/old/notes.md", "notes\n")
        write(self.root, "_test/README.md", "# test\n")
        write(self.root, "_fail/README.md", "# fail\n")
        write(self.root, "log/examples/notes.txt", "notes\n")
        self.assertProblem("apis/_docs", "the only `_` folders are _fail, _shared, _test")
        self.assertProblem("apis/_shared/old", "holds only .d.luau files")
        self.assertProblem("apis/_test/README.md", "holds only .d.luau files")
        self.assertProblem("apis/_fail/README.md", "holds only .luau fail fixtures")
        self.assertProblem("apis/log/examples/notes.txt", "examples/ holds only .luau files")

    def test_changelog_entry_must_be_a_level_2_heading(self):
        write(self.root, "log/CHANGELOG.md", "# Log\n\n### [2.0.0]\n")
        self.assertProblem("log/CHANGELOG.md", "no `## [2.0.0]` entry")

    def test_since_major_must_be_the_epoch(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n\t--- @since 2.0\n", "\t--- @scope write\n\t--- @since 9.7\n"))
        self.assertProblem("Log.d.luau:4", "@since 9.7: the major must be the epoch, 2")
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n\t--- @since 2.0\n", "\t--- @scope write\n\t--- @since 1.0\n"))
        self.assertProblem("Log.d.luau:4", "@since 1.0: the major must be the epoch, 2")

    def test_since_must_not_be_later_than_the_service_version(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n\t--- @since 2.0\n", "\t--- @scope write\n\t--- @since 2.1\n"))
        self.assertProblem("Log.d.luau:4", "@since 2.1 is later than apis/log/service.toml version 2.0.0")
        write(self.root, "log/service.toml", LOG_TOML.replace('version = "2.0.0"', 'version = "2.1.0"'))
        write(self.root, "log/CHANGELOG.md", "# Log\n\n## [2.1.0]\n")
        self.assertEqual(self.problems(), [])

    def test_a_file_that_is_not_utf8_is_a_problem_line(self):
        (self.root / "log" / "CHANGELOG.md").write_bytes(b"# Log\n\n## [2.0.0]\n\n- caf\xe9\n")
        self.assertEqual(self.problems(), ["apis/log/CHANGELOG.md: not UTF-8"])
        write(self.root, "log/CHANGELOG.md", "# Log\n\n## [2.0.0]\n")
        (self.root / "log" / "Log.d.luau").write_bytes(LOG.encode("utf-8").replace(b"text", b"t\xe9xt"))
        self.assertEqual(self.problems(), ["apis/log/Log.d.luau: not UTF-8"])

    def test_malformed_index(self):
        write(self.root, "apis.toml", "epoch = = 2\n")
        self.assertProblem("apis.toml", "not valid TOML")

    def test_malformed_service_toml(self):
        write(self.root, "log/service.toml", "name = [\n")
        self.assertProblem("log/service.toml", "not valid TOML")

    def test_missing_index(self):
        (self.root / "apis.toml").unlink()
        self.assertProblem("apis.toml", "missing")

    def test_name_listed_twice(self):
        write(self.root, "apis.toml", INDEX.replace('plugin = ["Log"]', 'plugin = ["Log", "UI"]'))
        self.assertProblem("UI is listed twice")

    def test_test_harness_list_must_not_be_empty(self):
        write(self.root, "apis.toml", INDEX.replace('test = ["_test/T.d.luau"]', "test = []"))
        self.assertProblem("`test` must be a non-empty list")

    def test_unknown_sensitivity(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "powerful"', 'sensitivity = "huge"'))
        self.assertProblem("[scopes.write] sensitivity 'huge'")

    def test_scope_tag_must_name_a_scope(self):
        write(self.root, "log/Log.d.luau", LOG.replace("@scope write", "@scope wirte"))
        problems = self.problems()
        self.assertTrue(any("'wirte'" in p for p in problems), problems)
        self.assertTrue(any("'write' has no `--- @scope write`" in p for p in problems), problems)

    def test_scope_tag_may_name_another_services_scope(self):
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\n"
              '\t--- @scope log.write if mode is "x"\n\t--- @since 2.0\n\tfunction Go(self): ()\nend\n')
        self.assertEqual(self.problems(), [])
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\n"
              "\t--- @scope log.read\n\t--- @since 2.0\n\tfunction Go(self): ()\nend\n")
        self.assertProblem("apis/log/service.toml has no scope or parameter 'read'")

    def test_signal_needs_its_tag(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", ""))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")

    def test_signal_tag_only_on_signals(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n", "\t--- @scope write\n\t--- @signal\n"))
        self.assertProblem("@signal on a member that is not a Signal")

    def test_scope_tag_must_sit_on_a_member(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n", "") + "--- @scope write\n")
        problems = self.problems()
        self.assertTrue(any("not in the doc comment of a member" in p for p in problems), problems)
        self.assertTrue(any("'write' has no `--- @scope write`" in p for p in problems), problems)

    def test_detached_cross_service_tag(self):
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\nend\n--- @scope log.write\n")
        self.assertProblem("UI.d.luau:4", "not in the doc comment of a member")
        write(self.root, "ui/UI.d.luau", "--!strict\n--- @scope log.write\n\ndeclare extern type UI with\nend\n")
        self.assertProblem("UI.d.luau:2", "not in the doc comment of a member")

    def test_implies_must_name_a_scope_of_the_service(self):
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["read"]\n')
        self.assertProblem("[scopes.write] implies 'read'", "not a scope of this service")
        write(self.root, "log/service.toml", LOG_TOML + 'implies = "write"\n')
        self.assertProblem("[scopes.write] implies must be a list")

    def test_implies_has_no_cycle(self):
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["read"]\n'
              '[scopes.read]\nplain = "Reads"\nimplies = ["write"]\n')
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "\t--- @scope read\n\t--- @signal\n"))
        self.assertProblem("implies has a cycle")
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["write"]\n')
        self.assertProblem("implies has a cycle: write -> write")
        write(self.root, "log/service.toml", LOG_TOML.replace("[scopes.write]", '[scopes.read]\nplain = "R"\n[scopes.write]')
              + 'implies = ["read"]\n')
        self.assertEqual(self.problems(), [])

    def test_signal_tag_ignores_spacing(self):
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", "Written:  Signal <string>"))
        self.assertEqual(self.problems(), [])
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", "Written :Signal<string>")
              .replace("\t--- @signal\n", ""))
        self.assertProblem("needs `--- @signal`")

    def test_folder_names_by_exact_case(self):
        # Windows opens _Shared/Core.d.luau as _shared/Core.d.luau; Linux not.
        (self.root / "_shared").rename(self.root / "_Shared")
        self.assertProblem("apis/_shared/Core.d.luau", "missing")

    def test_scope_cannot_lower_sensitivity(self):
        write(self.root, "apis.toml", INDEX.replace('basic = "listed together"\n', 'basic = "a"\nsensitive = "b"\n'))
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "basic"', 'sensitivity = "sensitive"')
              .replace('sensitivity = "powerful"', 'sensitivity = "basic"'))
        self.assertProblem("[scopes.write] sensitivity 'basic' is lower")

    def test_sensitivity_must_be_a_string(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "basic"', 'sensitivity = ["basic"]'))
        self.assertProblem("log/service.toml", "sensitivity ['basic']")

    def test_harness_entries_must_be_strings(self):
        write(self.root, "apis.toml", INDEX.replace('test = ["_test/T.d.luau"]', "test = [3]"))
        self.assertProblem("`test` must be a non-empty list")

    def test_main_definition_by_exact_case(self):
        (self.root / "log" / "Log.d.luau").rename(self.root / "log" / "log.d.luau")
        self.assertProblem("apis/log/Log.d.luau", "missing")

    def test_blank_expectation_is_refused(self):
        write(self.root, "_fail/x.luau", "--!strict\n-- expect:  \nlocal _x: number = 1\n")
        self.assertProblem("_fail/x.luau", "expect")

    def test_fail_snippet_needs_an_expectation(self):
        write(self.root, "_fail/x.luau", "--!strict\nlocal _x: number = 1\n")
        self.assertProblem("_fail/x.luau", "expect")

    def test_member_needs_since(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n\t--- @since 2.0\n", "\t--- @signal\n"))
        self.assertProblem("Log.d.luau:7", "Written needs `--- @since")
        write(self.root, "log/Log.d.luau", LOG.replace("@since 2.0", "@since soon", 1))
        self.assertProblem("Log.d.luau:4", "write `--- @since <major>.<minor>`")

    def test_overload_shares_the_since_above(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\tfunction Put(self, text: string): ()\n",
              "\tfunction Put(self, text: string): ()\n\tfunction Put(self): ()\n"))
        self.assertEqual(self.problems(), [])
        write(self.root, "log/Log.d.luau", LOG.replace("\tfunction Put(self, text: string): ()\n",
              "\tfunction Put(self, text: string): ()\n\tfunction Take(self): ()\n"))
        self.assertProblem("Take needs `--- @since")

    def test_shared_members_need_since(self):
        write(self.root, "_shared/Core.d.luau", "--!strict\ndeclare extern type Connection with\n\tConnected: boolean\nend\n")
        self.assertProblem("_shared/Core.d.luau:3", "Connected needs `--- @since")

    def test_space_indented_signal_needs_its_tag(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "").replace("\tWritten:", "    Written:"))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")

    def test_detached_signal_tag_at_the_end(self):
        write(self.root, "log/Log.d.luau", LOG + "--- @signal\n")
        self.assertProblem("Log.d.luau:10", "@signal is not in the doc comment of a member")

    def test_case_only_renames(self):
        # Each is found on Windows and skipped (or missing) on Linux.
        write(self.root, "ui/examples/a.luau", "--!strict\n")
        write(self.root, "_fail/x.luau", "--!strict\n-- expect: x\n")
        self.assertEqual(self.problems(), [])
        (self.root / "ui" / "examples").rename(self.root / "ui" / "Examples")
        self.assertProblem("apis/ui/Examples", "spell it examples")
        self.assertEqual(apis_bundle.example_files(self.root), [])
        (self.root / "_fail").rename(self.root / "_Fail")
        self.assertProblem("apis/_Fail", "spell it _fail")
        self.assertEqual(apis_bundle.fail_files(self.root), [])
        (self.root / "log" / "service.toml").rename(self.root / "log" / "Service.toml")
        self.assertProblem("apis/log/service.toml", "missing")
        self.assertProblem("apis/log/Service.toml", "spell it service.toml")
        (self.root / "ui" / "CHANGELOG.md").rename(self.root / "ui" / "changelog.md")
        self.assertProblem("apis/ui/CHANGELOG.md", "missing")
        self.assertProblem("apis/ui/changelog.md", "spell it CHANGELOG.md")

    def test_column_one_signal_needs_its_tag(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "").replace("\tWritten:", "Written:"))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")

    def test_type_header_with_extra_spaces(self):
        write(self.root, "log/Log.d.luau", LOG.replace("declare extern type", "declare  extern\ttype")
              .replace("\t--- @signal\n", ""))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")

    def test_index_by_exact_case(self):
        (self.root / "apis.toml").rename(self.root / "APIS.TOML")
        self.assertProblem("apis.toml: missing")

    def test_malformed_shared_paths(self):
        for bad in ("", "/abs/Core.d.luau", "C:/abs/Core.d.luau", "../Core.d.luau"):
            with self.subTest(bad=bad):
                write(self.root, "apis.toml", INDEX.replace('["_shared/Core.d.luau"]', f'["_shared/Core.d.luau", {bad!r}]'.replace("'", '"')))
                self.assertProblem("`shared` entry", "relative path inside apis/")
                self.assertEqual(len(apis_bundle.bundle_files(self.root)), 4)

    def test_nested_shared_paths_are_refused(self):
        # _shared/ holds no subfolders, so apis.toml may not list one.
        (self.root / "_shared" / "ui").mkdir()
        (self.root / "_shared" / "Core.d.luau").rename(self.root / "_shared" / "ui" / "Core.d.luau")
        write(self.root, "apis.toml", INDEX.replace('["_shared/Core.d.luau"]', '["_shared/ui/Core.d.luau"]'))
        self.assertProblem("`shared` entry '_shared/ui/Core.d.luau'", "must sit directly in a folder")
        self.assertProblem("apis/_shared/ui", "holds only .d.luau files")

    def test_read_write_members_are_checked(self):
        # `read X:` and `write X:` are members too: untagged, they are refused.
        write(self.root, "log/Log.d.luau", LOG.replace("end\n", "\tread Changed: Signal<string>\n\twrite Level: string\nend\n"))
        self.assertProblem("Log.d.luau:9", "a Signal member needs `--- @signal`")
        self.assertProblem("Log.d.luau:9", "Changed needs `--- @since")
        self.assertProblem("Log.d.luau:10", "Level needs `--- @since")
        write(self.root, "log/Log.d.luau", LOG.replace("end\n", "\t--- @signal\n\t--- @since 2.0\n\tread Changed: Signal<string>\n"
                                                        "\t--- @since 2.0\n\twrite Level: string\nend\n"))
        self.assertEqual(self.problems(), [])

    def test_backslash_paths_are_refused(self):
        # Windows finds _shared\\Core.d.luau; Linux not.
        write(self.root, "apis.toml", INDEX.replace('["_shared/Core.d.luau"]', '["_shared\\\\Core.d.luau"]'))
        self.assertProblem("`shared` entry", "relative path inside apis/")
        self.assertEqual(len(apis_bundle.bundle_files(self.root)), 3)

    def test_service_toml_shape(self):
        cases = [
            (LOG_TOML + 'sensitivty = "powerful"\n', "[scopes.write] has unknown key 'sensitivty'"),
            (LOG_TOML + "eager = 1\n", "[scopes.write] eager must be true"),
            (LOG_TOML + 'tiers = ["gold"]\n', "[scopes.write] tiers must be"),
            (LOG_TOML + "tiers = []\n", "[scopes.write] tiers must be"),
            (LOG_TOML.replace('plain = "Writes"\n', ""), "[scopes.write] needs a plain"),
            (LOG_TOML.replace('plain = "Logs"\n', ""), "`plain` must be a non-empty string"),
            ('colour = "red"\n' + LOG_TOML, "unknown key 'colour'"),
            (LOG_TOML.replace('sensitivity = "basic"\n', 'sensitivity = "basic"\nstability = "beta"\n', 1), "stability 'beta'"),
            ('depends = ["Nope"]\n' + LOG_TOML, "depends on 'Nope'"),
            (LOG_TOML + '[params.hosts]\ntype = "urls"\nrequired = true\n', "[params.hosts] type 'urls'"),
            # Not strings: reported, not a TypeError on the set lookup.
            (LOG_TOML.replace('sensitivity = "basic"\n', 'sensitivity = "basic"\nstability = ["stable"]\n', 1), "stability ['stable']"),
            (LOG_TOML + '[params.hosts]\ntype = {}\nrequired = true\n', "[params.hosts] type {}"),
            (LOG_TOML + '[params.hosts]\ntype = "hosts"\n', "[params.hosts] required must be"),
            (LOG_TOML + '[params.hosts]\ntype = "enum-list"\nrequired = true\n', "[params.hosts] values must be"),
            (LOG_TOML + '[params.hosts]\ntype = "hosts"\nrequired = true\nport = 1\n', "[params.hosts] has unknown key 'port'"),
            (LOG_TOML + '[params.hosts]\ntype = "hosts"\nrequired = false\nplain = "to {write}"\n', "may fill in only {hosts}"),
            (LOG_TOML + "[scopes.hosts]\nplain = \"x\"\n[params.hosts]\ntype = \"hosts\"\nrequired = true\n", "both a scope and a parameter"),
            (LOG_TOML + '[params.at]\ntype = "paths"\nrequired = false\nplain = "at {at}"\ntoken_tiers = { "$nope" = ["official"] }\n',
             "token_tiers names '$nope'"),
            (LOG_TOML + '[params.at]\ntype = "paths"\nrequired = false\nplain = "at {at}"\ntoken_tiers = { "$home" = ["gold"] }\n',
             "token_tiers '$home' must be"),
            (LOG_TOML + '[params.at]\ntype = "paths"\nrequired = false\nplain = "at {at}"\ntoken_tiers = { "$home" = [] }\n',
             "token_tiers '$home' must be"),
            (LOG_TOML + '[params.at]\ntype = "hosts"\nrequired = false\nplain = "at {at}"\ntoken_tiers = { "$home" = ["official"] }\n',
             "token_tiers is only for a paths parameter"),
        ]
        for text, problem in cases:
            with self.subTest(problem=problem):
                write(self.root, "log/service.toml", text)
                self.assertProblem("log/service.toml", problem)

    def test_service_plain_fills_in_only_required_params(self):
        # An optional parameter left out would leave an empty clause.
        top = LOG_TOML.replace('plain = "Logs"', 'plain = "Logs to {hosts}"')
        write(self.root, "log/service.toml", top + '[params.hosts]\ntype = "hosts"\nrequired = false\n')
        self.assertProblem("plain names {hosts}, which is optional")
        write(self.root, "log/service.toml", top.replace("{hosts}", "{nope}") + '[params.hosts]\ntype = "hosts"\nrequired = true\n')
        self.assertProblem("plain names {nope}, which is not a parameter")
        write(self.root, "log/service.toml", top + '[params.hosts]\ntype = "hosts"\nrequired = true\n')
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "\t--- @scope hosts\n\t--- @signal\n"))
        self.assertEqual(self.problems(), [])

    def test_harness_members_need_since(self):
        write(self.root, "_test/T.d.luau", "--!strict\ndeclare extern type H with\n\tClock: number\nend\n")
        self.assertProblem("_test/T.d.luau:3", "Clock needs `--- @since")

    def test_malformed_service_names(self):
        # A name builds a path: no drive, separator or dot, on any OS.
        for bad in ("C:Evil", "a\\b", "a/b", "..", "Log.x", ""):
            with self.subTest(bad=bad):
                write(self.root, "apis.toml", INDEX.replace('plugin = ["Log"]', f'plugin = ["Log", {bad!r}]'.replace("'", '"')))
                self.assertProblem("[sets] plugin has", "not a service name")
                self.assertEqual([svc.name for svc in apis_bundle.services(self.root)], ["UI", "Log"])

    def test_case_only_clashes(self):
        # Windows cannot hold both, so check() refuses them wherever they are.
        # Windows cannot make them either: clashes() is checked on names.
        self.assertEqual(apis_bundle.clashes(["View.d.luau", "view.d.luau", "UI.d.luau"], "apis/ui"),
                         ["apis/ui/view.d.luau: differs from View.d.luau only in case, which Windows cannot hold"])
        self.assertEqual(len(apis_bundle.clashes(["a.luau", "A.luau", "b.luau"], "apis/_fail")), 1)
        self.assertEqual(apis_bundle.clashes(["a.luau", "b.luau"], "apis/ui/examples"), [])
        if not (self.root / "UI").exists():  # a case-sensitive file system
            write(self.root, "ui/examples/A.luau", "--!strict\n")
            write(self.root, "ui/examples/a.luau", "--!strict\n")
            self.assertProblem("apis/ui/examples/a.luau: differs from A.luau only in case")

    def test_definition_files_by_exact_name(self):
        # Windows globs case-insensitively; only lowercase .d.luau counts.
        write(self.root, "ui/Extra.D.LUAU", "not luau")
        write(self.root, "ui/a.d.luau", "--!strict\n")
        names = [p.name for p in apis_bundle.service_files(self.root, apis_bundle.services(self.root)[0])]
        self.assertEqual(names, ["UI.d.luau", "View.d.luau", "a.d.luau"])

    def test_block_comments_are_not_declarations(self):
        # A tagged copy inside --[[ ]] must not cover the live, untagged one.
        live = LOG.replace("\t--- @scope write\n", "")
        commented = "--[[\ndeclare extern type Old with\n\t--- @scope write\n\t--- @since 2.0\n\tfunction Put(self): ()\nend\n]]\n"
        write(self.root, "log/Log.d.luau", live + commented)
        self.assertProblem("'write' has no `--- @scope write`")
        write(self.root, "log/Log.d.luau", live + commented.replace("--[[", "--[==[").replace("]]", "]==]"))
        self.assertProblem("'write' has no `--- @scope write`")
        write(self.root, "log/Log.d.luau", LOG + "--[[ declare class Old ]]\n")
        self.assertEqual(self.problems(), [])

    def test_code_lines_keep_numbers_and_line_comments(self):
        lines = apis_bundle.code_lines("a --[[ x\ny ]] b\n--- @since 2.0\nc -- d\n--[=[ ]] ]=] e")
        self.assertEqual(lines, ["a ", " b", "--- @since 2.0", "c -- d", " e"])

    def test_code_lines_skip_strings(self):
        # A "--[[" inside a string opens no comment, nor does one inside a
        # long string; the lines after it stay code.
        text = 'Marker: "--[["\nfunction Put(self): ()\nx = \'--[[\' y = `--[[`\nz = [[ --[[ ]] w\nv = "a\\"--[[" u'
        self.assertEqual(apis_bundle.code_lines(text), text.splitlines())
        # A long string spans lines and is kept.
        self.assertEqual(apis_bundle.code_lines("s = [==[\n--[[\n]==] t"), ["s = [==[", "--[[", "]==] t"])

    def test_untagged_member_after_a_string_marker_is_found(self):
        # The marker comes first, so a Put with no @since is on the lines
        # after it and must still be seen.
        marker = 'with\n\t--- @since 2.0\n\tMarker: "--[["\n'
        live = LOG.replace("\t--- @since 2.0\n\tfunction Put", "\tfunction Put").replace("with\n", marker, 1)
        write(self.root, "log/Log.d.luau", live)
        self.assertProblem("Put needs `--- @since <version>`")

    def test_every_param_reaches_a_prompt(self):
        # A parameter named in no plain drops out of the consent prompt.
        hosts = '[params.hosts]\ntype = "hosts"\nrequired = true\n'
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "\t--- @scope hosts\n\t--- @signal\n"))
        write(self.root, "log/service.toml", LOG_TOML + hosts)
        self.assertProblem("[params.hosts] is in no prompt")
        write(self.root, "log/service.toml", LOG_TOML + hosts + 'plain = "to {hosts}"\n')
        self.assertEqual(self.problems(), [])
        write(self.root, "log/service.toml", LOG_TOML.replace('plain = "Logs"', 'plain = "Logs to {hosts}"') + hosts)
        self.assertEqual(self.problems(), [])

    def test_windows_reserved_names(self):
        # Linux makes aux.luau; Windows cannot check it out.
        self.assertEqual(apis_bundle.reserved(["aux.luau", "a.luau", "CON", "com1.d.luau", "lpt9", "auxx.luau", "com10.luau"],
                                              "apis/ui/examples"),
                         ["apis/ui/examples/CON: Windows cannot hold a file or folder named CON",
                          "apis/ui/examples/aux.luau: Windows cannot hold a file or folder named aux",
                          "apis/ui/examples/com1.d.luau: Windows cannot hold a file or folder named com1",
                          "apis/ui/examples/lpt9: Windows cannot hold a file or folder named lpt9"])
        # The console names, port 0, superscript ports, bad characters and a
        # trailing dot or space.
        for name in ("CONIN$.luau", "conout$.luau", "com0.luau", "COM\u00b9.luau", "lpt\u00b3.luau", "bad?.luau",
                     "a:b.luau", "a<b.luau", "x\x01.luau", "x.luau.", "x.luau "):
            self.assertEqual(len(apis_bundle.reserved([name], "w")), 1, name)
        self.assertEqual(apis_bundle.reserved(["conin.luau", "com.luau", "ok-1_2.luau"], "w"), [])
        if sys.platform == "win32":
            return  # Windows cannot make aux.luau, which is the point
        write(self.root, "ui/examples/aux.luau", "--!strict\n")
        self.assertProblem("apis/ui/examples/aux.luau", "Windows cannot hold")

    def test_unlisted_shared_and_test_definitions(self):
        # In no bundle, so luau-lsp never sees them.
        write(self.root, "_shared/More.d.luau", "not luau\n")
        self.assertProblem("apis/_shared/More.d.luau", "not in apis.toml `shared` or `test`")
        write(self.root, "_test/Extra.d.luau", "--!strict\n")
        self.assertProblem("apis/_test/Extra.d.luau", "not in apis.toml")
        write(self.root, "_other/X.d.luau", "--!strict\n")
        self.assertProblem("apis/_other/X.d.luau", "not in apis.toml")

    def test_orphaned_definitions_anywhere(self):
        # At the top, or in a service's subfolder: no bundle has them.
        write(self.root, "Other.d.luau", "not luau\n")
        self.assertProblem("apis/Other.d.luau", "in no bundle")
        write(self.root, "log/internal/Extra.d.luau", "not luau\n")
        self.assertProblem("apis/log/internal/Extra.d.luau", "in no bundle")
        # A service's own extra file is bundled, so it is fine.
        write(self.root, "log/More.d.luau", "--!strict\nexport type More = {}\n")
        self.assertFalse(any("log/More.d.luau" in p for p in self.problems()))

    def test_every_luau_file_is_checked(self):
        # A Luau file luau-lsp never sees: a top-level `_` definition, a
        # definition in _fail/, and a .luau outside examples/ or _fail/ or
        # with another spelling of the suffix.
        write(self.root, "log/examples/ok.luau", "--!strict\nlocal _ok = 1\n")
        self.assertEqual(self.problems(), [])
        write(self.root, "_Other.d.luau", "--!strict\nlocal x: number = 'a'\n")
        self.assertProblem("apis/_Other.d.luau", "in no bundle")
        write(self.root, "_fail/X.d.luau", "--!strict\n")
        self.assertProblem("apis/_fail/X.d.luau", "in no bundle")
        for rel in ("_fail/sub/x.luau", "log/examples/sub/x.luau", "log/examples/x.LUAU", "log/x.luau", "x.luau"):
            write(self.root, rel, "--!strict\n")
            self.assertProblem(f"apis/{rel}", "luau-lsp never checks it")
        self.assertFalse(any("log/examples/ok.luau" in p for p in self.problems()))

    def test_reserved_names_at_any_depth(self):
        write(self.root, "apis.toml", INDEX.replace('shared = ["_shared/Core.d.luau"]',
                                                    'shared = ["_shared/Core.d.luau", "_shared/a/b/AUX.d.luau"]'))
        try:
            write(self.root, "_shared/a/b/AUX.d.luau", "--!strict\n")
        except OSError:
            self.skipTest("this OS cannot make AUX.d.luau, which is the point")
        if not (self.root / "_shared" / "a" / "b" / "AUX.d.luau").is_file():
            self.skipTest("this OS maps AUX to the device")
        self.assertProblem("apis/_shared/a/b/AUX.d.luau", "Windows cannot hold")

    def test_members_over_several_lines(self):
        # One parameter per line: the parameters are not members.
        fetch = ("\t--- @scope write\n\t--- @since 2.0\n\tfunction Fetch(\n\t\tself,\n\t\tfolder: string,\n"
                 "\t\tremote: string?\n\t): boolean\n")
        write(self.root, "log/Log.d.luau", LOG.replace("end\n", fetch + "end\n"))
        self.assertEqual(self.problems(), [])
        # A Signal in parentheses over several lines still needs @signal.
        split = "Written: (\n\t\tSignal<string>\n\t)"
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "").replace("Written: Signal<string>", split))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", split))
        self.assertEqual(self.problems(), [])
        # A bracket in a comment or a string opens nothing.
        write(self.root, "log/Log.d.luau", LOG.replace("function Put(self, text: string): ()",
                                                       'function Put(self, text: "(" | "{"): () -- (see {x'))
        self.assertEqual(self.problems(), [])

    def test_split_signal_member_needs_its_tag(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "").replace("Written: Signal<string>",
                                                                                         "Written:\n\t\tSignal<string>"))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")
        # Tagged, it passes.
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", "Written:\n\t\tSignal<string>"))
        self.assertEqual(self.problems(), [])

    def test_end_with_a_comment_closes_the_type(self):
        write(self.root, "log/Log.d.luau", LOG.replace("end\n", "end -- Log\n") + "export type Row = {\n\tField: string,\n}\n")
        self.assertEqual(self.problems(), [])

    def test_problems_print_on_a_narrow_console(self):
        # A cp1252 console cannot encode CJK: the line is escaped, not lost.
        import os
        import subprocess
        write(self.root, "log/service.toml", LOG_TOML + '[params."\u8def\u5f84"]\ntype = "paths"\nrequired = true\n')
        env = {**os.environ, "PYTHONIOENCODING": "cp1252"}
        result = subprocess.run([sys.executable, str(SCRIPT), "check", str(self.root)], capture_output=True, env=env)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertNotIn(b"Traceback", result.stderr)
        self.assertIn(b"[params.\\u8def\\u5f84]", result.stdout)

    def test_definition_suffix_ignores_case_on_every_os(self):
        # rglob("*.d.luau") ignores case on Windows only.
        self.assertTrue(apis_bundle.definition_name("Extra.D.LUAU"))
        self.assertFalse(apis_bundle.definition_name("extra.luau"))
        write(self.root, "_shared/Extra.D.LUAU", "not luau\n")
        self.assertProblem("apis/_shared/Extra.D.LUAU", "not in apis.toml `shared` or `test`")
        self.assertProblem("apis/_shared/Extra.D.LUAU", "spell the suffix .d.luau")


class BundleTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def test_order_is_shared_then_sets_in_index_order(self):
        files = [p.relative_to(self.root).as_posix() for p in apis_bundle.bundle_files(self.root)]
        self.assertEqual(files, ["_shared/Core.d.luau", "ui/UI.d.luau", "ui/View.d.luau", "log/Log.d.luau"])

    def test_bundle_has_one_strict_line_and_names_each_file(self):
        text = apis_bundle.bundle(self.root)
        self.assertTrue(text.startswith("--!strict\n"))
        self.assertEqual(text.count("--!strict"), 1)
        self.assertIn("-- apis/ui/UI.d.luau", text)
        self.assertLess(text.index("export type Json"), text.index("declare extern type UI"))
        self.assertNotIn("declare function it", text)

    def test_test_bundle_appends_the_harness(self):
        text = apis_bundle.bundle(self.root, test=True)
        self.assertEqual(text.count("--!strict"), 1)
        self.assertGreater(text.index("declare function it"), text.index("declare extern type Log"))

    def test_probe_gets_every_service(self):
        probe = apis_bundle.probe(self.root)
        self.assertTrue(probe.startswith("--!strict\n"))
        self.assertIn('local _UI: UI = h7:GetService("UI")', probe)
        self.assertIn('local _Log: Log = h7:GetService("Log")', probe)

    def test_write_outputs(self):
        with tempfile.TemporaryDirectory() as out:
            apis_bundle.write_outputs(self.root, Path(out))
            names = sorted(p.name for p in Path(out).iterdir())
            self.assertEqual(names, ["h7-test.d.luau", "h7.d.luau", "probe-test.luau", "probe.luau"])

    def test_probe_test_uses_the_harness(self):
        probe = apis_bundle.probe_test()
        for use in ("H7Test.new()", "describe(", "beforeEach(", "it(", "expect(", ".never:",
                    "harness:Grant(", "harness:Deny(", "harness:Approve(", "harness:CallTool(", "harness:Provide("):
            self.assertIn(use, probe)

    def test_prompt_wrapper_is_escaped(self):
        # A Prompt-only plugin must not close <context> and speak as the user.
        text = (APIS / "prompt" / "Prompt.d.luau").read_text(encoding="utf-8")
        doc = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        for words in ('<context source="<plugin>: <title>"> ... </context>',
                      'in source, & < > " become &amp; &lt; &gt; &quot; and line breaks become spaces',
                      'in the body, each "</context" (any case) becomes "&lt;/context"'):
            self.assertIn(words, doc)

    def test_harness_drives_callbacks_and_scopes(self):
        # Spec 13.5: the testkit's grant/deny. A narrower and a tool handler
        # are callbacks Fire cannot reach, and Plugins:Get needs a provider.
        members = [line.strip() for line in block("_test/H7Test.d.luau", "declare extern type H7TestHarness with")]
        for signature in (
            "function Grant(self, scope: string): ()",
            "function Deny(self, scope: string): ()",
            "function Approve(self, req: ApprovalRequest): Verdict?",
            "function CallTool(self, name: string, input: any, session: Session?): ToolOutput",
            "function Provide(self, plugin: string, api: {}): ()",
        ):
            self.assertIn(signature, members)

    def test_tool_names_and_limits_are_stated(self):
        # Claude refuses tool names that are not ^[a-zA-Z0-9_-]{1,64}$, and
        # tools/list goes to every thread (spec 10.1).
        text = (APIS / "tools" / "Tools.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text.splitlines() if line.startswith("-- "))
        for words in ("<name> matches ^[a-z][a-z0-9_]*$",
                      'the whole "mcp__h7__<plugin>_<name>" is at most 64 characters',
                      "A plugin name can be 40 characters, which leaves 14 for <name>.",
                      "`h7 plugin check` refuses a name that breaks either rule, and so does H7 when it loads the manifest",
                      "at most 32 tools per plugin", "each input schema at most 16 KiB as JSON",
                      "a result over 256 KiB of text is cut, with a note saying so"):
            self.assertIn(words, header)
        # 40 is the plugin name limit in h7-manifest; 64 - len("mcp__h7__") - 40 - 1 = 14.
        self.assertEqual(64 - len("mcp__h7__") - 40 - len("_"), 14)
        manifest = (ROOT / "server" / "h7-manifest" / "src" / "parse" / "names.rs").read_text(encoding="utf-8")
        self.assertIn("b.len() <= 40", manifest)

    def test_net_states_what_http_rs_does(self):
        rust = (ROOT / "server" / "h7-lua" / "src" / "http.rs").read_text(encoding="utf-8")
        for words in ("DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);",
                      "MAX_TIMEOUT: Duration = Duration::from_secs(60);",
                      "DEFAULT_MAX_BYTES: u64 = 8 << 20;", "MAX_BYTES: u64 = 32 << 20;",
                      "/// Lowercase names.", 'table.set("url", response.url)?;', '.get::<Option<f64>>("max_bytes")?'):
            self.assertIn(words, rust)
        request = " ".join(line.strip().removeprefix("--- ") for line in block("net/Net.d.luau", "export type Request = {"))
        for words in ("Default 30000; at most 60000", "TimeoutMs: number?,",
                      "Default 8 MiB; at most 32 MiB. A larger body fails the request with h7/net_too_large.",
                      "MaxBytes: number?,"):
            self.assertIn(words, request)
        response = [line.strip() for line in block("net/Net.d.luau", "export type Response = {")]
        self.assertIn('--- Names are lowercase: read Headers["content-type"], not "Content-Type".', response)
        self.assertIn("--- The URL that answered, after redirects.", response)
        self.assertIn("Url: string,", response)
        self.assertIn("h7/net_too_large", " ".join(block("net/Net.d.luau", "declare extern type Net with")))
        # v1 parity: http.rs takes HEAD too.
        self.assertIn("GET, POST, PUT, PATCH, DELETE or HEAD", rust)
        self.assertIn('Method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?,', request)
        self.assertIn("A HEAD response has an empty Body.", request)

    def test_net_redirects_and_secrets_match_v1(self):
        tests = (ROOT / "server" / "h7-server" / "src" / "net" / "tests.rs").read_text(encoding="utf-8")
        for name in ("fn a_redirect_to_another_origin_drops_credentials_and_secrets()",
                     "fn a_redirect_within_the_origin_keeps_credentials()", "fn a_secret_goes_only_to_its_hosts()"):
            self.assertIn(name, tests)
        self.assertIn('assert_eq!(error.code, "h7/perm_denied");', tests)
        text = (APIS / "net" / "Net.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        for words in ("A redirect to another origin drops the Authorization, Cookie and Secret headers",
                      "a redirect within the same origin keeps them"):
            self.assertIn(words, header)
        errors = " ".join(line.strip().removeprefix("--- ") for line in block("net/Net.d.luau", "declare extern type Net with"))
        self.assertIn("h7/perm_denied for a Secret sent to a host outside its setting's hosts", errors)

    def test_notify_states_v1_limits(self):
        # v1: 6 notes per plugin a minute; title and body cut to 120 and 400
        # characters with an ellipsis; control characters but newline and
        # tab dropped.
        server = (ROOT / "server" / "h7-server" / "src" / "notify.rs").read_text(encoding="utf-8")
        for words in ("const BURST: usize = 6;", "const WINDOW: Duration = Duration::from_secs(60);"):
            self.assertIn(words, server)
        lib = (ROOT / "server" / "h7-notify" / "src" / "lib.rs").read_text(encoding="utf-8")
        for words in ("pub const MAX_TITLE: usize = 120;", "pub const MAX_BODY: usize = 400;",
                      "!c.is_control() || *c == '\\n' || *c == '\\t'", "cut.push('\u2026');"):
            self.assertIn(words, lib)
        text = (APIS / "notify" / "Notify.d.luau").read_text(encoding="utf-8")
        header = " ".join(line.removeprefix("--").strip() for line in text[:text.index("--- @since")].splitlines())
        for words in ("Each plugin may send at most 6 notes a minute (60 s); one more fails with h7/too_many.",
                      "H7 drops control characters but newline and tab, and cuts a title longer than 120 "
                      "characters or a body longer than 400 to that length, the last one an ellipsis."):
            self.assertIn(words, header)

    def test_mocks_can_stub_failures(self):
        # A plugin must handle a missing gh or a dead host; tests must be
        # able to drive those paths.
        text = (APIS / "_test" / "H7Test.d.luau").read_text(encoding="utf-8")
        flat = " ".join(line.strip().removeprefix("--- ") for line in text.splitlines())
        for words in ("result: RunResult | H7Error | (RunSpec) -> RunResult | H7Error ) -> (),",
                      "An unstubbed program fails with h7/exec_not_found.",
                      "Exec:Has is true only for a stubbed program whose stub is not h7/exec_not_found.",
                      "response: { Status: number, Body: string, Headers: { [string]: string }? } | H7Error,",
                      'method: ("GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD")?',
                      "An unstubbed url fails with h7/net_failed."):
            self.assertIn(words, flat)

    def test_index_documents_every_service_toml_key(self):
        # apigen reads the apis.toml comment as the service.toml schema.
        text = (APIS / "apis.toml").read_text(encoding="utf-8")
        start = text.index("#   [params.<name>]")
        params = text[start:text.index("# The prompt line", start)]
        for key in apis_bundle.PARAM_KEYS:
            self.assertIn(key, params, key)
        # The probe denies a bare service key; the harness documents it.
        self.assertIn('harness:Deny("net")', apis_bundle.probe_test())
        harness = " ".join(line.strip().removeprefix("--- ") for line in block("_test/H7Test.d.luau", "declare extern type H7TestHarness with"))
        self.assertIn('A bare service key ("net") refuses the whole service', harness)
        self.assertIn('A bare service key ("net") means the service itself and every scope of it the manifest declares', harness)

    def test_each_test_only_name_is_probed(self):
        # A leaked describe would pass a probe that only looks for H7Test.
        probes = dict(apis_bundle.test_only_probes(APIS))
        # The harness inventory, written out here rather than read from
        # _test: a name moved to _shared drops out of the probes and of
        # this list's match, so the move is caught.
        self.assertEqual(sorted(probes), sorted([
            "ClipboardMock",
            "describe", "it", "beforeEach", "expect", "H7Test",
            "WorkspaceMock",
            "Expectation", "FakeSessionSpec", "FakeSession", "FakeSubagent", "FakeWindow", "FakeClock",
            "ModelMock", "ExecMock", "NetMock", "GitMock", "ChatMock", "ThemeMock", "BackendsMock", "HistoryMock",
            "PluginsMock", "AgentsMock",
            "PresenceMock", "FakeApprovalSpec", "H7TestHarness",
        ]))
        for name in ("describe", "it", "beforeEach", "expect", "H7Test"):
            self.assertEqual(probes[name], f"--!strict\nlocal _ = {name}\n")
        for name in ("H7TestHarness", "FakeWindow", "Expectation"):
            self.assertEqual(probes[name], f"--!strict\nlocal _: {name}? = nil\n")
        self.assertNotIn("Session", probes)


if __name__ == "__main__":
    unittest.main()
