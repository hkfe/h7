//! The server-side view tree (0.5 design 6.4, 6.5, ported): the differ, the
//! per surface trees and the recompute limit. Random trees check
//! that applying the diff of two trees to the first gives the second.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::{Duration, Instant};

use h7_plugins_runtime::view::{
    Change, FRAME, MAX_DEPTH, Node, NodeError, Op, OpError, RECOMPUTES_PER_SECOND, Recompute,
    RecomputeLimit, Views, apply, apply_op, diff,
};
use proptest::prelude::*;
use serde_json::{Value, json};

fn text(key: &str) -> Node {
    Node::new("Text").key(key).prop("text", json!(key))
}

fn list(keys: &[&str]) -> Node {
    keys.iter()
        .fold(Node::new("List"), |list, key| list.child(text(key)))
}

fn node(v: Value) -> Node {
    Node::from_json(&v).unwrap()
}

fn patched(old: &Node, ops: &[Op]) -> Node {
    let mut tree = old.clone();
    for op in ops {
        apply_op(&mut tree, op).unwrap_or_else(|e| panic!("{op:?} does not fit: {e}"));
    }
    tree
}

fn check(old: &Node, new: &Node) -> Vec<Op> {
    let ops = diff(old, new);
    assert_eq!(&patched(old, &ops), new, "ops: {ops:?}");
    ops
}

#[test]
fn the_same_tree_needs_no_ops() {
    let tree = list(&["a", "b", "c"]).prop("gap", json!(1));
    assert!(diff(&tree, &tree.clone()).is_empty());
}

#[test]
fn a_changed_prop_is_one_set_and_a_dropped_one_is_null() {
    let old = Node::new("Text")
        .prop("text", json!("main"))
        .prop("bold", json!(true));
    let new = Node::new("Text")
        .prop("text", json!("main ●3"))
        .prop("dim", json!(true));
    let ops = check(&old, &new);
    let props = [
        ("bold".to_string(), Value::Null),
        ("dim".to_string(), json!(true)),
        ("text".to_string(), json!("main ●3")),
    ];
    assert_eq!(
        ops,
        [Op::Set {
            path: vec![],
            props: props.into()
        }]
    );
}

#[test]
fn a_prop_set_to_null_counts_as_no_prop() {
    let old = Node::new("Text").prop("text", json!("a"));
    let new = Node::new("Text")
        .prop("text", json!("a"))
        .prop("bold", Value::Null);
    assert!(diff(&old, &new).is_empty());
}

#[test]
fn another_component_or_key_replaces_the_node() {
    let old = Node::new("Column").child(text("a"));
    let new = Node::new("Column").child(Node::new("Badge").key("a"));
    assert_eq!(
        check(&old, &new),
        [Op::Replace {
            path: vec![0],
            node: Node::new("Badge").key("a")
        }]
    );
    let root = Node::new("Row");
    assert_eq!(
        check(&old, &root),
        [Op::Replace {
            path: vec![],
            node: root.clone()
        }]
    );
}

#[test]
fn one_child_moved_is_one_move() {
    // The longest run in order (b, c, d) stays; only `a` moves.
    let ops = check(&list(&["a", "b", "c", "d"]), &list(&["b", "c", "d", "a"]));
    assert_eq!(
        ops,
        [Op::Move {
            path: vec![],
            from: 0,
            to: 3
        }]
    );
    let ops = check(&list(&["a", "b", "c", "d"]), &list(&["d", "a", "b", "c"]));
    assert_eq!(
        ops,
        [Op::Move {
            path: vec![],
            from: 3,
            to: 0
        }]
    );
}

#[test]
fn a_reversed_list_moves_all_but_one() {
    let ops = check(
        &list(&["a", "b", "c", "d", "e"]),
        &list(&["e", "d", "c", "b", "a"]),
    );
    assert_eq!(ops.len(), 4);
    assert!(ops.iter().all(|op| matches!(op, Op::Move { .. })));
}

