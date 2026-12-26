//! The `ActorStore` contract run against the kernel's own fake. h7-store
//! runs the same suite against the real store.

h7_kernel::actor_store_contract!(h7_kernel::testing::fake_store());
