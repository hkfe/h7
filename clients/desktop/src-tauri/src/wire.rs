//! The link to the H7 0.6 server: the home and its pipe (`home`), this
//! app's client key and its pairing (`identity`), starting the server
//! (`launch`), and the relay that passes ProtoWire envelopes between the
//! pipe and the page (`relay`), each one read by `gate` first, with what
//! waits for the user's answer (`asks`) and what is asked again in a
//! system dialog (`lasting`). The few
//! Protobuf messages the core reads itself are in `pb`.

pub mod asks;
pub mod gate;
pub mod home;
pub mod identity;
pub mod lasting;
pub mod launch;
pub mod pb;
pub mod relay;

use std::sync::Arc;

use serde::Serialize;

use self::home::Home;
use self::relay::{Page, Relay};
use crate::error::{Kind, OpenError};

/// What the page is told of a link it opened.
#[derive(Debug, Serialize)]
pub struct Opened {
    pub link: u32,
    /// `h7://<owner>/<node>`: the node the link is to.
    pub node: String,
    /// The client's address on it.
    pub client: String,
    /// The client key's public half, hex: the page's handshake names it.
    pub key: String,
    /// The key was paired just now: a server that ran before may not
    /// know it yet.
    pub paired: bool,
    /// The programs that a server started just now will not find; left out
    /// if this call started none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lacks: Option<Vec<&'static str>>,
}

fn on_disk<T>(done: Result<std::io::Result<T>, tauri::Error>, what: &str) -> Result<T, OpenError> {
    done.map_err(|e| OpenError::failed(format!("{what}: {e}")))?
        .map_err(|e| OpenError::failed(format!("{what}: {e}")))
}

/// Connects to the home's 0.6 server; with `start`, starts it when none
/// listens. The client key is made and paired first, when it has to be.
///
/// Until the cutover, with no 0.6 server running and none to start this
/// fails as [`Kind::NothingListens`]: the page then takes the 0.5 link.
pub async fn open(relay: &Arc<Relay>, start: bool, page: impl Page) -> Result<Opened, OpenError> {
    let home = Home::find();
    let server = launch::server_path(&home.path);
    let running = launch::connect(&home).await;
    let (pipe, server) = match (running, server) {
        (Ok(pipe), server) => (Some(pipe), server),
        (Err(e), Ok(server)) if e.kind == Kind::NothingListens && start => (None, Ok(server)),
        (Err(e), Ok(_)) => return Err(e),
        (Err(e), Err(missing)) if e.kind == Kind::NothingListens => {
            return Err(OpenError::new(
                Kind::NothingListens,
                format!(
                    "no H7 0.6 server runs, and none is installed: {}",
                    missing.message
                ),
            ));
        }
        (Err(e), Err(_)) => return Err(e),
    };
    let path = home.path.clone();
    let key = tauri::async_runtime::spawn_blocking(move || identity::ensure_key(&path)).await;
    let key = Arc::new(on_disk(key, "cannot use this app's key")?);
    let public = key.public_hex();
    let mut paired = false;
    if !identity::is_paired(&home.path, &public) {
        let server = server.clone()?;
        let (path, hex) = (home.path.clone(), public.clone());
        let done =
            tauri::async_runtime::spawn_blocking(move || identity::pair(&server, &path, &hex))
                .await;
        done.map_err(|e| OpenError::failed(format!("cannot pair this app: {e}")))??;
        paired = true;
    }
    let (pipe, lacks) = match pipe {
        Some(pipe) => (pipe, None),
        None => launch::connect_or_launch(&home, &server?).await?,
    };
    // Written by the server at its first start, so read once one listens.
    let node = home
        .node()
        .map_err(|e| OpenError::failed(format!("cannot read the node's name: {e}")))?;
    // The server must prove it is this node before the app signs: the
    // node's key, as the home's keyring lists it.
    let node_key = identity::node_key(&home.path, &node).map_err(|e| {
        OpenError::failed(format!("cannot tell that the server is this home's: {e}"))
    })?;
    let opened = relay.add(pipe, node, node_key, key, page);
    Ok(Opened {
        link: opened.link,
        client: format!("{}/client/{}", opened.node, identity::NAME),
        node: opened.node,
        key: opened.key,
        paired,
        lacks,
    })
}