#[test]
fn keyed_children_keep_their_nodes_across_inserts_and_removes() {
    let old = list(&["a", "b", "c"]);
    let new = list(&["x", "a", "c", "y"]);
    let ops = check(&old, &new);
    let inserts = ops
        .iter()
        .filter(|op| matches!(op, Op::Insert { .. }))
        .count();
    let removes = ops
        .iter()
        .filter(|op| matches!(op, Op::Remove { .. }))
        .count();
    assert_eq!((inserts, removes, ops.len()), (2, 1, 3), "ops: {ops:?}");
}

#[test]
fn appending_to_a_long_list_is_one_insert() {
    let keys: Vec<String> = (0..10_000).map(|i| format!("k{i}")).collect();
    let mut refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let old = list(&refs);
    refs.push("new");
    let new = list(&refs);
    assert_eq!(
        check(&old, &new),
        [Op::Insert {
            path: vec![],
            index: 10_000,
            node: text("new")
        }]
    );
}

#[test]
fn moving_one_child_in_a_long_list_is_one_move() {
    let keys: Vec<String> = (0..10_000).map(|i| format!("k{i}")).collect();
    let mut refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let old = list(&refs);
    let last = refs.pop().unwrap();
    refs.insert(0, last);
    let new = list(&refs);
    assert_eq!(
        check(&old, &new),
        [Op::Move {
            path: vec![],
            from: 9_999,
            to: 0
        }]
    );
}

#[test]
fn a_child_changes_in_place_at_its_new_index() {
    let old = list(&["a", "b"]);
    let mut new = list(&["b", "a"]);
    new.c[0].p.insert("text".into(), json!("B"));
    let ops = check(&old, &new);
    assert!(ops.contains(&Op::Set {
        path: vec![0],
        props: [("text".to_string(), json!("B"))].into()
    }));
}

#[test]
fn unkeyed_children_match_by_position_and_duplicate_keys_still_diff() {
    let old = Node::new("Row")
        .child(Node::new("Text").prop("text", json!("1")))
        .child(text("k"))
        .child(text("k"))
        .child(Node::new("Text").prop("text", json!("2")));
    let new = Node::new("Row")
        .child(text("k"))
        .child(Node::new("Text").prop("text", json!("one")))
        .child(text("k"))
        .child(text("k"));
    check(&old, &new);
}

#[test]
fn views_mount_patch_and_unmount_per_surface() {
    let mut views = Views::new();
    let a = node(json!({"t": "text", "p": {"text": "a"}}));
    let b = node(json!({"t": "text", "p": {"text": "b"}}));
    assert!(matches!(
        views.render("git/branch", Some(a.clone())),
        Some(Change::Mount(_))
    ));
    assert_eq!(views.render("git/branch", Some(a.clone())), None);
    match views.render("git/branch", Some(b.clone())) {
        Some(Change::Patch(ops)) => assert_eq!(patched(&a, &ops), b),
        other => panic!("expected a patch, got {other:?}"),
    }
    assert_eq!(views.tree("git/branch"), Some(&b));
    assert_eq!(views.render("git/branch", None), Some(Change::Unmount));
    assert_eq!(views.render("git/branch", None), None);
    assert_eq!(views.tree("git/branch"), None);
}

#[test]
fn clear_drops_every_surface_and_names_them() {
    let mut views = Views::new();
    let a = node(json!({"t": "text", "p": {"text": "a"}}));
    views.render("s1", Some(a.clone()));
    views.render("s2", Some(a));
    assert_eq!(views.surfaces(), ["s1", "s2"]);
    assert_eq!(views.clear(), ["s1", "s2"]);
    assert!(views.surfaces().is_empty());
}

