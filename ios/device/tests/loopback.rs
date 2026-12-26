//! Execute only against explicit loopback fixtures in a clean child environment.
mod support;
use ios_protocol::{Operation, wire::runner_server::RunnerServer};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt, process::Command};
use support::{BUNDLE, Fake, PNG};
use tonic::transport::{Server, server::TcpIncoming};

fn cli() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ios-device"));
    c.env_clear()
        .env("IOS_AUTOMATION_ROOT", "/nonexistent/fixture-only");
    c
}

#[test]
fn diagnostics_round_trip_without_a_project_or_native_settings() {
    let rt = support::runtime();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let fake = Fake {
        token: "a".repeat(64),
        ..Default::default()
    };
    let calls = fake.calls.clone();
    rt.spawn(
        Server::builder()
            .add_service(RunnerServer::new(fake))
            .serve_with_incoming(TcpIncoming::from(listener)),
    );
    let path = std::env::temp_dir().join(format!("ios-fixture-{}.png", std::process::id()));
    let cases = [
        (
            vec!["--mode", "screenshot", "observe", path.to_str().unwrap()],
            Operation::Screenshot,
            json!({"saved":true,"viewport":null}),
        ),
        (vec!["open"], Operation::Open, json!({"appBundleId":BUNDLE})),
        (vec!["ping"], Operation::Ping, json!({"ready":true})),
        (
            vec!["snapshot"],
            Operation::Snapshot,
            json!({"appBundleId":BUNDLE,"nodes":[], "viewport":{"width":390.,"height":844.}, "keyboard":{"kind":"absent"}}),
        ),
        (
            vec!["press", "15", "22.5"],
            Operation::Press {
                x: 15.,
                y: 22.5,
                settle: true,
            },
            json!({}),
        ),
        (
            vec!["pan", "1", "2", "3", "-1", "400"],
            Operation::Pan {
                x: 1.,
                y: 2.,
                dx: 3.,
                dy: -1.,
                duration_ms: 400,
            },
            json!({}),
        ),
        (
            vec!["screenshot", path.to_str().unwrap()],
            Operation::Screenshot,
            json!({"saved":true}),
        ),
        (
            vec!["close"],
            Operation::Close { keep_open: false },
            json!({}),
        ),
    ];
    for (i, (args, op, data)) in cases.into_iter().enumerate() {
        let out = cli()
            .env("IOS_RUNNER_ENDPOINT", &addr)
            .env("IOS_RUNNER_TOKEN", "a".repeat(64))
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty());
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), i + 1);
        assert_eq!(recorded[i].1, op);
        drop(recorded);
        let actual: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(actual, data);
        if op == Operation::Screenshot {
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
            assert_eq!(fs::read(&path).unwrap(), PNG);
            fs::remove_file(&path).unwrap();
        }
    }
}

#[test]
fn malformed_overrides_and_invalid_gestures_fail_closed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    for (addr, token, args, code) in [
        (
            "192.0.2.1:8765",
            Some("a".repeat(64)),
            vec!["open"],
            "CONFIGURATION",
        ),
        (
            "127.0.0.1:0",
            Some("a".repeat(64)),
            vec!["open"],
            "CONFIGURATION",
        ),
        (address.as_str(), None, vec!["open"], "CONFIGURATION"),
        (
            address.as_str(),
            Some("bad".into()),
            vec!["open"],
            "INVALID_REQUEST",
        ),
        (
            address.as_str(),
            Some("a".repeat(64)),
            vec!["press", "NaN", "1"],
            "INVALID_REQUEST",
        ),
        (
            address.as_str(),
            Some("a".repeat(64)),
            vec!["pan", "1", "1", "0", "0", "500"],
            "INVALID_REQUEST",
        ),
        (
            address.as_str(),
            Some("a".repeat(64)),
            vec!["pan", "1", "1", "1", "0", "60001"],
            "INVALID_REQUEST",
        ),
    ] {
        let mut cmd = cli();
        cmd.env("IOS_RUNNER_ENDPOINT", addr);
        if let Some(value) = token {
            cmd.env("IOS_RUNNER_TOKEN", value);
        }
        let out = cmd.args(args).output().unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["code"], code);
        assert_eq!(err["error"]["dispatched"], "no");
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn screenshot_mode_rejects_tree_and_clear_before_connecting() {
    use ios_device::{Device, Manager, ObservationMode};
    let mut manager = Manager::new(std::path::Path::new("/nonexistent/fixture-only"))
        .with_mode(ObservationMode::Screenshot);
    for op in [
        Operation::Snapshot,
        Operation::Clear {
            reference: "e3".into(),
            expected: "draft".into(),
        },
    ] {
        assert_eq!(manager.execute(op).unwrap_err().code, "OBSERVATION_MODE");
    }
    for (mode, args, code) in [
        ("screenshot", vec!["snapshot"], "OBSERVATION_MODE"),
        ("screenshot", vec!["observe"], "USAGE"),
        ("accessibility", vec!["observe", "unexpected.png"], "USAGE"),
        ("hybrid", vec!["observe"], "CONFIGURATION"),
    ] {
        let out = cli()
            .env("IOS_OBSERVATION_MODE", mode)
            .env("IOS_RUNNER_ENDPOINT", "127.0.0.1:1")
            .env("IOS_RUNNER_TOKEN", "a".repeat(64))
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["error"]["code"], code);
        assert_eq!(err["error"]["dispatched"], "no");
    }
}
