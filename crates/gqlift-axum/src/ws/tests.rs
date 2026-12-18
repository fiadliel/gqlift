use std::{
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
};

use futures_util::{Sink, poll};

use super::*;

#[derive(Default)]
struct TestSink {
    frames: Vec<Message>,
    blocked: bool,
    flush_after: Option<Instant>,
}

impl Sink<Message> for TestSink {
    type Error = Infallible;
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.blocked {
            Poll::Pending
        } else {
            Poll::Ready(Ok(()))
        }
    }
    fn start_send(mut self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        self.frames.push(item);
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        if self.flush_after.is_some_and(|at| Instant::now() < at) {
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn queued_results_from_a_cancelled_id_do_not_reach_its_replacement() {
    let old = Arc::new(OperationState::default());
    let new = Arc::new(OperationState::default());
    let (outgoing, incoming) = mpsc::channel(2);
    let (finished, mut receipts) = mpsc::channel(1);
    for state in [&old, &new] {
        outgoing
            .send(Outgoing {
                frame: Message::Text(ServerMessage::Complete { id: "same" }.encode().into()),
                operation: Some(("same".to_owned(), state.clone())),
                terminal: true,
                ping_flushed: None,
            })
            .await
            .unwrap();
    }
    old.cancelled.store(true, Ordering::Relaxed);
    drop(outgoing);
    let mut sink = TestSink::default();
    let (controls_tx, controls_rx) = mpsc::channel(1);
    drop(controls_tx);
    write_messages(
        &mut sink,
        incoming,
        controls_rx,
        finished,
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(sink.frames.len(), 1);
    let (id, state) = receipts.recv().await.unwrap();
    assert_eq!(id, "same");
    assert!(Arc::ptr_eq(&state, &new));
    assert!(new.finished.load(Ordering::Relaxed));
    assert!(!old.finished.load(Ordering::Relaxed));
}

#[tokio::test(start_paused = true)]
async fn a_stalled_writer_backpressures_the_queue_and_expires() {
    let (outgoing, incoming) = mpsc::channel(1);
    let (finished, _) = mpsc::channel(1);
    outgoing
        .send(Outgoing::control(ServerMessage::Ping))
        .await
        .unwrap();
    let mut sink = TestSink {
        blocked: true,
        ..TestSink::default()
    };
    let (controls_tx, controls_rx) = mpsc::channel(1);
    drop(controls_tx);
    let mut writer = Box::pin(write_messages(
        &mut sink,
        incoming,
        controls_rx,
        finished,
        Duration::from_secs(1),
    ));
    assert!(poll!(&mut writer).is_pending());
    outgoing
        .send(Outgoing::control(ServerMessage::Ping))
        .await
        .unwrap();
    assert!(matches!(
        outgoing.try_send(Outgoing::control(ServerMessage::Ping)),
        Err(mpsc::error::TrySendError::Full(_))
    ));
    tokio::time::advance(Duration::from_secs(1)).await;
    writer.await;
    assert!(outgoing.is_closed());
    assert_eq!(sink.frames.len(), 0);
}

#[tokio::test(start_paused = true)]
async fn pong_timeout_starts_at_flush_even_when_the_receipt_is_read_late() {
    let timeout = Duration::from_secs(5);
    let mut sink = TestSink {
        flush_after: Some(Instant::now() + timeout * 3),
        ..TestSink::default()
    };
    let (_outgoing, incoming) = mpsc::channel(1);
    let (controls, control_rx) = mpsc::channel(1);
    let (finished, _) = mpsc::channel(1);
    let mut writer = Box::pin(write_messages(
        &mut sink,
        incoming,
        control_rx,
        finished,
        timeout * 4,
    ));
    let mut probe = Probe::Idle;
    probe.queue(&controls).unwrap();
    tokio::time::advance(timeout * 2).await;
    assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
    probe.pong();
    probe.queue(&controls).unwrap();
    assert!(poll!(&mut writer).is_pending());
    tokio::time::advance(timeout).await;
    assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
    assert!(poll!(&mut writer).is_pending());
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(poll!(Box::pin(probe.expired(timeout))).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(poll!(Box::pin(probe.expired(timeout))).is_ready());
    drop(writer);
    assert_eq!(sink.frames.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn pong_can_arrive_before_the_reader_observes_the_flush() {
    let (controls, mut rx) = mpsc::channel(1);
    let mut probe = Probe::Idle;
    probe.queue(&controls).unwrap();
    rx.try_recv()
        .unwrap()
        .ping_flushed
        .unwrap()
        .send(Instant::now())
        .unwrap();
    probe.pong();
    assert!(matches!(probe, Probe::Idle));
    probe.queue(&controls).unwrap();
    assert!(rx.try_recv().is_ok());
}

#[tokio::test]
async fn controls_take_priority_over_a_full_operation_queue() {
    let (outgoing, incoming) = mpsc::channel(16);
    for _ in 0..16 {
        outgoing
            .send(Outgoing::control(ServerMessage::Complete { id: "data" }))
            .await
            .unwrap();
    }
    assert_eq!(outgoing.capacity(), 0);
    let (controls_tx, controls_rx) = mpsc::channel(8);
    controls_tx
        .try_send(Outgoing::control(ServerMessage::Ping))
        .unwrap();
    controls_tx
        .try_send(Outgoing::control(ServerMessage::Pong { payload: None }))
        .unwrap();
    drop(outgoing);
    drop(controls_tx);
    let (finished, _) = mpsc::channel(1);
    let mut sink = TestSink::default();
    write_messages(
        &mut sink,
        incoming,
        controls_rx,
        finished,
        Duration::from_secs(1),
    )
    .await;
    let types: Vec<_> = sink
        .frames
        .iter()
        .map(|message| {
            let Message::Text(text) = message else {
                panic!("expected protocol text")
            };
            serde_json::from_str::<serde_json::Value>(text).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(&types[..2], ["ping", "pong"]);
    assert_eq!(types.len(), 18);
}
