//! The event outbox against a mock cloud: events are persisted before they are sent, removed only
//! after the server acknowledged them, and replayed after a crash or an outage with no loss and no
//! reordering. The server de-duplicates by `(task, seq)`.

mod common;

use chalk_agent::transport::{BackoffConfig, CloudClient, FlushConfig, Outbox, TransportError, flush_loop, flush_now};
use chalk_protocol::{AgentEvent, EventEnvelope, LogStream, MAX_EVENT_BATCH, MAX_LOG_CHARS, TaskState};
use common::agent_rt::*;
use common::tmp;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn client(cloud: &MockCloud) -> CloudClient {
    CloudClient::with_config(
        &cloud.url(),
        Some(DEVICE_TOKEN.to_string()),
        chalk_agent::transport::ClientConfig {
            poll_wait: Duration::from_secs(1),
            poll_grace: Duration::from_secs(5),
            request_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(1),
        },
    )
    .unwrap()
}

fn fast() -> FlushConfig {
    FlushConfig { coalesce: Duration::from_millis(5), backoff: BackoffConfig { base: Duration::from_millis(10), cap: Duration::from_millis(80) } }
}

fn log(task: &str, n: usize) -> AgentEvent {
    AgentEvent::Log { task_id: task.into(), stream: LogStream::Engine, text: format!("line {n} of {task}") }
}

/// What the server should end up with: the pushed envelopes, in push order.
fn keys(events: &[EventEnvelope]) -> Vec<(String, u64)> {
    events.iter().map(|e| (e.event.task_id().unwrap_or("-").to_string(), e.seq)).collect()
}

/// Run the delivery loop in the background; it returns its stopping error through the handle.
fn spawn_flush(
    outbox: &Arc<Outbox>,
    client: &CloudClient,
    retries: &Arc<Mutex<Vec<Instant>>>,
) -> tokio::task::JoinHandle<TransportError> {
    let (ob, cl, rt) = (outbox.clone(), client.clone(), retries.clone());
    tokio::spawn(async move {
        flush_loop(&ob, &cl, &fast(), &move |_e: &TransportError| rt.lock().unwrap().push(Instant::now())).await
    })
}

fn open(dir: &std::path::Path) -> Arc<Outbox> {
    Arc::new(Outbox::open_in(&dir.join("outbox")).unwrap())
}

#[tokio::test]
async fn events_survive_a_server_outage_without_loss_or_reordering() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.faults().fail_events = 4; // the first four deliveries get a 503

    // More than one batch, two tasks interleaved, plus non-task events.
    let mut pushed = Vec::new();
    for i in 0..(MAX_EVENT_BATCH * 2 + 37) {
        let task = if i % 3 == 0 { "tsk_a" } else { "tsk_b" };
        pushed.push(outbox.push(log(task, i)));
        if i % 50 == 0 {
            pushed.push(outbox.push(AgentEvent::Notice { text: format!("notice {i}") }));
        }
    }
    let flusher = spawn_flush(&outbox, &client(&cloud), &retries);
    expect_within(LONG, "everything delivered", || cloud.events().len() == pushed.len() && outbox.is_empty()).await;
    flusher.abort();

    assert_eq!(keys(&cloud.events()), keys(&pushed), "no loss, no reordering");
    assert_eq!(cloud.state().duplicates, 0);
    assert!(retries.lock().unwrap().len() >= 4, "the outage was noticed and retried");
    // Per task the numbering is 1..n.
    for task in ["tsk_a", "tsk_b"] {
        let seqs: Vec<u64> = cloud.events_of(task).iter().map(|e| e.seq).collect();
        assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>(), "{task}");
    }
    // Batches never exceeded the protocol limit: at least three requests carried them.
    assert!(cloud.state().event_posts >= 3 + 4);
}

#[tokio::test]
async fn a_lost_acknowledgement_causes_a_resend_the_server_deduplicates() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.faults().lose_ack = 2; // stored, but the answer never arrives
    let pushed: Vec<EventEnvelope> = (0..30).map(|i| outbox.push(log("tsk_a", i))).collect();
    let flusher = spawn_flush(&outbox, &client(&cloud), &retries);
    expect_within(LONG, "delivery", || outbox.is_empty()).await;
    flusher.abort();
    assert_eq!(keys(&cloud.events()), keys(&pushed));
    assert!(cloud.state().duplicates >= 30, "the same events were offered again and ignored: {}", cloud.state().duplicates);
}

#[tokio::test]
async fn a_crash_loses_nothing_and_numbering_continues_after_the_restart() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let first = open(&tmp.path);
    let mut pushed: Vec<EventEnvelope> = (0..12).map(|i| first.push(log("tsk_a", i))).collect();
    pushed.push(first.push(AgentEvent::TaskState { task_id: "tsk_a".into(), state: TaskState::Running, message: None }));
    // Nothing was delivered when the process died.
    assert!(cloud.events().is_empty());
    drop(first);

    let second = open(&tmp.path);
    assert_eq!(second.pending_len(), 13, "the queue was reloaded from disk");
    assert_eq!(second.last_seq("tsk_a"), 13);
    pushed.push(second.push(log("tsk_a", 99)));
    assert_eq!(pushed.last().unwrap().seq, 14, "the sequence continues");
    let left = flush_now(&second, &client(&cloud), Duration::from_secs(10)).await;
    assert_eq!(left, 0);
    assert_eq!(keys(&cloud.events()), keys(&pushed));

    // A third start finds nothing left to send, and still numbers on.
    drop(second);
    let third = open(&tmp.path);
    assert!(third.is_empty());
    assert_eq!(third.push(log("tsk_a", 100)).seq, 15);
}

