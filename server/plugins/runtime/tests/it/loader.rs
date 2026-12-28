#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;

use h7_plugins_runtime::loader;
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};

#[test]
fn init_runs_and_require_loads_a_sibling_once() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(
        src.join("init.luau"),
        "local a = require('./a'); local b = require('./a'); Same = a == b; Value = a.x",
    )
    .unwrap();
    fs::write(
        src.join("a.luau"),
        "Loads = (Loads or 0) + 1; return { x = 7 }",
    )
    .unwrap();
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    vm.run(Entry::Load, |lua| loader::load(lua, &src)).unwrap();
    let (same, value, loads): (bool, i64, i64) = vm
        .run(Entry::Event, |lua| {
            lua.load("return Same, Value, Loads").eval()
        })
        .unwrap();
    assert_eq!((same, value, loads), (true, 7, 1));
}

#[test]
fn a_require_cycle_and_a_path_outside_src_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("init.luau"), "require('./a')").unwrap();
    fs::write(src.join("a.luau"), "require('./b')").unwrap();
    fs::write(src.join("b.luau"), "require('./a')").unwrap();
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let err = vm
        .run(Entry::Load, |lua| loader::load(lua, &src))
        .unwrap_err();
    assert!(err.to_string().contains("cycle"), "{err}");
    fs::write(src.join("init.luau"), "require('../secret')").unwrap();
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let err = vm
        .run(Entry::Load, |lua| loader::load(lua, &src))
        .unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument"), "{err}");
}

#[test]
fn an_error_names_the_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("init.luau"), "\n\nerror('boom')").unwrap();
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let err = vm
        .run(Entry::Load, |lua| loader::load(lua, &src))
        .unwrap_err();
    assert!(err.to_string().contains("src/init.luau:3"), "{err}");
}

#[test]
fn every_spelling_of_one_file_is_one_module() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(
        src.join("init.luau"),
        "local a = require('./sub/a'); local b = require('./sub/./a'); \
         local c = require('./sub//a.luau'); Same = a == b and b == c",
    )
    .unwrap();
    fs::write(
        src.join("sub").join("a.luau"),
        "Loads = (Loads or 0) + 1; return {}",
    )
    .unwrap();
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    vm.run(Entry::Load, |lua| loader::load(lua, &src)).unwrap();
    let (same, loads): (bool, i64) = vm
        .run(Entry::Event, |lua| lua.load("return Same, Loads").eval())
        .unwrap();
    assert_eq!((same, loads), (true, 1));
}