#[test]
fn a_node_round_trips_through_json() {
    let v = json!({"t": "list", "k": "x", "p": {"items": [1, 2]}, "c": [{"t": "text", "p": {"text": "a"}, "c": []}]});
    let n = Node::from_json(&v).unwrap();
    assert_eq!(n.to_json(), v);
    let err = |v: Value| Node::from_json(&v).unwrap_err().to_string();
    assert_eq!(err(json!({"p": {}})), "a view node needs a string t");
    assert_eq!(err(json!({"t": 1})), "a view node needs a string t");
    assert_eq!(err(json!("text")), "a view node is an object");
    assert_eq!(
        err(json!({"t": "x", "p": 1})),
        "a view node's p is an object"
    );
    assert_eq!(err(json!({"t": "x", "c": 1})), "a view node's c is a list");
    assert_eq!(
        err(json!({"t": "x", "c": [{"t": "y", "c": [1]}]})),
        "a view node is an object"
    );
}

#[test]
fn a_key_that_is_not_a_string_is_an_error() {
    let err = |v: Value| Node::from_json(&v).unwrap_err().to_string();
    assert_eq!(
        err(json!({"t": "x", "k": 5})),
        "a view node's k is a string"
    );
    assert_eq!(
        err(json!({"t": "x", "k": true})),
        "a view node's k is a string"
    );
    assert_eq!(
        err(json!({"t": "x", "c": [{"t": "y", "k": ["a"]}]})),
        "a view node's k is a string"
    );
    assert_eq!(node(json!({"t": "x", "k": null})).k, None);
    assert_eq!(node(json!({"t": "x", "k": "a"})).k.as_deref(), Some("a"));
}

/// A chain of `depth` nested nodes, built without recursion (serde_json's
/// parser would stop at 128 levels; a `Value` built in code has no limit).
/// Not with `json!`: it would serialize the inner value again each level.
fn chain(depth: usize) -> Value {
    let boxed = |c: Vec<Value>| {
        let mut m = serde_json::Map::new();
        m.insert("t".into(), Value::from("box"));
        m.insert("c".into(), Value::Array(c));
        Value::Object(m)
    };
    let mut v = boxed(Vec::new());
    for _ in 1..depth {
        v = boxed(vec![v]);
    }
    v
}

