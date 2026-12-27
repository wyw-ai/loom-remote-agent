//! OIS protocol v1 over a Core link. The host commits application effects
//! and the outbox in its own transaction. Never hold that transaction over IO.
use crate::Publication;
use anyhow::Result;
use chrono::{SecondsFormat, Utc};
use loom_core::{
    bus::{Delivery, Link},
    wire::{Envelope, Peer},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn deadline(seconds: i64) -> String {
    (Utc::now() + chrono::Duration::seconds(seconds)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A catalog can explicitly specify no routing key for a shared receiver.
/// Older device publications derive the key from their channel.
pub fn invoke(peer: &Peer, request: &str, body: Value, route: Option<&Value>) -> Result<Envelope> {
    let binding = Publication::parse(&body)?;
    let fallback = binding.routing_key();
    let routing = match route {
        Some(Value::Null) => None,
        Some(Value::String(key)) if !key.is_empty() => Some(key.as_str()),
        None => Some(fallback.as_str()),
        _ => anyhow::bail!("invalid OIS resource binding"),
    };
    peer.command("oi.invoke", request, routing, &deadline(90), body)
}

pub fn publish(peer: &Peer, id: &str, projection: Value) -> Result<Envelope> {
    peer.event(
        "oi.publish",
        id,
        json!([{"id":"oi.events","revision":"1"}]),
        projection,
    )
}

pub fn control(peer: &Peer, request: &str, cancel: bool) -> Result<Envelope> {
    peer.command(
        if cancel { "oi.cancel" } else { "oi.status" },
        &format!("control:{}", Uuid::new_v4()),
        None,
        &deadline(60),
        json!({"request_id":request}),
    )
}

/// Completion of receive/quarantine means the transaction has committed.
/// Returning an error leaves the frame pending for the same consumer group.
pub trait Host: Sync {
    fn queue_registration(&self, command: &Envelope) -> Result<()>;
    fn reconcile(&self, stream: &str) -> Result<()>;
    fn pending(&self, stream: &str, limit: i64) -> Result<Vec<Envelope>>;
    fn sent(&self, message: &Envelope) -> Result<()>;
    fn receive(&self, message: &Envelope) -> impl std::future::Future<Output = Result<()>> + Send;
    fn quarantine(&self, id: &str, reason: &str) -> Result<()>;
    fn committed(&self) {}
}

/// A single worker of the endpoint. Multiple workers share a durable outbox
/// and a consumer group. A client-only host supplies no manifest.
pub struct Client {
    link: Link,
    stream: String,
    advertise: Instant,
    inspect: Instant,
}

impl Client {
    pub fn new(redis_url: &str, peer: Peer) -> Result<Self> {
        let now = Instant::now();
        Ok(Self {
            stream: peer.stream(true),
            link: Link::new(redis_url, peer)?,
            advertise: now,
            inspect: now,
        })
    }
    /// Call again on transient errors with a bounded delay. This retains the
    /// pending-claim cursor and the original host-side request identities.
    pub async fn poll(&mut self, host: &impl Host, manifest: Option<&Value>) -> Result<bool> {
        if let Some(doc) = manifest.filter(|_| Instant::now() >= self.advertise) {
            let cmd = self.link.peer.command(
                "oi.register",
                &format!("register:{}", Uuid::new_v4()),
                None,
                &deadline(45),
                doc.clone(),
            )?;
            host.queue_registration(&cmd)?;
            self.advertise = Instant::now() + Duration::from_secs(60);
        }
        if Instant::now() >= self.inspect {
            host.reconcile(&self.stream)?;
            self.inspect = Instant::now() + Duration::from_millis(750);
        }
        let out = host.pending(&self.stream, 32)?;
        for e in &out {
            self.link.publish(e).await?;
            host.sent(e)?;
        }
        let frames = self.link.receive().await?;
        let busy = !out.is_empty() || !frames.is_empty();
        receive_batch(host, &frames, |id| self.link.ack(id)).await?;
        Ok(busy)
    }
}

// Claimed and fresh frames may share a batch. Leave a failed transaction and
// later frames of that request pending, but finish unrelated requests before
// returning the first error for backoff. The durable host journal owns replay
// across batches and workers. Never keep a process-local retry blacklist.
async fn receive_batch<'a, F: Future<Output = Result<()>> + Send>(
    host: &impl Host,
    frames: &'a [Delivery],
    ack: impl Fn(&'a str) -> F,
) -> Result<()> {
    let mut blocked = HashSet::new();
    let mut first_error = None;
    for frame in frames {
        let stored = match &frame.envelope {
            Ok(e) => {
                let request = e["request_id"].as_str();
                if request.is_some_and(|id| blocked.contains(id)) {
                    continue;
                }
                let result = host.receive(e).await;
                if result.is_err() {
                    blocked.extend(request);
                }
                result
            }
            Err(_) => host.quarantine(&frame.id, "invalid envelope"),
        };
        if let Err(err) = stored {
            first_error.get_or_insert(err);
            continue;
        }
        // A link failure affects the whole batch. Stop issuing ACKs until
        // transport recovery, preserving the earliest failure for diagnostics.
        if let Err(err) = ack(&frame.id).await {
            return Err(first_error.unwrap_or(err));
        }
        host.committed();
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        sync::Mutex,
        task::{Context, Poll, Waker},
    };

    #[derive(Default)]
    struct Recorder {
        log: Mutex<Vec<String>>,
        fail_receive: bool,
    }

    impl Recorder {
        fn record(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }
        fn batch(&self, frames: &[Delivery]) -> Result<()> {
            // All test operations complete immediately, without a Redis runtime.
            let batch = receive_batch(self, frames, |id| async move {
                self.record(format!("ack {id}"));
                anyhow::ensure!(id != "lost", "transport");
                Ok(())
            });
            let mut ctx = Context::from_waker(Waker::noop());
            match std::pin::pin!(batch).poll(&mut ctx) {
                Poll::Ready(value) => value,
                Poll::Pending => panic!("unexpected I/O"),
            }
        }
    }

    impl Host for Recorder {
        fn queue_registration(&self, _: &Envelope) -> Result<()> {
            unreachable!()
        }
        fn reconcile(&self, _: &str) -> Result<()> {
            unreachable!()
        }
        fn pending(&self, _: &str, _: i64) -> Result<Vec<Envelope>> {
            unreachable!()
        }
        fn sent(&self, _: &Envelope) -> Result<()> {
            unreachable!()
        }
        async fn receive(&self, e: &Envelope) -> Result<()> {
            self.record(format!("{} {}", e.field("request_id"), e["seq"]));
            anyhow::ensure!(!self.fail_receive || e["request_id"] != "a", "storage");
            Ok(())
        }
        fn quarantine(&self, id: &str, _: &str) -> Result<()> {
            self.record(format!("quarantine {id}"));
            anyhow::ensure!(id != "retry", "quarantine");
            Ok(())
        }
        fn committed(&self) {
            self.record("committed".into());
        }
    }

    fn receipt(id: &str, request: &str, seq: u64) -> Delivery {
        let peer = Peer::new("test", "local", "remote", b"fixture").unwrap();
        let cmd = peer
            .command("oi.invoke", request, None, &deadline(60), json!({}))
            .unwrap();
        let status = if seq == 1 { "accepted" } else { "succeeded" };
        Delivery {
            id: id.into(),
            envelope: cmd.receipt(seq, status, json!({})),
        }
    }

    #[test]
    fn polling_can_run_on_a_multithreaded_host() {
        fn require_send(_: impl Send) {}
        let peer = Peer::new("test", "local", "remote", b"fixture").unwrap();
        let mut client = Client::new("redis://127.0.0.1/", peer).unwrap();
        require_send(client.poll(&Recorder::default(), None));
    }

    #[test]
    fn failed_request_and_its_successor_remain_pending_while_others_commit() {
        let mut host = Recorder {
            fail_receive: true,
            ..Default::default()
        };
        let failed = [receipt("1", "a", 1), receipt("2", "a", 2)];
        let invalid = |id: &str| Delivery {
            id: id.into(),
            envelope: Err(anyhow::anyhow!("invalid")),
        };
        let mut frames = Vec::from(failed);
        frames.extend([
            invalid("retry"),
            receipt("3", "b", 1),
            invalid("4"),
            receipt("5", "b", 2),
        ]);
        assert_eq!(host.batch(&frames).unwrap_err().to_string(), "storage");
        assert_eq!(
            *host.log.lock().unwrap(),
            [
                "a 1",
                "quarantine retry",
                "b 1",
                "ack 3",
                "committed",
                "quarantine 4",
                "ack 4",
                "committed",
                "b 2",
                "ack 5",
                "committed",
            ]
        );
        host.fail_receive = false;
        host.log.lock().unwrap().clear();
        host.batch(&frames[..2]).unwrap();
        assert_eq!(
            *host.log.lock().unwrap(),
            ["a 1", "ack 1", "committed", "a 2", "ack 2", "committed"]
        );
    }

    #[test]
    fn lost_ack_stops_transport_without_reporting_commit() {
        let host = Recorder::default();
        let frames = [receipt("lost", "a", 1), receipt("2", "b", 1)];
        assert_eq!(host.batch(&frames).unwrap_err().to_string(), "transport");
        assert_eq!(*host.log.lock().unwrap(), ["a 1", "ack lost"]);
    }
}
