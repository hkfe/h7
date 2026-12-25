//! The generated Rust is safe to share across threads: a service host holds
//! one implementation behind an `Arc` and dispatches calls from many worker
//! threads at once.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use h7_services_gen_sample::errors::SampleError;
use h7_services_gen_sample::sample::{self, SampleService};
use h7_services_gen_sample::{pb, registry, rt};
use prost::Message;

fn send_sync<T: Send + Sync + ?Sized>() {}
fn send<T: Send + ?Sized>() {}

#[test]
fn generated_types_are_send_and_sync() {
    send_sync::<dyn SampleService<()>>();
    send_sync::<rt::ServiceError>();
    send_sync::<SampleError>();
    send_sync::<pb::sample::GetRequest>();
    send_sync::<pb::sample::GetReply>();
    send_sync::<pb::common::ServiceError>();
    send_sync::<registry::MethodInfo>();
    send_sync::<registry::RemoteInfo>();
    send_sync::<registry::EventInfo>();
    send_sync::<registry::NodeInfo>();
    send_sync::<registry::ErrorInfo>();
    send::<rt::Dispatched<'static>>();
    send::<rt::BoxFuture<'static, ()>>();
}

/// Counts calls; the counter is what many threads share.
struct Counting {
    calls: AtomicU64,
}

struct Ctx {
    caller: String,
}

impl SampleService<Ctx> for Counting {
    fn get<'a>(
        &'a self,
        ctx: &'a Ctx,
        req: pb::sample::GetRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::GetReply, SampleError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
            if req.id.starts_with("missing") {
                return Err(SampleError::SampleMissing { id: req.id });
            }
            Ok(pb::sample::GetReply {
                item: Some(pb::sample::Item {
                    id: req.id,
                    note: Some(ctx.caller.clone()),
                    ..Default::default()
                }),
            })
        })
    }

    fn rename<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _req: pb::sample::RenameRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::RenameReply, SampleError>> {
        Box::pin(async { Err(SampleError::Conflict) })
    }

    fn set_key<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _req: pb::sample::SetKeyRequest,
    ) -> rt::BoxFuture<'a, Result<pb::sample::SetKeyReply, SampleError>> {
        Box::pin(async { Ok(pb::sample::SetKeyReply {}) })
    }

    fn watch<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _req: pb::sample::WatchRequest,
    ) -> rt::BoxStream<'a, Result<pb::sample::WatchReply, SampleError>> {
        struct Empty;
        impl futures_core::Stream for Empty {
            type Item = Result<pb::sample::WatchReply, SampleError>;
            fn poll_next(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Self::Item>> {
                std::task::Poll::Ready(None)
            }
        }
        Box::pin(Empty)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn one_service_dispatches_from_many_threads_at_once() {
    let svc = Arc::new(Counting {
        calls: AtomicU64::new(0),
    });
    let tasks: Vec<_> = (0..512u32)
        .map(|i| {
            let svc = Arc::clone(&svc);
            tokio::spawn(async move {
                let ctx = Ctx {
                    caller: format!("h7://you/laptop/client/tui-{i}"),
                };
                let id = if i % 3 == 0 {
                    format!("missing-{i}")
                } else {
                    format!("item-{i}")
                };
                let req = pb::sample::GetRequest { id: id.clone() }.encode_to_vec();
                let rt::Dispatched::Unary(f) = sample::dispatch(&*svc, &ctx, "get", &req).unwrap()
                else {
                    panic!("get is unary");
                };
                match f.await {
                    Ok(bytes) => {
                        let item = pb::sample::GetReply::decode(&bytes[..])
                            .unwrap()
                            .item
                            .unwrap();
                        assert_eq!(item.id, id);
                        assert_eq!(item.note.unwrap(), ctx.caller);
                        assert!(i % 3 != 0);
                    }
                    Err(e) => {
                        assert_eq!(e.code, "h7/sample_missing");
                        assert_eq!(
                            pb::sample::SampleMissingDetails::decode(&e.details[..])
                                .unwrap()
                                .id,
                            id
                        );
                        assert!(i % 3 == 0);
                    }
                }
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(svc.calls.load(Ordering::Relaxed), 512);
}

#[test]
fn the_registry_reads_the_same_from_every_thread() {
    let expected: Vec<_> = registry::METHODS.iter().map(|m| (m.service, m.method)).collect();
    std::thread::scope(|s| {
        for _ in 0..16 {
            s.spawn(|| {
                for (service, method) in &expected {
                    let m = registry::method(service, method).unwrap();
                    assert_eq!((m.service, m.method), (*service, *method));
                }
            });
        }
    });
}
