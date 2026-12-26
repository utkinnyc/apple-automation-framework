use ios_protocol::{
    Operation,
    wire::{self, runner_server::Runner},
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tonic::{Code, Request, Response, Status, metadata::MetadataMap};

pub const BUNDLE: &str = "com.example.demo";
pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
pub type Calls = Arc<Mutex<Vec<(String, Operation)>>>;
type Reply<T> = Result<Response<T>, Status>;

#[derive(Clone, Default)]
pub struct Fake {
    pub token: String,
    pub calls: Calls,
    pub done: Option<PathBuf>,
    pub failure: Option<Code>,
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

impl Fake {
    fn reply<T, R>(&self, req: Request<T>, op: Operation, body: R) -> Reply<R> {
        let meta = req.metadata();
        assert_eq!(
            meta.get("authorization").unwrap(),
            &format!("Bearer {}", self.token)
        );
        assert_eq!(meta.get("x-runner-version").unwrap(), "1");
        let id = meta.get("x-request-id").unwrap();
        let mut calls = self.calls.lock().unwrap();
        let text = id.to_str().unwrap();
        assert_eq!(text.len(), 32);
        assert!(!calls.iter().any(|(old, _)| old == text));
        calls.push((text.to_owned(), op));
        let mut headers = MetadataMap::new();
        headers.insert("x-request-id", id.clone());
        headers.insert("x-runner-version", "1".parse().unwrap());
        if let Some(code) = self.failure {
            if code == Code::FailedPrecondition {
                headers.insert("x-runner-code", "NOT_FOREGROUND".parse().unwrap());
                headers.insert("x-dispatched", "no".parse().unwrap());
            } else {
                headers.clear();
            }
            return Err(Status::with_metadata(code, "sensitive fixture", headers));
        }
        let mut response = Response::new(body);
        *response.metadata_mut() = headers;
        Ok(response)
    }
}

const ACK: wire::Acknowledgement = wire::Acknowledgement { completed: true };

#[tonic::async_trait]
impl Runner for Fake {
    async fn ping(&self, req: Request<wire::Empty>) -> Reply<wire::Readiness> {
        self.reply(req, Operation::Ping, wire::Readiness { ready: true })
    }

    async fn open(&self, req: Request<wire::Empty>) -> Reply<wire::Application> {
        self.reply(
            req,
            Operation::Open,
            wire::Application {
                app_bundle_id: BUNDLE.into(),
            },
        )
    }

    async fn snapshot(&self, req: Request<wire::Empty>) -> Reply<wire::Screen> {
        self.reply(
            req,
            Operation::Snapshot,
            wire::Screen {
                app_bundle_id: BUNDLE.into(),
                viewport: Some(wire::Viewport {
                    width: 390.,
                    height: 844.,
                }),
                keyboard: Some(wire::Keyboard {
                    kind: "absent".into(),
                    frame: None,
                }),
                ..Default::default()
            },
        )
    }

    async fn screenshot(&self, req: Request<wire::Empty>) -> Reply<wire::Image> {
        self.reply(
            req,
            Operation::Screenshot,
            wire::Image {
                png: PNG.into(),
                viewport: None,
            },
        )
    }

    async fn press(&self, req: Request<wire::PressRequest>) -> Reply<wire::Acknowledgement> {
        let p = req.get_ref();
        let op = Operation::Press {
            x: p.x.unwrap(),
            y: p.y.unwrap(),
            settle: p.settle.unwrap(),
        };
        self.reply(req, op, ACK)
    }

    async fn pan(&self, req: Request<wire::PanRequest>) -> Reply<wire::Acknowledgement> {
        let p = req.get_ref();
        let op = Operation::Pan {
            x: p.x.unwrap(),
            y: p.y.unwrap(),
            dx: p.dx.unwrap(),
            dy: p.dy.unwrap(),
            duration_ms: p.duration_ms,
        };
        self.reply(req, op, ACK)
    }

    async fn clear(&self, req: Request<wire::ClearRequest>) -> Reply<wire::Acknowledgement> {
        let p = req.get_ref();
        let op = Operation::Clear {
            reference: p.r#ref.clone(),
            expected: p.expected.clone(),
        };
        self.reply(req, op, ACK)
    }

    async fn close(&self, req: Request<wire::CloseRequest>) -> Reply<wire::Acknowledgement> {
        let keep_open = req.get_ref().keep_open.unwrap();
        let reply = self.reply(req, Operation::Close { keep_open }, ACK)?;
        if let Some(path) = &self.done {
            std::fs::write(path, "").unwrap();
        }
        Ok(reply)
    }
}
