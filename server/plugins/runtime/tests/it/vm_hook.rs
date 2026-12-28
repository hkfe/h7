#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_plugins_runtime::rt::{Budgets, Entry, Pool, Vm, VmConfig};

#[test]
fn get_service_is_the_hooks_function() {
    let config = VmConfig::new(Budgets::default()).with_get_service(Arc::new(|lua: &mlua::Lua| {
        lua.create_function(|_, (_this, name): (mlua::Value, String)| Ok(format!("svc:{name}")))
    }));
    let mut vm = Vm::new("p", config).unwrap();
    let got: String = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:GetService('Git')").eval()
        })
        .unwrap();
    assert_eq!(got, "svc:Git");
}

#[test]
fn without_a_hook_there_is_no_get_service() {
    let mut vm = Vm::new("p", VmConfig::new(Budgets::default())).unwrap();
    let missing: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7.GetService == nil").eval()
        })
        .unwrap();
    assert!(missing);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_answer_can_be_awaited() {
    let pool = Pool::new(1);
    let vm = pool.spawn("p", VmConfig::new(Budgets::default())).unwrap();
    vm.exec(Entry::Load, "init.luau", "x = 41")
        .await
        .unwrap()
        .unwrap();
    let x: i64 = vm
        .run(Entry::Event, |lua| lua.load("return x + 1").eval())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(x, 42);
}
