//! Real HTTP/2 on an ephemeral loopback socket, with a synthetic runner.
use ios_protocol::{
    Dispatched, MAX_REQUEST, MAX_RESPONSE, Operation, RunnerClient,
    wire::{
        self,
        runner_server::{Runner, RunnerServer},
    },
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tonic::{
    Code, Request, Response, Status,
    metadata::MetadataMap,
    transport::{Channel, Server, server::TcpIncoming},
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const BUNDLE: &str = "com.example.demo";
type Reply<T> = Result<Response<T>, Status>;

#[derive(Default, Clone)]
struct Fake {
    calls: Arc<AtomicUsize>,
}

impl Fake {
    fn reply<T, R>(&self, request: Request<T>, body: R) -> Reply<R> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let meta = request.metadata();
        assert_eq!(
            meta.get("authorization").unwrap(),
            &format!("Bearer {TOKEN}")
        );
        assert_eq!(meta.get("x-runner-version").unwrap(), "1");
        let id = meta.get("x-request-id").unwrap();
        let mut headers = MetadataMap::new();
        headers.insert("x-runner-version", "1".parse().unwrap());
        headers.insert("x-request-id", id.clone());
        match id.to_str().unwrap() {
            "wrong-id" => {
                headers.insert("x-request-id", "other".parse().unwrap());
            }
            "wrong-version" => {
                headers.insert("x-runner-version", "2".parse().unwrap());
            }
            "duplicate" => {
                headers.append("x-request-id", id.clone());
            }
            "missing" => headers.clear(),
            "lost" => return Err(Status::unavailable("private diagnostics")),
            "conflict" => {
                headers.insert("x-dispatched", "no".parse().unwrap());
            }
            "uncertain" | "misleading" | "double-dispatch" | "replayed" => {
                let reason = if id == "replayed" {
                    "DUPLICATE_ID"
                } else {
                    "NOT_FOREGROUND"
                };
                headers.insert("x-runner-code", reason.parse().unwrap());
                headers.insert(
                    "x-dispatched",
                    if id == "uncertain" { "unknown" } else { "no" }
                        .parse()
                        .unwrap(),
                );
                if id == "double-dispatch" {
                    headers.append("x-dispatched", "unknown".parse().unwrap());
                }
                let code = if id == "misleading" {
                    Code::Unavailable
                } else {
                    Code::FailedPrecondition
                };
                return Err(Status::with_metadata(code, "private diagnostics", headers));
            }
            _ => {}
        }
        let mut reply = Response::new(body);
        *reply.metadata_mut() = headers;
        Ok(reply)
    }
}

#[tonic::async_trait]
impl Runner for Fake {
    async fn ping(&self, req: Request<wire::Empty>) -> Reply<wire::Readiness> {
        self.reply(req, wire::Readiness { ready: true })
    }
    async fn open(&self, req: Request<wire::Empty>) -> Reply<wire::Application> {
        self.reply(
            req,
            wire::Application {
                app_bundle_id: BUNDLE.into(),
            },
        )
    }
    async fn snapshot(&self, req: Request<wire::Empty>) -> Reply<wire::Screen> {
        let id = req.metadata().get("x-request-id").unwrap();
        if id == "example-2" {
            let fixture: Value =
                serde_json::from_str(include_str!("../examples/error.json")).unwrap();
            let mut status = Status::failed_precondition("private diagnostics");
            assert_eq!(fixture["status"], "FAILED_PRECONDITION");
            for key in [
                "x-request-id",
                "x-runner-version",
                "x-dispatched",
                "x-runner-code",
            ] {
                status.metadata_mut().insert(
                    key,
                    fixture["metadata"][key].as_str().unwrap().parse().unwrap(),
                );
            }
            return Err(status);
        }
        let mut screen = wire::Screen {
            app_bundle_id: BUNDLE.into(),
            viewport: Some(wire::Viewport {
                width: 390.,
                height: 844.,
            }),
            keyboard: Some(wire::Keyboard {
                kind: "absent".into(),
                frame: None,
            }),
            visibility: (id == "visible").then(wire::Visibility::default),
            nodes: vec![wire::Node {
                r#type: "Application".into(),
                r#ref: "e1".into(),
                label: Some("Demo".into()),
                rect: Some(wire::Rect {
                    width: 390.,
                    height: 844.,
                    ..Default::default()
                }),
                enabled: (id == "visible").then_some(false),
                ..Default::default()
            }],
        };
        if id == "bad-ref" {
            screen.nodes.push(screen.nodes[0].clone());
        }
        if id == "bad-edge" {
            screen.visibility = Some(wire::Visibility {
                reasons: vec!["scroll-hidden".into()],
            });
        }
        self.reply(req, screen)
    }
    async fn screenshot(&self, req: Request<wire::Empty>) -> Reply<wire::Image> {
        let png = match req
            .metadata()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap()
        {
            "oversize" => vec![0; MAX_RESPONSE],
            "missing-image" => vec![],
            _ => vec![137, 80, 78, 71, 0, 255],
        };
        self.reply(
            req,
            wire::Image {
                png,
                viewport: None,
            },
        )
    }
    async fn press(&self, req: Request<wire::PressRequest>) -> Reply<wire::Acknowledgement> {
        assert_eq!(
            *req.get_ref(),
            wire::PressRequest {
                x: Some(0.),
                y: Some(4.),
                settle: Some(false)
            }
        );
        if req.metadata().get("x-request-id").unwrap() == "hang" {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // Freeze time only after the request reaches the fake.
            tokio::time::pause();
            return std::future::pending().await;
        }
        let completed = req.metadata().get("x-request-id").unwrap() != "empty";
        self.reply(req, wire::Acknowledgement { completed })
    }
    async fn pan(&self, req: Request<wire::PanRequest>) -> Reply<wire::Acknowledgement> {
        assert_eq!(
            *req.get_ref(),
            wire::PanRequest {
                x: Some(1.),
                y: Some(8.),
                dx: Some(0.),
                dy: Some(-4.),
                duration_ms: 75
            }
        );
        self.reply(req, wire::Acknowledgement { completed: true })
    }
    async fn clear(&self, req: Request<wire::ClearRequest>) -> Reply<wire::Acknowledgement> {
        assert_eq!(req.get_ref().r#ref, "e1");
        assert_eq!(req.get_ref().expected, "draft");
        self.reply(req, wire::Acknowledgement { completed: true })
    }
    async fn close(&self, req: Request<wire::CloseRequest>) -> Reply<wire::Acknowledgement> {
        assert_eq!(req.get_ref().keep_open, Some(false));
        self.reply(req, wire::Acknowledgement { completed: true })
    }
}

async fn start() -> (Channel, Fake) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let fake = Fake::default();
    let server = RunnerServer::new(fake.clone())
        .max_decoding_message_size(MAX_REQUEST)
        // Allow an oversized image through so the client must enforce its own limit.
        .max_encoding_message_size(MAX_RESPONSE + 64);
    tokio::spawn(
        Server::builder()
            .add_service(server)
            .serve_with_incoming(TcpIncoming::from(listener)),
    );
    (
        Channel::from_shared(url).unwrap().connect().await.unwrap(),
        fake,
    )
}

fn press() -> Operation {
    Operation::Press {
        x: 0.,
        y: 4.,
        settle: false,
    }
}

#[tokio::test]
async fn all_operations_cross_http2_and_preserve_client_json() {
    let (channel, fake) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, Some(BUNDLE.into())).unwrap();
    assert_eq!(
        client.execute("1", Operation::Ping).await.unwrap(),
        json!({"ready":true})
    );
    assert_eq!(
        client.execute("2", Operation::Open).await.unwrap(),
        json!({"appBundleId":BUNDLE})
    );
    let example: Value = serde_json::from_str(include_str!("../examples/request.json")).unwrap();
    let expected: Value = serde_json::from_str(include_str!("../examples/response.json")).unwrap();
    assert_eq!(example["method"], "/automation.runner.v1.Runner/Snapshot");
    assert_eq!(
        example["metadata"]["authorization"],
        format!("Bearer {TOKEN}")
    );
    assert_eq!(example["metadata"]["x-runner-version"], "1");
    assert_eq!(example["body"], json!({}));
    let id = example["metadata"]["x-request-id"].as_str().unwrap();
    assert_eq!(
        client.execute(id, Operation::Snapshot).await.unwrap(),
        expected
    );
    let visible = client
        .execute("visible", Operation::Snapshot)
        .await
        .unwrap();
    assert_eq!(visible["visibility"]["reasons"], json!([]));
    assert_eq!(visible["nodes"][0]["enabled"], false);
    assert_eq!(
        client.execute("3", Operation::Screenshot).await.unwrap(),
        json!({"png":[137,80,78,71,0,255]})
    );
    let operations = [
        press(),
        Operation::Pan {
            x: 1.,
            y: 8.,
            dx: 0.,
            dy: -4.,
            duration_ms: 75,
        },
        Operation::Clear {
            reference: "e1".into(),
            expected: "draft".into(),
        },
        Operation::Close { keep_open: false },
    ];
    for op in operations {
        assert_eq!(client.execute(op.name(), op).await.unwrap(), json!({}));
    }
    assert_eq!(fake.calls.load(Ordering::SeqCst), 9);
}

