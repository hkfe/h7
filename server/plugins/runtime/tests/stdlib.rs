//! The library calls a budget cannot stop (h7_plugins_runtime::stdlib): the plain
//! `string.find` and `string.split` search in linear time and answer as
//! Luau's own do, `table.sort` without a comparator stops at the budget,
//! and a conversion to JSON refuses a table too big to walk.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use h7_plugins_runtime::glue::{JSON_ENTRIES, Json, JsonObject};
use h7_plugins_runtime::rt::{Budgets, Entry, Fault, Vm, VmConfig};
use h7_plugins_runtime::stdlib::harden;
use mlua::{FromLua, Lua, Value};

/// Runs every `string.find` and `string.split` case and gives one line
/// per call: the count of results, then each, or the error.
const CASES: &str = r#"
local NIL = {}
local function arg(v) if v == NIL then return nil end return v end
local texts = {"", "a", "ab", "aab", "abab", "a.b", "%a", "aaaa", "ba\0ab", "xaxbxab", 12345}
local needles = {"", "a", "b", "ab", "aa", "ba", "a.", ".", "%a", "(a)", "a)", "\0a", "abab",
    "aaaaa", "[a]", "^a", "b$", "a-", "%", 3, NIL}
local inits = {NIL, -100, -10, -3, -1, 0, 1, 2, 3, 5, 6, 10, 2.7, -1.5, -2.5, 0.5, "2", " 3 ", "2.9", "0x2", "x", true}
local plains = {NIL, false, true, 0}
local seps = {NIL, "", ",", "a", "ab", "aa", "aba", "\0a", "xab", "ba", 5, true}
local out = {}
local function show(r)
    local parts = {tostring(r.n)}
    for k = 1, r.n do
        local v = r[k]
        if type(v) == "table" then
            v = #v .. "{" .. table.concat(v, "|") .. "}"
        end
        parts[#parts + 1] = tostring(v)
    end
    out[#out + 1] = table.concat(parts, ",")
end
for _, s in texts do
    for _, p in needles do
        for _, i in inits do
            for _, plain in plains do
                show(table.pack(pcall(string.find, s, arg(p), arg(i), arg(plain))))
            end
        end
        if type(s) == "string" and type(p) == "string" then
            show(table.pack(pcall(function() return s:find(p) end)))
            show(table.pack(pcall(function() return s:find(p, 2, true) end)))
        end
    end
    for _, sep in seps do
        show(table.pack(pcall(string.split, s, arg(sep))))
    end
end
show(table.pack(pcall(string.find)))
show(table.pack(pcall(string.split)))
show(table.pack(pcall(function() return string.find() end)))
show(table.pack(pcall(function() return string.find("a") end)))
show(table.pack(pcall(function() return ("abc"):find("b", 1, true, "extra") end)))
show(table.pack(pcall(function() return ("abc"):split() end)))
show(table.pack(pcall(function() return string.find("a", "%") end)))
show(table.pack(pcall(function() return ("a"):find({}) end)))
show(table.pack(pcall(function() return string.find("abc", "b", "x", true) end)))
show(table.pack(pcall(function() return string.split("abc", {}) end)))
show(table.pack(pcall(function() return string.split(nil, "ab") end)))
local mt = {__lt = function(a, b) return a.v < b.v end}
local bad = {__lt = function() error("no order") end}
local sorts = {
    function() local t = {3, 1, 2} table.sort(t) return t end,
    function() local t = {"b", "a"} table.sort(t) return t end,
    function() local t = {3, 1, 2} table.sort(t, function(a, b) return a > b end) return t end,
    function() local t = {setmetatable({v = 2}, mt), setmetatable({v = 1}, mt)} table.sort(t) return {t[1].v, t[2].v} end,
    function() table.sort({1, "x"}) end,
    function() table.sort({1, {}}) end,
    function() table.sort({1, nil, 3}) end,
    function() table.sort(nil) end,
    function() table.sort() end,
    function() table.sort(5, nil) end,
    function() table.sort({2, 1}, 5) end,
    function() table.sort({3, 1, 2}, function() error("boom") end) end,
    function() table.sort({3, 1, 2}, function() error("boom", 0) end) end,
    function() table.sort({setmetatable({}, bad), setmetatable({}, bad)}) end,
    function() local t = table.create(100, 1) table.sort(t, function() return true end) end,
    function() table.sort(table.freeze({2, 1})) end,
}
for _, f in sorts do
    show(table.pack(pcall(f)))
    show(table.pack(pcall(table.sort, f)))
end
return table.concat(out, "\n")
"#;

#[test]
fn find_split_and_sort_answer_as_luau_does() {
    let plain = Lua::new();
    let hardened = Lua::new();
    harden(&hardened).unwrap();
    let want: String = plain.load(CASES).set_name("=cases").eval().unwrap();
    let got: String = hardened.load(CASES).set_name("=cases").eval().unwrap();
    assert!(want.lines().count() > 5000, "{}", want.lines().count());
    for (n, (want, got)) in want.lines().zip(got.lines()).enumerate() {
        assert_eq!(got, want, "case {n}");
    }
    assert_eq!(got.lines().count(), want.lines().count());
}

#[test]
fn sort_without_a_comparator_sorts_as_luau_does() {
    let lua = Lua::new();
    harden(&lua).unwrap();
    let sorted: String = lua
        .load(
            r#"
            local n = {5, 3, 9, 1, 1, -2, 7.5}
            table.sort(n)
            local s = {"b", "a", "c", "ab"}
            table.sort(s)
            local mt = {__lt = function(a, b) return a.v < b.v end}
            local m = {setmetatable({v = 2}, mt), setmetatable({v = 1}, mt)}
            table.sort(m)
            local d = {1, 3, 2}
            table.sort(d, function(a, b) return a > b end)
            local ok, err = pcall(table.sort, {1, "x"})
            local bad = pcall(table.sort, {2, 1}, 5)
            return table.concat(n, " ") .. ";" .. table.concat(s, " ") .. ";"
                .. m[1].v .. m[2].v .. ";" .. table.concat(d, " ") .. ";"
                .. tostring(ok) .. ";" .. tostring(string.find(tostring(err), "attempt to compare", 1, true) ~= nil)
                .. ";" .. tostring(bad)
            "#,
        )
        .eval()
        .unwrap();
    assert_eq!(
        sorted,
        "-2 1 1 3 5 7.5 9;a ab b c;12;3 2 1;false;true;false"
    );
}

/// Before: one plain search of a 1 MB text for a 500 KB needle took over
/// 5 s on a 200 ms budget, and froze every plugin on the worker. Now each
/// call ends long before the budget, so the entry answers instead of
/// timing out.
#[test]
fn a_worst_case_plain_search_ends_within_the_budget() {
    let mut vm = Vm::new("evil", VmConfig::new(Budgets::default())).unwrap();
    vm.exec(
        Entry::Load,
        "init.luau",
        "H = string.rep('a', 1000000) N = string.rep('a', 500000) .. 'b'",
    )
    .unwrap();
    for attack in [
        "return tostring(string.find(H, N, 1, true))",
        "return tostring(string.find(H, N))",
        "return tostring(H:find(N, -700000, 1))",
        "return tostring(H:find(N, 1.5, true))",
        "return tostring(H:find(N, '1', true))",
        "return tostring(#H:split(N))",
        "return tostring(#string.split(H, N .. 'b'))",
    ] {
        let source = attack.to_string();
        let got = vm.run(Entry::Event, move |lua| lua.load(source).eval::<String>());
        assert!(
            matches!(got.as_deref(), Ok("nil" | "1")),
            "{attack}: {got:?}"
        );
    }
}

/// Before: `table.sort(T)` on millions of numbers ran in C to its end,
/// seconds past the budget, and only then timed out. Now the budget
/// stops it partway: the table is left unsorted.
#[test]
fn sort_without_a_comparator_stops_at_the_budget() {
    let mut budgets = Budgets::scaled(100);
    budgets.load = Duration::from_secs(30);
    budgets.heap = 256 << 20;
    let mut vm = Vm::new("evil", VmConfig::new(budgets)).unwrap();
    vm.exec(
        Entry::Load,
        "init.luau",
        "T = {} for i = 1, 2000000 do T[i] = (i * 7919) % 1000003 end",
    )
    .unwrap();
    let sort = vm.run(Entry::Event, |lua| lua.load("table.sort(T)").exec());
    assert!(matches!(sort, Err(Fault::Timeout { .. })), "{sort:?}");
    let sorted = vm.run(Entry::Load, |lua| {
        lua.load("for i = 2, #T do if T[i - 1] > T[i] then return false end end return true")
            .eval::<bool>()
    });
    assert!(matches!(sorted, Ok(false)), "{sorted:?}");
}

#[test]
fn json_conversion_refuses_too_many_entries() {
    let lua = Lua::new();
    let at_cap: Value = lua
        .load(format!(
            "return {{ k = table.create({JSON_ENTRIES} - 1, 1) }}"
        ))
        .eval()
        .unwrap();
    let object = JsonObject::from_lua(at_cap, &lua).unwrap();
    assert_eq!(object.0["k"].as_array().unwrap().len(), JSON_ENTRIES - 1);

    let over: Value = lua
        .load(format!("return {{ k = table.create({JSON_ENTRIES}, 1) }}"))
        .eval()
        .unwrap();
    let err = JsonObject::from_lua(over, &lua).unwrap_err().to_string();
    assert!(
        err.contains("h7/bad_argument") && err.contains("too many"),
        "{err}"
    );

    // A table reached twice counts twice, as the conversion walks it twice.
    let shared: Value = lua
        .load(format!(
            "local t = table.create({}, 1) return {{ t, t }}",
            JSON_ENTRIES / 2
        ))
        .eval()
        .unwrap();
    let err = Json::from_lua(shared, &lua).unwrap_err().to_string();
    assert!(err.contains("too many"), "{err}");

    // A table that holds itself still gets the conversion's own error.
    let cycle: Value = lua.load("local t = {} t.t = t return t").eval().unwrap();
    let err = Json::from_lua(cycle, &lua).unwrap_err().to_string();
    assert!(err.contains("recursive"), "{err}");
}