#[tokio::test]
async fn a_server_that_is_unreachable_is_retried_with_growing_pauses_until_it_returns() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.stop(); // connections are refused
    let pushed: Vec<EventEnvelope> = (0..5).map(|i| outbox.push(log("tsk_a", i))).collect();
    let flusher = spawn_flush(&outbox, &client(&cloud), &retries);
    let r = retries.clone();
    expect_within(LONG, "several failed attempts", move || r.lock().unwrap().len() >= 6).await;
    assert!(cloud.events().is_empty() && outbox.pending_len() == 5, "kept, not dropped");

    // The pauses grow, then stay within the cap (80 ms here, plus scheduling slack).
    let times = retries.lock().unwrap().clone();
    let gaps: Vec<Duration> = times.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.iter().all(|g| *g < Duration::from_millis(600)), "capped: {gaps:?}");
    assert!(gaps.last().unwrap() >= &Duration::from_millis(30), "the pause grew to near the cap: {gaps:?}");
    assert!(gaps[0] <= gaps[gaps.len() - 1] + Duration::from_millis(30), "{gaps:?}");

    cloud.restart().await;
    expect_within(LONG, "delivery after the server came back", || outbox.is_empty()).await;
    flusher.abort();
    assert_eq!(keys(&cloud.events()), keys(&pushed));
}

#[tokio::test]
async fn a_revoked_token_stops_delivery_and_keeps_the_events() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.faults().revoked = true;
    let pushed: Vec<EventEnvelope> = (0..3).map(|i| outbox.push(log("tsk_a", i))).collect();
    let flusher = spawn_flush(&outbox, &client(&cloud), &retries);
    let error = within(10, "the loop to stop", flusher).await.unwrap();
    assert!(error.is_revoked(), "{error:?}");
    assert_eq!(outbox.pending_len(), 3, "nothing was thrown away");
    assert!(retries.lock().unwrap().is_empty(), "a revoked token is not retried");

    // After pairing again the same events go out.
    cloud.faults().revoked = false;
    assert_eq!(flush_now(&outbox, &client(&cloud), Duration::from_secs(10)).await, 0);
    assert_eq!(keys(&cloud.events()), keys(&pushed));
}

#[tokio::test]
async fn a_pro_problem_stops_delivery_with_the_servers_message() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.faults().pro = Some(("pro_suspended".into(), "Your Chalk Pro subscription is paused.".into()));
    outbox.push(log("tsk_a", 1));
    let error = within(10, "the loop to stop", spawn_flush(&outbox, &client(&cloud), &retries)).await.unwrap();
    assert!(error.is_long_backoff(), "{error:?}");
    assert_eq!(error.user_message(), "Your Chalk Pro subscription is paused.");
    assert_eq!(outbox.pending_len(), 1);
}

#[tokio::test]
async fn an_event_the_server_refuses_does_not_block_the_ones_behind_it() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    let retries = Arc::new(Mutex::new(Vec::new()));
    cloud.faults().poison_text = Some("POISON".into());
    let good_before = outbox.push(log("tsk_a", 1));
    outbox.push(AgentEvent::Log { task_id: "tsk_a".into(), stream: LogStream::Engine, text: "this has POISON in it".into() });
    let good_after = outbox.push(log("tsk_a", 3));
    let flusher = spawn_flush(&outbox, &client(&cloud), &retries);
    expect_within(LONG, "delivery", || outbox.is_empty()).await;
    flusher.abort();
    assert_eq!(keys(&cloud.events()), keys(&[good_before, good_after]));
    let rejected = std::fs::read_to_string(tmp.path.join("outbox/rejected.jsonl")).unwrap();
    assert!(rejected.contains("POISON") && rejected.contains("HTTP 400"), "kept for diagnosis: {rejected}");
}

#[tokio::test]
async fn long_text_is_truncated_to_the_protocol_limit_before_it_is_stored() {
    let tmp = tmp();
    let cloud = MockCloud::start().await;
    let outbox = open(&tmp.path);
    outbox.push(AgentEvent::Log { task_id: "tsk_a".into(), stream: LogStream::Stdout, text: "x".repeat(MAX_LOG_CHARS * 3) });
    assert_eq!(flush_now(&outbox, &client(&cloud), Duration::from_secs(10)).await, 0);
    match &cloud.events()[0].event {
        AgentEvent::Log { text, .. } => assert!(text.chars().count() <= MAX_LOG_CHARS, "{}", text.chars().count()),
        other => panic!("{other:?}"),
    }
}
