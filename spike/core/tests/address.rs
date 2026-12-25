use spike_core::*;

#[test]
fn round_trips() {
    let s = "h7://you/laptop/thread/42/agent/7";
    let a: Address = s.parse().unwrap();
    assert_eq!(a.to_string(), s);
    assert_eq!(a.parent().unwrap().to_string(), "h7://you/laptop/thread/42");
    assert_eq!(a.parent().unwrap().child("agent", "7"), a);
}

#[test]
fn rejects_bad() {
    assert!("http://you/laptop/thread/1".parse::<Address>().is_err());
    assert!("h7://you/laptop/thread".parse::<Address>().is_err());
    assert!("h7://you//thread/1".parse::<Address>().is_err());
}

#[test]
fn patterns() {
    let a: Address = "h7://you/laptop/thread/42/agent/7".parse().unwrap();
    assert!(matches("thread/42/**", &a));
    assert!(matches("thread/*/agent/7", &a));
    assert!(!matches("thread/43/**", &a));
    assert!(matches("**", &a));
}

#[test]
fn node_address_has_no_parent() {
    let n: Address = "h7://you/laptop".parse().unwrap();
    assert!(n.path.is_empty());
    assert_eq!(n.to_string(), "h7://you/laptop");
    assert!(n.parent().is_none());
    assert!(matches("**", &n));
    assert!(!matches("*", &n));
}

#[test]
fn rejects_more_bad() {
    assert!("h7://you".parse::<Address>().is_err());
    assert!("h7://you/laptop/".parse::<Address>().is_err());
    assert!("h7:///laptop/thread/1".parse::<Address>().is_err());
    assert!("h7://you/laptop/thread/1/".parse::<Address>().is_err());
}

#[test]
fn more_patterns() {
    let a: Address = "h7://you/laptop/thread/42".parse().unwrap();
    assert!(matches("thread/42/**", &a), "** matches zero");
    assert!(matches("thread/*", &a), "* matches one segment");
    assert!(matches("*/42", &a));
    assert!(!matches("*", &a), "* is one segment, not a pair");
    assert!(!matches("*/**/agent/7", &a));
    assert!(!matches("thread/42/agent/7", &a), "too long");
    let deep: Address = "h7://you/laptop/thread/42/agent/7".parse().unwrap();
    assert!(!matches("thread/42", &deep), "too short");
    assert!(!matches("*", &deep));
    assert!(matches("*/**", &deep));
    assert!(matches("thread/**/7", &deep), "** may sit in the middle");
}