#[tokio::test]
async fn unverified_outcomes_never_trigger_a_second_tap() {
    let (channel, fake) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, None).unwrap();
    let ids = [
        "wrong-id",
        "wrong-version",
        "missing",
        "duplicate",
        "lost",
        "uncertain",
        "misleading",
        "conflict",
        "double-dispatch",
        "replayed",
        "empty",
    ];
    for id in ids {
        let err = client.execute(id, press()).await.unwrap_err();
        assert_eq!(err.dispatched, Dispatched::Unknown, "{id}");
        assert!(!err.message.contains("private"));
    }
    assert_eq!(fake.calls.load(Ordering::SeqCst), ids.len());
}

#[tokio::test]
async fn matching_rejection_keeps_the_code_and_redacts_the_message() {
    let (channel, _) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, None).unwrap();
    let err = client
        .execute("example-2", Operation::Snapshot)
        .await
        .unwrap_err();
    assert_eq!(err.dispatched, Dispatched::No);
    assert_eq!(err.code, "NOT_FOREGROUND");
    assert!(!err.message.contains("private"));
}

#[tokio::test]
async fn client_rejects_missing_and_oversized_images() {
    let (channel, _) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, None).unwrap();
    for id in ["missing-image", "oversize"] {
        let err = client.execute(id, Operation::Screenshot).await.unwrap_err();
        assert_eq!(err.dispatched, Dispatched::Unknown);
    }
}

