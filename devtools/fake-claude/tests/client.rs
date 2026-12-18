//! h7-client against a real h7-server on a temp home: connect, hello with
//! the server proof, list the sessions, stop the server. It lives here
//! because devtools may link any crate except clients
//! (`scripts/check-deps.py`), and the server is built next to fake-claude.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use h7_client::{Client, ClientError, Hello};
use h7_protocol::{ClientMessage, PROTOCOL, transport};

const WAIT: Duration = Duration::from_secs(20);

/// A process killed when the test ends, even one that fails.
struct Reaped(Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn built(name: &str) -> PathBuf {
    let fake = PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"));
    let path = fake
        .parent()
        .unwrap()
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "{name} is not built next to fake-claude: run `cargo build -p h7-server -p fake-claude`"
    );
    path
}

async fn connect(address: &str, hello: &Hello) -> Client {
    let deadline = Instant::now() + WAIT;
    loop {
        match Client::connect(address, hello.clone()).await {
            Ok(client) => return client,
            Err(ClientError::Connect(_)) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => panic!("cannot connect: {e}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_list_and_stop() {
    let temp = tempfile::tempdir().unwrap();
    let home = transport::canonical_home(&temp.path().join("h7")).unwrap();
    let claude_dir = temp.path().join("claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let fake = built("fake-claude").to_string_lossy().replace('\\', "\\\\");
    std::fs::write(home.join("config.toml"), format!("claude = \"{fake}\"\n")).unwrap();
    let mut server = Reaped(
        Command::new(built("h7-server"))
            .env("H7_HOME", &home)
            .env("CLAUDE_CONFIG_DIR", &claude_dir)
            .env("H7_DISCORD_IPC", claude_dir.join("no-discord-ipc"))
            .spawn()
            .unwrap(),
    );

    let key = transport::server_key(&home).unwrap();
    let address = transport::endpoint(&home).to_string_lossy().into_owned();
    let hello = Hello::new("h7-client-test", "0", Some(key));
    assert_eq!(hello.protocol, PROTOCOL);
    let mut client = connect(&address, &hello).await;
    assert_eq!(client.server_version, env!("CARGO_PKG_VERSION"));

    let listed = client
        .request(ClientMessage::SessionsList { id: 0 })
        .await
        .unwrap();
    assert!(listed["sessions"].is_array(), "{listed}");

    // A wrong key: the proof does not match.
    let wrong = Hello::new("h7-client-test", "0", Some("0".repeat(64)));
    assert!(matches!(
        Client::connect(&address, wrong).await,
        Err(ClientError::Proof)
    ));

    // Another protocol is refused with the server's reason.
    let mut old = Hello::new("h7-client-test", "0", None);
    old.protocol = PROTOCOL - 1;
    assert!(matches!(
        Client::connect(&address, old).await,
        Err(ClientError::Protocol { .. })
    ));

    // `server.stop` is answered before the server goes.
    client
        .request(ClientMessage::ServerStop { id: 0 })
        .await
        .unwrap();
    let _ = client.close().await;
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server did not stop");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "the server stopped with {status}");
}
