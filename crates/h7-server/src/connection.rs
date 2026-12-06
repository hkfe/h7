//! Per-client read and write loops and the handshake gate.

use h7_protocol::codec::{CodecError, MessageReader, write_message};
use h7_protocol::methods::method;
use h7_protocol::rpc::{Message, Outcome, Response, RpcError, code};
use h7_protocol::transport::Stream;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::handlers;
use crate::state::{ClientHandle, ServerState};

const OUTBOUND_QUEUE: usize = 256;

/// Serves one client until it disconnects, fails the handshake gate or the
/// server shuts down. Returns after every queued message has been written.
pub async fn handle(state: ServerState, stream: Stream) {
    let (reader, writer) = tokio::io::split(stream);
    let (outbound, queue) = mpsc::channel(OUTBOUND_QUEUE);
    let client = state.register_client(outbound);
    let client_id = client.id;
    tracing::info!(client_id, "client connected");

    let writer_task = tokio::spawn(write_loop(writer, queue));
    read_loop(&state, &client, reader).await;

    // Dropping the registry entry and our handle closes the queue, so the
    // writer drains what is left and finishes.
    state.unregister_client(client_id);
    drop(client);
    let _ = writer_task.await;
    tracing::info!(client_id, "client disconnected");
}

async fn write_loop<W: AsyncWrite + Unpin>(mut writer: W, mut queue: mpsc::Receiver<Message>) {
    while let Some(message) = queue.recv().await {
        if write_message(&mut writer, &message).await.is_err() {
            break;
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(state: &ServerState, client: &ClientHandle, reader: R) {
    let mut reader = MessageReader::new(reader);
    let mut greeted = false;
    loop {
        let next = tokio::select! {
            next = reader.next() => next,
            () = state.wait_shutdown() => break,
        };
        match next {
            Ok(None) | Err(CodecError::Io(_)) => break,
            Ok(Some(Message::Request(request))) => {
                let is_hello = request.method == method::HELLO;
                if !greeted && !is_hello {
                    let error = RpcError::new(
                        code::NOT_INITIALIZED,
                        "the first message on a connection must be `hello`",
                    );
                    send(client, Response::err(request.id, error)).await;
                    break;
                }
                let response = handlers::dispatch(state, client, request).await;
                greeted |= is_hello && matches!(response.outcome, Outcome::Ok(_));
                if !send(client, response).await {
                    break;
                }
            }
            // Clients have no business sending responses or notifications; ignore them.
            Ok(Some(_)) => {}
            Err(error) => {
                let error = RpcError::new(code::PARSE_ERROR, error.to_string());
                if !send(client, Response::err(0, error)).await {
                    break;
                }
            }
        }
    }
}

/// False if the client's writer is gone.
async fn send(client: &ClientHandle, response: Response) -> bool {
    client
        .outbound
        .send(Message::Response(response))
        .await
        .is_ok()
}