#[tokio::test]
async fn invalid_requests_are_rejected_locally() {
    let (channel, fake) = start().await;
    for token in ["", &"A".repeat(64), &"z".repeat(64), &"0".repeat(63)] {
        assert!(RunnerClient::new(channel.clone(), token, None).is_err());
    }
    let mut client = RunnerClient::new(channel, TOKEN, Some("wrong.bundle".into())).unwrap();
    let cases = [
        ("", press()),
        ("bad\nid", press()),
        (
            "1",
            Operation::Press {
                x: f64::NAN,
                y: 0.,
                settle: true,
            },
        ),
        (
            "2",
            Operation::Pan {
                x: 0.,
                y: 0.,
                dx: -1.,
                dy: 0.,
                duration_ms: 4,
            },
        ),
        (
            "3",
            Operation::Clear {
                reference: "e1".into(),
                expected: "x".repeat(MAX_REQUEST),
            },
        ),
        (
            "4",
            Operation::Clear {
                reference: "e0".into(),
                expected: "draft".into(),
            },
        ),
    ];
    for (id, op) in cases {
        assert_eq!(
            client.execute(id, op).await.unwrap_err().dispatched,
            Dispatched::No
        );
    }
    assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
    for op in [Operation::Open, Operation::Snapshot] {
        assert_eq!(
            client.execute(op.name(), op).await.unwrap_err().dispatched,
            Dispatched::Unknown
        );
    }
}

#[tokio::test]
async fn deadline_expires_without_repeating_the_press() {
    let (channel, fake) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, None).unwrap();
    let err = client.execute("hang", press()).await.unwrap_err();
    assert_eq!(err.code, "TIMEOUT");
    assert_eq!(err.dispatched, Dispatched::Unknown);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reject_ambiguous_screens() {
    let (channel, _) = start().await;
    let mut client = RunnerClient::new(channel, TOKEN, None).unwrap();
    for id in ["bad-ref", "bad-edge"] {
        let err = client.execute(id, Operation::Snapshot).await.unwrap_err();
        assert_eq!(err.code, "INVALID_RESPONSE");
        assert_eq!(err.dispatched, Dispatched::Unknown);
    }
}
