-- The checks that run before any git call. The git flows (new, merge, rm, clean) are tested in
-- crates/h7-plugin/tests/first_party_worktree.rs, which can make repositories.

local function refused(s, args, needle)
    local e = t.fails(function()
        t.command(s, "wt", args)
    end)
    t.ok(string.find(e.message, needle, 1, true), "/wt " .. args .. ": " .. tostring(e.message))
end

t.test("names are checked before anything else", function()
    local s = t.session()
    refused(s, "new", "usage: /wt new")
    for _, bad in { "../up", "Upper", "-flag", ".hidden", "a/b", "a..b", "x.lock", string.rep("a", 49) } do
        refused(s, "new " .. bad, "is not a worktree name")
    end
    refused(s, "merge", "usage: /wt merge")
    refused(s, "rm", "usage: /wt rm")
    refused(s, "rm ../x", "is not a worktree name")
    refused(s, "switch ..", "is not a worktree name")
end)

t.test("options are checked", function()
    local s = t.session()
    refused(s, "new a --from", "--from needs")
    refused(s, "new a --backend", "--backend needs")
    refused(s, "new a --wild", "unknown option --wild")
    refused(s, "merge a --squash", "unknown option --squash")
    refused(s, "rm a --hard", "unknown option --hard")
end)

t.test("outside a repository every action says so", function()
    local s = t.session()
    for _, args in { "new a", "list", "", "switch a", "merge a", "rm a", "clean" } do
        refused(s, args, "not a git repository")
    end
end)
