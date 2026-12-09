//! The transport client against a mock Chalk Cloud: pairing, hello, long-polled commands, typed
//! errors, and the persisted command log.

mod common;

use chalk_agent::devdir::DevDir;
use chalk_agent::transport::{ClientConfig, CloudClient, CommandLog, HelloInputs, TransportError, build_hello, normalize_server_url};
use chalk_protocol::{ClaimRequest, Command, PROTOCOL_VERSION};
use common::agent_rt::*;
use common::tmp;
use std::time::{Duration, Instant};

fn config() -> ClientConfig {
    ClientConfig {
        poll_wait: Duration::from_secs(1),
        poll_grace: Duration::from_secs(5),
        request_timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
    }
}

fn client(cloud: &MockCloud) -> CloudClient {
    CloudClient::with_config(&cloud.url(), Some(DEVICE_TOKEN.to_string()), config()).unwrap()
}

fn hello_inputs() -> HelloInputs {
    HelloInputs {
        device_name: "Test Laptop".into(),
        engines: vec![],
        projects: vec![],
        authorized_roots: vec!["~/dev".into()],
        running_tasks: vec!["tsk_1".into()],
        max_concurrent_tasks: 3,
    }
}

#[tokio::test]
async fn a_valid_code_is_exchanged_for_a_token_and_a_bad_one_is_refused_with_the_reason() {
    let cloud = MockCloud::start().await;
    let anonymous = CloudClient::with_config(&cloud.url(), None, config()).unwrap();
    let request = ClaimRequest {
        code: GOOD_CODE.into(),
        device_name: "Test Laptop".into(),
        platform: "macos".into(),
        agent_version: chalk_agent::VERSION.into(),
        protocol: PROTOCOL_VERSION,
    };
    let response = anonymous.claim(&request).await.unwrap();
    assert_eq!(response.device_id, DEVICE_ID);
    assert_eq!(response.token, DEVICE_TOKEN);
    assert_eq!(cloud.state().claims, vec![request.clone()]);

    let bad = ClaimRequest { code: "WRONG".into(), ..request };
    match anonymous.claim(&bad).await {
        Err(TransportError::Rejected { status: 400, code, message }) => {
            assert_eq!(code.as_deref(), Some("invalid_code"));
            assert!(message.contains("invalid or has expired"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn hello_carries_the_token_and_the_state_it_was_given() {
    let cloud = MockCloud::start().await;
    let c = client(&cloud);
    let hello = build_hello(hello_inputs());
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.agent_version, chalk_agent::VERSION);
    assert_eq!(hello.capabilities.features, vec!["git".to_string(), "watch".to_string()]);
    assert_eq!(hello.capabilities.os, std::env::consts::OS);
    assert_eq!(hello.capabilities.max_concurrent_tasks, 3);
    let response = c.hello(&hello).await.unwrap();
    assert_eq!(response.device_id, DEVICE_ID);
    let seen = cloud.hellos();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].device_name, "Test Laptop");
    assert_eq!(seen[0].running_tasks, vec!["tsk_1".to_string()]);
    assert_eq!(seen[0].authorized_roots, vec!["~/dev".to_string()]);
    // The token travels only as a bearer credential.
    assert!(cloud.state().bearers.iter().all(|b| b == DEVICE_TOKEN));
}

#[tokio::test]
async fn a_missing_or_wrong_token_and_a_revoked_device_are_unauthorized() {
    let cloud = MockCloud::start().await;
    let hello = build_hello(hello_inputs());
    let none = CloudClient::with_config(&cloud.url(), None, config()).unwrap();
    assert!(matches!(none.hello(&hello).await, Err(TransportError::Unauthorized(_))));
    let wrong = CloudClient::with_config(&cloud.url(), Some("not-the-token".into()), config()).unwrap();
    let err = wrong.hello(&hello).await.unwrap_err();
    assert!(err.is_revoked() && !err.is_retryable());
    assert!(err.user_message().contains("pair"), "{}", err.user_message());
    cloud.faults().revoked = true;
    let err = client(&cloud).commands(0).await.unwrap_err();
    assert!(err.is_revoked(), "{err:?}");
    assert!(!format!("{err} {err:?}").contains(DEVICE_TOKEN), "the token never appears in an error");
}

#[tokio::test]
async fn a_pro_problem_backs_off_for_a_long_time_and_shows_the_servers_message() {
    let cloud = MockCloud::start().await;
    *cloud.faults() = chalk_agent_faults(Some(("pro_suspended", "Your Chalk Pro subscription is paused.")));
    let err = client(&cloud).hello(&build_hello(hello_inputs())).await.unwrap_err();
    match &err {
        TransportError::ProRequired { code, message } => {
            assert_eq!(code, "pro_suspended");
            assert_eq!(message, "Your Chalk Pro subscription is paused.");
        }
        other => panic!("{other:?}"),
    }
    assert!(err.is_long_backoff() && !err.is_retryable() && !err.is_revoked());
    assert_eq!(err.user_message(), "Your Chalk Pro subscription is paused.");
    // Same for a different code.
    *cloud.faults() = chalk_agent_faults(Some(("pro_required", "Build Pro is for Chalk Pro members.")));
    assert!(client(&cloud).commands(0).await.unwrap_err().is_long_backoff());
}

fn chalk_agent_faults(pro: Option<(&str, &str)>) -> Faults {
    Faults { pro: pro.map(|(c, m)| (c.to_string(), m.to_string())), ..Faults::default() }
}

#[tokio::test]
async fn protocol_mismatch_and_server_trouble_are_told_apart() {
    let cloud = MockCloud::start().await;
    let mut hello = build_hello(hello_inputs());
    hello.protocol = 99;
    let err = client(&cloud).hello(&hello).await.unwrap_err();
    assert!(matches!(err, TransportError::ProtocolUnsupported(_)), "{err:?}");
    assert!(err.is_long_backoff());

    cloud.faults().hello_status = Some(503);
    let err = client(&cloud).hello(&build_hello(hello_inputs())).await.unwrap_err();
    assert!(err.is_retryable(), "{err:?}");
    cloud.faults().hello_status = Some(400);
    let err = client(&cloud).hello(&build_hello(hello_inputs())).await.unwrap_err();
    assert!(matches!(err, TransportError::Rejected { status: 400, .. }) && !err.is_retryable(), "{err:?}");

    // A server that is not there is a network problem, to be retried.
    let port = cloud.port;
    drop(cloud);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let gone = CloudClient::with_config(&format!("http://127.0.0.1:{port}"), Some(DEVICE_TOKEN.into()), config()).unwrap();
    let err = gone.commands(0).await.unwrap_err();
    assert!(matches!(err, TransportError::Network(_)) && err.is_retryable(), "{err:?}");
}

#[tokio::test]
async fn commands_are_long_polled_and_acknowledged_by_the_cursor() {
    let cloud = MockCloud::start().await;
    let c = client(&cloud);
    // Nothing queued: the poll is held open for a moment, then returns empty.
    let started = Instant::now();
    let empty = c.commands(0).await.unwrap();
    assert!(empty.commands.is_empty());
    assert!(started.elapsed() >= Duration::from_millis(150), "held open: {:?}", started.elapsed());

    // A command queued while the poll is waiting arrives at once.
    let c2 = c.clone();
    let poll = tokio::spawn(async move { c2.commands(0).await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let queued = cloud.push(Command::CancelTask { task_id: "tsk_1".into() });
    let batch = within(5, "the poll", poll).await.unwrap().unwrap();
    assert_eq!(batch.commands, vec![queued.clone()]);

    // Not acknowledged yet: it is delivered again (at least once)...
    let again = c.commands_waiting(0, Duration::ZERO).await.unwrap();
    assert_eq!(again.commands.len(), 1);
    // ...and gone once the cursor passes it.
    let done = c.commands_waiting(queued.seq, Duration::ZERO).await.unwrap();
    assert!(done.commands.is_empty());
    assert_eq!(cloud.state().polls.last(), Some(&queued.seq));
    assert!(cloud.state().queue.is_empty(), "acknowledged commands are dropped by the server");

    // Several commands come in order.
    cloud.push(Command::DiscoverProjects);
    cloud.push(Command::RefreshProject { project_id: "prj_1".into() });
    let batch = c.commands_waiting(queued.seq, Duration::ZERO).await.unwrap();
    assert_eq!(batch.commands.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![2, 3]);
}

#[tokio::test]
async fn handled_command_ids_and_the_cursor_survive_a_restart() {
    let tmp = tmp();
    let dev = DevDir::open(tmp.path.join("agent")).unwrap();
    let cloud = MockCloud::start().await;
    let one = cloud.push(Command::DiscoverProjects);
    let two = cloud.push(Command::CancelTask { task_id: "t".into() });

    let log = CommandLog::open(&dev).unwrap();
    assert_eq!(log.cursor(), 0);
    assert!(!log.is_handled(&one.id));
    log.record(&one);
    assert!(log.is_handled(&one.id) && log.cursor() == 1);
    drop(log);

    // "Restart": the same directory, a new object.
    let log = CommandLog::open(&dev).unwrap();
    assert_eq!(log.cursor(), 1);
    assert!(log.is_handled(&one.id), "a redelivered command is recognised");
    assert!(!log.is_handled(&two.id));
    log.record(&two);
    log.record(&one); // recording an old command again never moves the cursor back
    assert_eq!(log.cursor(), 2);
    // After a server-side reset the cursor never claims more than the server has.
    log.clamp_cursor(1);
    assert_eq!(log.cursor(), 1);
    assert_eq!(CommandLog::open(&dev).unwrap().cursor(), 1);
}

#[test]
fn only_https_or_loopback_http_servers_are_accepted() {
    assert_eq!(normalize_server_url("https://chalk.example.com/").unwrap(), "https://chalk.example.com");
    assert!(normalize_server_url("http://127.0.0.1:8080").is_ok());
    assert!(normalize_server_url("http://localhost:3000").is_ok());
    for bad in ["http://chalk.example.com", "ftp://x.test", "https://user:pw@x.test", "not a url", ""] {
        assert!(matches!(normalize_server_url(bad), Err(TransportError::InvalidServer(_))), "{bad}");
    }
    let c = CloudClient::new("https://chalk.example.com", Some(DEVICE_TOKEN.into())).unwrap();
    assert!(!format!("{c:?}").contains(DEVICE_TOKEN), "the token is hidden in Debug output");
}
