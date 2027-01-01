//! List properties: the server writes the whole list on every change
//! (client parity: no partial merges).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::Address;
use h7_statetree::schema::{Lifetime, NodeType, NodeTypes, PropDef, Visibility};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::StateTree;
use h7_statetree::{Value, ValueKind};

static SHELF_PROPS: [PropDef; 1] = [PropDef {
    name: "items",
    n: 1,
    kind: ValueKind::List,
    visibility: Visibility::Replicated,
    coalesce: false,
}];

static SHELF: NodeType = NodeType {
    name: "Shelf",
    kind: "shelf",
    visibility: Visibility::Replicated,
    lifetime: Lifetime::Derived,
    props: &SHELF_PROPS,
};

fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::Str((*s).to_owned())).collect())
}

#[test]
fn a_list_property_write_replaces_the_whole_list() {
    let mut tree = StateTree::new(NodeTypes::new(&[&SHELF]).unwrap());
    let shelf: Address = "h7://you/laptop/shelf/main".parse().unwrap();
    tree.set(&shelf, "items", list(&["a", "b", "c"]), None)
        .unwrap();
    tree.set(&shelf, "items", list(&["d"]), None).unwrap();
    assert_eq!(tree.get(&shelf, "items"), Some(&list(&["d"])));
}