#[test]
fn a_tree_deeper_than_the_limit_is_refused() {
    assert!(Node::from_json(&chain(MAX_DEPTH)).is_ok());
    let deep = chain(MAX_DEPTH + 1);
    assert_eq!(Node::from_json(&deep).unwrap_err(), NodeError::TooDeep);
    assert_eq!(
        NodeError::TooDeep.to_string(),
        format!("a view node is nested deeper than {MAX_DEPTH}")
    );
    // Far past the limit, the refusal comes before any stack trouble:
    // without it, walking 100 000 levels would overflow this stack.
    let refused = std::thread::Builder::new()
        .name("deep-view".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let very_deep = chain(100_000);
            let refused = Node::from_json(&very_deep).is_err();
            // serde_json drops a Value recursively; leak this one.
            std::mem::forget(very_deep);
            refused
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(refused);
}

#[test]
fn apply_runs_a_whole_patch_or_none_of_it() {
    let old = list(&["a", "b"]);
    let new = list(&["b", "c", "a"]);
    let ops = diff(&old, &new);
    let mut tree = old.clone();
    apply(&mut tree, &ops).unwrap();
    assert_eq!(tree, new);

    // The first op fits, the second does not: nothing changes.
    let bad = [Op::Remove { path: vec![0] }, Op::Remove { path: vec![5] }];
    let mut tree = old.clone();
    assert_eq!(
        apply(&mut tree, &bad),
        Err(OpError::NoNode { path: vec![5] })
    );
    assert_eq!(tree, old);

    // One bad op alone leaves the tree as it was, too.
    let mut tree = old.clone();
    assert!(apply(&mut tree, &[Op::Remove { path: vec![] }]).is_err());
    assert_eq!(tree, old);

    let mut tree = old.clone();
    apply(&mut tree, &[]).unwrap();
    assert_eq!(tree, old);
}

#[test]
fn a_render_that_only_adds_null_props_keeps_the_new_tree() {
    let mut views = Views::new();
    let a = node(json!({"t": "text", "p": {"a": 1}}));
    let b = node(json!({"t": "text", "p": {"a": 1, "b": null}}));
    views.render("s", Some(a));
    assert_eq!(views.render("s", Some(b.clone())), None);
    assert_eq!(views.tree("s"), Some(&b));
}

#[test]
fn recomputes_above_the_limit_coalesce_to_the_next_frame() {
    let start = Instant::now();
    let mut limit = RecomputeLimit::default();
    for _ in 0..RECOMPUTES_PER_SECOND {
        assert_eq!(limit.request(start), Recompute::Now);
    }
    let at = start + FRAME;
    assert_eq!(limit.request(start), Recompute::At(at));
    // Changes before that frame join the one already queued.
    assert_eq!(
        limit.request(start + Duration::from_millis(5)),
        Recompute::Queued
    );
    assert!(!limit.due(start + Duration::from_millis(10)));
    assert!(limit.due(at));
    assert!(!limit.due(at));
    // Still above the limit: the next one waits a frame again.
    let later = at + Duration::from_millis(1);
    assert_eq!(limit.request(later), Recompute::At(later + FRAME));
    // A second later the window has room again.
    let fresh = start + Duration::from_secs(1) + FRAME * 2;
    assert!(limit.due(fresh));
    assert_eq!(limit.request(fresh), Recompute::Now);
}

// Random trees: small alphabets so that the two trees share keys,
// components and props, and some keys repeat.

fn leaf() -> impl Strategy<Value = Node> {
    (
        prop::sample::select(vec!["Text", "Badge", "Spacer"]),
        prop::option::of(prop::sample::select(vec!["a", "b", "c", "d", "e", "f"])),
        prop::collection::btree_map(
            prop::sample::select(vec!["text", "bold", "color"]),
            prop::sample::select(vec![json!("x"), json!("y"), json!(true), json!(1)]),
            0..3,
        ),
    )
        .prop_map(|(t, k, p)| {
            let mut node = Node::new(t);
            node.k = k.map(str::to_string);
            node.p = p.into_iter().map(|(n, v)| (n.to_string(), v)).collect();
            node
        })
}

fn tree() -> impl Strategy<Value = Node> {
    leaf().prop_recursive(4, 48, 8, |inner| {
        (leaf(), prop::collection::vec(inner, 0..8)).prop_map(|(mut node, c)| {
            node.t = if node.t == "Text" { "Row" } else { "Column" }.to_string();
            node.c = c;
            node
        })
    })
}

/// One change to a tree, at a node picked by `at` among its nodes.
#[derive(Debug, Clone)]
enum Mutation {
    Insert(usize, usize, Node),
    Remove(usize, usize),
    Move(usize, usize, usize),
    Shuffle(usize, u64),
    SetProp(usize, &'static str, Value),
    DropProp(usize, &'static str),
    Component(usize),
}

fn mutation() -> impl Strategy<Value = Mutation> {
    let i = || 0..64usize;
    let name = || prop::sample::select(vec!["text", "bold", "color"]);
    prop_oneof![
        (i(), i(), tree()).prop_map(|(a, b, n)| Mutation::Insert(a, b, n)),
        (i(), i()).prop_map(|(a, b)| Mutation::Remove(a, b)),
        (i(), i(), i()).prop_map(|(a, b, c)| Mutation::Move(a, b, c)),
        (i(), any::<u64>()).prop_map(|(a, s)| Mutation::Shuffle(a, s)),
        (
            i(),
            name(),
            prop::sample::select(vec![json!("z"), json!(false), json!(2)])
        )
            .prop_map(|(a, n, v)| Mutation::SetProp(a, n, v)),
        (i(), name()).prop_map(|(a, n)| Mutation::DropProp(a, n)),
        i().prop_map(Mutation::Component),
    ]
}

fn count(node: &Node) -> usize {
    1 + node.c.iter().map(count).sum::<usize>()
}

/// The `n`th node in pre-order, `n` taken modulo the number of nodes.
fn nth(node: &mut Node, n: usize) -> &mut Node {
    let mut n = n % count(node);
    let mut at = node;
    while n > 0 {
        n -= 1;
        let mut next = None;
        for (i, child) in at.c.iter().enumerate() {
            let size = count(child);
            if n < size {
                next = Some(i);
                break;
            }
            n -= size;
        }
        at = &mut at.c[next.expect("n is within the tree")];
    }
    at
}

fn mutate(tree: &mut Node, m: &Mutation) {
    match m {
        Mutation::Insert(at, i, node) => {
            let parent = nth(tree, *at);
            let i = i % (parent.c.len() + 1);
            parent.c.insert(i, node.clone());
        }
        Mutation::Remove(at, i) => {
            let parent = nth(tree, *at);
            if !parent.c.is_empty() {
                let i = i % parent.c.len();
                parent.c.remove(i);
            }
        }
        Mutation::Move(at, from, to) => {
            let parent = nth(tree, *at);
            if !parent.c.is_empty() {
                let len = parent.c.len();
                let child = parent.c.remove(from % len);
                parent.c.insert(to % len, child);
            }
        }
        Mutation::Shuffle(at, seed) => {
            let parent = nth(tree, *at);
            let mut s = *seed | 1;
            for i in (1..parent.c.len()).rev() {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                parent.c.swap(i, (s % (i as u64 + 1)) as usize);
            }
        }
        Mutation::SetProp(at, name, value) => {
            nth(tree, *at).p.insert(name.to_string(), value.clone());
        }
        Mutation::DropProp(at, name) => {
            nth(tree, *at).p.remove(*name);
        }
        Mutation::Component(at) => {
            let node = nth(tree, *at);
            node.t = format!("{}2", node.t);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn a_mutated_tree_diffs_back(
        old in tree(),
        mutations in prop::collection::vec(mutation(), 1..8),
    ) {
        let mut new = old.clone();
        for m in &mutations {
            mutate(&mut new, m);
        }
        let ops = diff(&old, &new);
        let mut tree = old.clone();
        for op in &ops {
            prop_assert!(apply_op(&mut tree, op).is_ok(), "{op:?} does not fit; ops: {ops:?}");
        }
        prop_assert_eq!(&tree, &new);
        let mut whole = old.clone();
        prop_assert!(apply(&mut whole, &ops).is_ok(), "ops: {ops:?}");
        prop_assert_eq!(whole, new);
    }

    #[test]
    fn any_two_trees_diff(old in tree(), new in tree()) {
        let ops = diff(&old, &new);
        let mut tree = old.clone();
        for op in &ops {
            prop_assert!(apply_op(&mut tree, op).is_ok(), "{op:?} does not fit; ops: {ops:?}");
        }
        prop_assert_eq!(&tree, &new);
        let mut whole = old.clone();
        prop_assert!(apply(&mut whole, &ops).is_ok(), "ops: {ops:?}");
        prop_assert_eq!(whole, new);
    }

    #[test]
    fn a_reorder_moves_only_what_is_out_of_order(
        perm in Just((0..12usize).collect::<Vec<_>>()).prop_shuffle(),
    ) {
        let keys: Vec<String> = (0..12).map(|i| i.to_string()).collect();
        let old = keys.iter().fold(Node::new("List"), |l, k| l.child(text(k)));
        let new = perm.iter().fold(Node::new("List"), |l, &i| l.child(text(&keys[i])));
        let ops = diff(&old, &new);
        // At most the children outside the longest run kept in order move.
        let longest = longest_increasing(&perm);
        prop_assert!(ops.len() <= perm.len() - longest, "ops: {ops:?}");
        let moves_only = ops.iter().all(|op| matches!(op, Op::Move { .. }));
        prop_assert!(moves_only, "ops: {:?}", ops);
        let mut tree = old.clone();
        apply(&mut tree, &ops).unwrap();
        prop_assert_eq!(tree, new);
    }
}

fn longest_increasing(xs: &[usize]) -> usize {
    let mut best = vec![1; xs.len()];
    for i in 0..xs.len() {
        for j in 0..i {
            if xs[j] < xs[i] {
                best[i] = best[i].max(best[j] + 1);
            }
        }
    }
    best.into_iter().max().unwrap_or(0)
}
