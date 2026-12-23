//! The models an agent CLI said it offers, learned from a running chat.
//!
//! A backend's [`Catalog`] is asked for at any time, with no CLI running,
//! and backends are built anew for each session and each read of the
//! config. So what a CLI said is kept here, for the process, by backend id
//! and program: every backend that runs that program shows it. Nothing is
//! written to disk; until a chat has started, a backend shows its own list.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::{Catalog, ModelInfo};

#[derive(Clone)]
struct Learned {
    models: Vec<ModelInfo>,
    default_model: Option<String>,
}

type Key = (String, PathBuf);

fn learned() -> MutexGuard<'static, HashMap<Key, Learned>> {
    static LEARNED: OnceLock<Mutex<HashMap<Key, Learned>>> = OnceLock::new();
    (LEARNED.get_or_init(Mutex::default).lock()).unwrap_or_else(|p| p.into_inner())
}

/// Backend `id`'s CLI `program` said it offers `models`: they replace what
/// it said before. An empty list is no answer and changes nothing.
pub fn learn(id: &str, program: &Path, models: Vec<ModelInfo>, default_model: Option<String>) {
    if models.is_empty() {
        return;
    }
    let said = Learned {
        models,
        default_model,
    };
    learned().insert((id.to_string(), program.to_path_buf()), said);
}

/// `built_in` with the models `program` said it offers, if it has said.
/// The modes and [`Catalog::efforts`] stay the backend's own.
pub fn apply(id: &str, program: &Path, built_in: Catalog) -> Catalog {
    let said = (learned().get(&(id.to_string(), program.to_path_buf()))).cloned();
    match said {
        Some(said) => Catalog {
            models: said.models,
            default_model: said.default_model,
            ..built_in
        },
        None => built_in,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{H7Mode, ModeInfo};

    fn model(id: &str) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            name: id.to_uppercase(),
            ..ModelInfo::default()
        }
    }

    fn built_in() -> Catalog {
        Catalog {
            models: vec![model("old")],
            modes: vec![ModeInfo {
                id: "default".into(),
                name: "default".into(),
                description: String::new(),
                h7: Some(H7Mode::Default),
                bypass: false,
            }],
            default_model: Some("old".into()),
            efforts: vec!["low".into()],
        }
    }

    // The store is the process's: each test has a program of its own.

    #[test]
    fn a_program_that_has_not_said_keeps_the_built_in_list() {
        let program = Path::new("live-tests/silent");
        assert_eq!(apply("a", program, built_in()), built_in());
        learn("a", program, Vec::new(), Some("ghost".into()));
        assert_eq!(apply("a", program, built_in()), built_in());
    }

    #[test]
    fn the_last_list_wins_and_leaves_modes_and_efforts() {
        let program = Path::new("live-tests/twice");
        learn("a", program, vec![model("one")], Some("one".into()));
        learn("a", program, vec![model("two"), model("three")], None);
        learn("a", program, Vec::new(), None);
        let catalog = apply("a", program, built_in());
        assert_eq!(catalog.models, [model("two"), model("three")]);
        // The built-in default may not be one of the models it said.
        assert_eq!(catalog.default_model, None);
        assert_eq!(catalog.modes, built_in().modes);
        assert_eq!(catalog.efforts, built_in().efforts);
    }

    #[test]
    fn programs_and_backends_are_kept_apart() {
        let program = Path::new("live-tests/apart");
        learn("a", program, vec![model("one")], None);
        assert_eq!(apply("b", program, built_in()), built_in());
        let other = Path::new("live-tests/apart-2");
        assert_eq!(apply("a", other, built_in()), built_in());
        assert_eq!(apply("a", program, built_in()).models, [model("one")]);
    }
}
