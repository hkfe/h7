#[allow(dead_code, unused_imports, clippy::all)]
pub mod sample {
    //! Sample 1.0.0: A sample service that uses every schema construct.
    use super::errors::*;
    use super::{pb, rt};
    /// A sample service that uses every schema construct.
    ///
    /// `Ctx` is what the service host passes with each call (the caller, its grant).
    pub trait SampleService<Ctx: ?Sized + Sync>: Send + Sync {
        /// Gets one item.
        fn get<'a>(
            &'a self,
            ctx: &'a Ctx,
            req: pb::sample::GetRequest,
        ) -> rt::BoxFuture<'a, Result<pb::sample::GetReply, SampleError>>;
        /// Renames an item.
        fn rename<'a>(
            &'a self,
            ctx: &'a Ctx,
            req: pb::sample::RenameRequest,
        ) -> rt::BoxFuture<'a, Result<pb::sample::RenameReply, SampleError>>;
        /// Stores an API key in the vault. The key never leaves the server.
        fn set_key<'a>(
            &'a self,
            ctx: &'a Ctx,
            req: pb::sample::SetKeyRequest,
        ) -> rt::BoxFuture<'a, Result<pb::sample::SetKeyReply, SampleError>>;
        /// Streams items as they change.
        fn watch<'a>(
            &'a self,
            ctx: &'a Ctx,
            req: pb::sample::WatchRequest,
        ) -> rt::BoxStream<'a, Result<pb::sample::WatchReply, SampleError>>;
    }
    /// Decodes `payload` as `method`'s request, calls `svc` and encodes the reply.
    /// The service host passes `Call.method` and `Call.args` after the Warden has
    /// checked the call against `registry::method`, and frames the result with
    /// `rt::reply` and `rt::stream_close`.
    pub fn dispatch<'a, Ctx: ?Sized + Sync>(
        svc: &'a dyn SampleService<Ctx>,
        ctx: &'a Ctx,
        method: &str,
        payload: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        match method {
            "get" => {
                let req = <pb::sample::GetRequest as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                let fut = svc.get(ctx, req);
                Ok(
                    rt::Dispatched::Unary(
                        Box::pin(async move {
                            fut.await
                                .map(|r| prost::Message::encode_to_vec(&r))
                                .map_err(rt::ServiceError::from)
                        }),
                    ),
                )
            }
            "rename" => {
                let req = <pb::sample::RenameRequest as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                let fut = svc.rename(ctx, req);
                Ok(
                    rt::Dispatched::Unary(
                        Box::pin(async move {
                            fut.await
                                .map(|r| prost::Message::encode_to_vec(&r))
                                .map_err(rt::ServiceError::from)
                        }),
                    ),
                )
            }
            "set_key" => {
                let req = <pb::sample::SetKeyRequest as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                let fut = svc.set_key(ctx, req);
                Ok(
                    rt::Dispatched::Unary(
                        Box::pin(async move {
                            fut.await
                                .map(|r| prost::Message::encode_to_vec(&r))
                                .map_err(rt::ServiceError::from)
                        }),
                    ),
                )
            }
            "watch" => {
                let req = <pb::sample::WatchRequest as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                Ok(rt::Dispatched::Stream(rt::encode_stream(svc.watch(ctx, req))))
            }
            _ => Err(rt::ServiceError::unknown_method("sample", method)),
        }
    }
    /// The server side of Sample's remotes that clients send (spec 9.3).
    pub trait SampleRemotes<Ctx: ?Sized + Sync>: Send + Sync {
        /// A client asks the server to measure a text.
        fn measure<'a>(
            &'a self,
            ctx: &'a Ctx,
            args: pb::sample::MeasureRemote,
        ) -> rt::BoxFuture<'a, Result<pb::sample::MeasureRemoteReply, rt::ServiceError>>;
        /// Either side checks the other is there.
        fn ping<'a>(
            &'a self,
            ctx: &'a Ctx,
            args: pb::sample::PingRemote,
        ) -> rt::BoxFuture<'a, ()>;
        /// A client is typing. May drop or coalesce.
        fn typing<'a>(
            &'a self,
            ctx: &'a Ctx,
            args: pb::sample::TypingRemote,
        ) -> rt::BoxFuture<'a, ()>;
    }
    /// Decodes `payload` as `remote`'s args and calls `svc`. The gateway passes the
    /// `Call.remote` or `Event.remote` name after checking the remote's grant and
    /// rate against `registry::remote`, and after checking that the frame matches
    /// the remote's kind there: a `Call` for a function, an `Event` otherwise.
    pub fn dispatch_remote<'a, Ctx: ?Sized + Sync>(
        svc: &'a dyn SampleRemotes<Ctx>,
        ctx: &'a Ctx,
        remote: &str,
        payload: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        match remote {
            "measure" => {
                let args = <pb::sample::MeasureRemote as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                let fut = svc.measure(ctx, args);
                Ok(
                    rt::Dispatched::Unary(
                        Box::pin(async move {
                            fut.await.map(|r| prost::Message::encode_to_vec(&r))
                        }),
                    ),
                )
            }
            "ping" => {
                let args = <pb::sample::PingRemote as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                Ok(rt::Dispatched::OneWay(svc.ping(ctx, args)))
            }
            "typing" => {
                let args = <pb::sample::TypingRemote as prost::Message>::decode(payload)
                    .map_err(rt::ServiceError::bad_request)?;
                Ok(rt::Dispatched::OneWay(svc.typing(ctx, args)))
            }
            _ => Err(rt::ServiceError::unknown_remote("sample", remote)),
        }
    }
    /// The server asks every client to flash a thread.
    ///
    /// Frames it as the `KIND_EVENT` payload the gateway sends to clients.
    pub fn send_flash(args: &pb::sample::FlashRemote) -> pb::common::Event {
        pb::common::Event {
            name: Some(pb::common::event::Name::Remote("flash".to_string())),
            body: prost::Message::encode_to_vec(args),
        }
    }
    /// Either side checks the other is there.
    ///
    /// Frames it as the `KIND_EVENT` payload the gateway sends to clients.
    pub fn send_ping(args: &pb::sample::PingRemote) -> pb::common::Event {
        pb::common::Event {
            name: Some(pb::common::event::Name::Remote("ping".to_string())),
            body: prost::Message::encode_to_vec(args),
        }
    }
}
