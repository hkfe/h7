//! The H7 0.6 home as the server sees it (server/config `h7_home`,
//! server/server-06 `default_endpoints`): `H7_HOME`, else `~/.h7`; its pipe;
//! its log; the node's name.

use std::io;
use std::path::{Path, PathBuf};

/// A home and where its server listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    /// As the server is given it (`--home`): the pipe's name comes from
    /// this text, so it is never made canonical.
    pub path: PathBuf,
}

impl Home {
    /// `H7_HOME`, else `~/.h7`. A relative `H7_HOME` is taken from this
    /// folder, and the server is given the whole path.
    pub fn find() -> Home {
        let set = std::env::var_os("H7_HOME").filter(|v| !v.is_empty());
        Home::from(set.map(PathBuf::from), std::env::home_dir())
    }

    fn from(set: Option<PathBuf>, user: Option<PathBuf>) -> Home {
        let path = match set {
            Some(path) => std::path::absolute(&path).unwrap_or(path),
            None => user.unwrap_or_default().join(".h7"),
        };
        Home { path }
    }

    /// The server's pipe: on Windows `h7-06-` and 12 hex of blake3 of the
    /// lowercased home, elsewhere `<home>/run/h7.sock`.
    pub fn endpoint(&self) -> PathBuf {
        endpoint_of(&self.path, cfg!(windows))
    }

    /// The server's log (server-06 boot.rs: `<home>/logs/server.log`).
    pub fn log(&self) -> PathBuf {
        self.path.join("logs").join("server.log")
    }

    /// The node this home's server is: `h7://<owner>/<node>` from
    /// `node.toml`, which the server writes at its first start.
    pub fn node(&self) -> io::Result<String> {
        let path = self.path.join("node.toml");
        let text = std::fs::read_to_string(&path)?;
        let table = parse(&text);
        let owner = text_of(table.as_ref(), "owner");
        let node = text_of(table.as_ref(), "node");
        match (owner, node) {
            (Some(owner), Some(node)) if name_ok(&owner) && name_ok(&node) => {
                Ok(format!("h7://{owner}/{node}"))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} does not name an owner and a node", path.display()),
            )),
        }
    }
}

/// `endpoint` for either system, so both are tested everywhere.
fn endpoint_of(home: &Path, windows: bool) -> PathBuf {
    if windows {
        let hash = blake3::hash(home.to_string_lossy().to_lowercase().as_bytes());
        let hex = hash.to_hex();
        PathBuf::from(format!(r"\\.\pipe\h7-06-{}", &hex[..12]))
    } else {
        home.join("run").join("h7.sock")
    }
}

/// A TOML file of the home, read as TOML (a hand-edited one may quote,
/// comment and order its keys any way TOML allows); none when it does not
/// parse.
pub(crate) fn parse(text: &str) -> Option<toml::Table> {
    text.parse::<toml::Table>().ok()
}

/// A string value of a table.
pub(crate) fn text_of(table: Option<&toml::Table>, key: &str) -> Option<String> {
    table?.get(key)?.as_str().map(str::to_string)
}

/// An address segment: what the server's sanitizer makes of a name.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_home_is_h7_home_else_dot_h7_in_the_user_folder() {
        let user = PathBuf::from("/home/u");
        let set = Home::from(Some("/x/h7".into()), Some(user.clone()));
        assert_eq!(set.path, std::path::absolute("/x/h7").unwrap());
        assert_eq!(Home::from(None, Some(user.clone())).path, user.join(".h7"));
        assert!(
            Home::from(Some("rel".into()), Some(user))
                .path
                .is_absolute()
        );
    }

    // The same name sdk/ts/src/node/endpoint.ts computes for the same home.
    #[test]
    fn the_pipe_is_named_from_the_home_as_written() {
        let windows = endpoint_of(Path::new(r"C:\Users\U\.h7"), true);
        let lower = endpoint_of(Path::new(r"c:\users\u\.h7"), true);
        assert_eq!(windows, lower);
        let name = windows.to_string_lossy().into_owned();
        assert!(name.starts_with(r"\\.\pipe\h7-06-"), "{name}");
        assert_eq!(name.len(), r"\\.\pipe\h7-06-".len() + 12);
        let unix = endpoint_of(Path::new("/home/u/.h7"), false);
        assert_eq!(unix, PathBuf::from("/home/u/.h7/run/h7.sock"));
    }

    #[test]
    fn the_node_is_read_from_node_toml() {
        let temp = tempfile::tempdir().unwrap();
        let home = Home {
            path: temp.path().to_path_buf(),
        };
        assert_eq!(home.node().unwrap_err().kind(), io::ErrorKind::NotFound);
        std::fs::write(
            temp.path().join("node.toml"),
            "owner = \"ann\"\nnode = \"box-1\"\n",
        )
        .unwrap();
        assert_eq!(home.node().unwrap(), "h7://ann/box-1");
        std::fs::write(
            temp.path().join("node.toml"),
            "# mine\nnode = 'box-2' # the laptop\nowner = \"ann\"\n",
        )
        .unwrap();
        assert_eq!(home.node().unwrap(), "h7://ann/box-2");
        std::fs::write(
            temp.path().join("node.toml"),
            "owner = \"Ann/x\"\nnode = \"b\"\n",
        )
        .unwrap();
        assert!(home.node().is_err());
    }
}
