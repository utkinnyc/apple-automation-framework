//! Cross-language gate. Run via ios/check-native after building the CLI and replay server.
use ios_protocol::{Dispatched, Operation, RunnerClient, wire};
use serde_json::Value;
use std::{
    env, fs,
    io::Read,
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tonic::transport::Channel;

struct Replay {
    root: PathBuf,
    server: Child,
    addr: SocketAddr,
    token: String,
}

impl Drop for Replay {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Replay {
    async fn start(screen: Value) -> (Self, Channel) {
        Self::start_in_mode(screen, "accessibility").await
    }

    async fn start_in_mode(screen: Value, mode: &str) -> (Self, Channel) {
        let fake = PathBuf::from(env::var_os("IOS_SWIFT_REPLAY").expect("use check-native"))
            .canonicalize()
            .unwrap();
        let mut entropy = [0u8; 32];
        fs::File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut entropy)
            .unwrap();
        let token = entropy
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let root = env::temp_dir().join(format!("ios-native-{}", &token[..16]));
        fs::create_dir(&root).unwrap();
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let fixture = root.join("fixture.json");
        fs::write(&fixture, serde_json::to_vec(&screen).unwrap()).unwrap();
        let server = Command::new(fake)
            .arg(fixture)
            .current_dir(&root)
            .env_clear()
            .env("IOS_RUNNER_PORT", addr.port().to_string())
            .env("IOS_OBSERVATION_MODE", mode)
            .env("IOS_RUNNER_TOKEN", &token)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let mut run = Self {
            root,
            server,
            addr,
            token,
        };
        let channel = tokio::time::timeout(Duration::from_secs(10), run.connect())
            .await
            .expect("Swift replay did not start");
        let mut client = RunnerClient::new(channel.clone(), &run.token, None).unwrap();
        let pong = client.execute("startup", Operation::Ping).await.unwrap();
        assert_eq!(pong["ready"], true);
        (run, channel)
    }

    async fn connect(&mut self) -> Channel {
        let endpoint = Channel::from_shared(format!("http://{}", self.addr)).unwrap();
        loop {
            assert!(
                self.server.try_wait().unwrap().is_none(),
                "Swift replay exited before readiness"
            );
            if let Ok(channel) = endpoint.connect().await {
                return channel;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn expect_shutdown(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(status) = self.server.try_wait().unwrap() {
                    assert!(status.success(), "Swift replay failed on Close: {status}");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("Swift replay did not exit after Close");
    }

    fn cli(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_ios-device"))
            .current_dir(&self.root)
            .env_clear()
            .env("HOME", &self.root)
            .env("PATH", "/nonexistent")
            .env("IOS_AUTOMATION_ROOT", &self.root)
            .env("IOS_RUNNER_ENDPOINT", self.addr.to_string())
            .env("IOS_RUNNER_TOKEN", &self.token)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn example() -> Value {
    serde_json::from_str(include_str!("../../../protocol/examples/notes.json")).unwrap()
}

#[tokio::test]
#[ignore = "requires the locally built Swift replay server"]
async fn swift_wire_round_trip() {
    let mut screen = example();
    // Unknown visibility must stay absent. Diagnostics tests a known empty list.
    screen.as_object_mut().unwrap().remove("visibility");
    screen["nodes"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "type":"TextView","depth":1,"ref":"e4","value":"demo draft",
            "enabled":true,"editable":true,"focused":false,"rect":{"x":10.0,"y":40.0,"width":300.0,"height":40.0}
        }));
    let (mut replay, channel) = Replay::start(screen.clone()).await;
    let mut unauthorized = RunnerClient::new(channel.clone(), &"0".repeat(64), None).unwrap();
    let denied = unauthorized
        .execute("unauth", Operation::Open)
        .await
        .unwrap_err();
    assert_eq!(denied.code, "UNAUTHORIZED");
    assert_eq!(denied.dispatched, Dispatched::No);
    let bundle = screen["appBundleId"].as_str().unwrap().to_owned();
    let mut client = RunnerClient::new(channel, &replay.token, Some(bundle)).unwrap();
    assert_eq!(
        client.execute("open", Operation::Open).await.unwrap()["appBundleId"],
        screen["appBundleId"]
    );
    let press = Operation::Press {
        x: 150.5,
        y: 180.75,
        settle: false,
    };
    client.execute("press", press.clone()).await.unwrap();
    let duplicate = client.execute("press", press).await.unwrap_err();
    assert_eq!(duplicate.code, "DUPLICATE_ID");
    assert_eq!(duplicate.dispatched, Dispatched::Unknown);
    client
        .execute(
            "pan",
            Operation::Pan {
                x: 150.0,
                y: 200.0,
                dx: 1.0,
                dy: -100.0,
                duration_ms: 450,
            },
        )
        .await
        .unwrap();
    let image = client
        .execute("screenshot", Operation::Screenshot)
        .await
        .unwrap();
    assert_eq!(image["viewport"]["width"], screen["viewport"]["width"]);
    assert_eq!(image["viewport"]["height"], screen["viewport"]["height"]);
    assert_eq!(&image["png"].as_array().unwrap()[..4], &[137, 80, 78, 71]);
    assert_eq!(
        client.execute("before", Operation::Snapshot).await.unwrap(),
        screen
    );
    let clear = |text: &str| Operation::Clear {
        reference: "e4".into(),
        expected: text.into(),
    };
    let mismatch = client
        .execute("mismatch", clear("other"))
        .await
        .unwrap_err();
    assert_eq!(mismatch.code, "STALE_REF");
    assert_eq!(mismatch.dispatched, Dispatched::No);
    assert_eq!(
        client.execute("check", Operation::Snapshot).await.unwrap(),
        screen
    );
    client.execute("clear", clear("demo draft")).await.unwrap();
    assert_eq!(
        client.execute("after", Operation::Snapshot).await.unwrap()["nodes"][3]["value"],
        ""
    );
    client
        .execute("close", Operation::Close { keep_open: true })
        .await
        .unwrap();
    drop(client);
    drop(unauthorized);
    replay.expect_shutdown().await;
}

#[tokio::test]
#[ignore = "requires the locally built Swift replay server"]
async fn swift_rejects_missing_press_flag_before_dispatch() {
    let (replay, channel) = Replay::start(example()).await;
    // Bypass the adapter so that Swift receives an omitted flag instead of false.
    let mut client = wire::runner_client::RunnerClient::new(channel);
    let mut request = tonic::Request::new(wire::PressRequest {
        x: Some(0.0),
        y: Some(0.0),
        settle: None,
    });
    let headers = request.metadata_mut();
    headers.insert(
        "authorization",
        format!("Bearer {}", replay.token).parse().unwrap(),
    );
    headers.insert("x-request-id", "no-flag".parse().unwrap());
    headers.insert("x-runner-version", "1".parse().unwrap());
    let error = client.press(request).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::FailedPrecondition);
    let trailers = error.metadata();
    assert_eq!(trailers.get("x-request-id").unwrap(), "no-flag");
    assert_eq!(trailers.get("x-runner-version").unwrap(), "1");
    assert_eq!(trailers.get("x-runner-code").unwrap(), "INVALID_REQUEST");
    assert_eq!(trailers.get("x-dispatched").unwrap(), "no");
}

#[tokio::test]
#[ignore = "requires the Rust device manager and Swift replay server"]
async fn diagnostics_through_swift() {
    let (mut replay, _) = Replay::start(example()).await;
    let run = |args: &[&str]| replay.cli(args);
    assert_eq!(run(&["ping"])["ready"], true);
    assert_eq!(run(&["open"])["appBundleId"], example()["appBundleId"]);
    assert_eq!(run(&["snapshot"]), example());
    assert_eq!(run(&["observe"]), example());
    assert_eq!(run(&["screenshot", "sample.png"])["saved"], true);
    let file = replay.root.join("sample.png");
    assert!(fs::read(file).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
    run(&["press", "45", "70"]);
    run(&["pan", "190", "500", "1", "-200", "500"]);
    run(&["close"]);
    replay.expect_shutdown().await;
    assert!(!replay.root.join(".ios-automation").exists());
}

#[tokio::test]
#[ignore = "requires the Rust device manager and Swift replay server"]
async fn screenshot_session_blocks_tree_even_for_direct_rpc_clients() {
    let (mut replay, channel) = Replay::start_in_mode(example(), "screenshot").await;
    let mut direct = RunnerClient::new(channel, &replay.token, None).unwrap();
    for op in [
        Operation::Snapshot,
        Operation::Clear {
            reference: "e3".into(),
            expected: "draft".into(),
        },
    ] {
        let failure = direct.execute(op.name(), op).await.unwrap_err();
        assert_eq!(failure.code, "OBSERVATION_MODE");
        assert_eq!(failure.dispatched, Dispatched::No);
    }
    drop(direct);
    let result = replay.cli(&["--mode", "screenshot", "observe", "visual.png"]);
    assert_eq!(result["saved"], true);
    assert_eq!(result["viewport"]["width"], 390.0);
    assert_eq!(result["viewport"]["height"], 844.0);
    assert!(
        fs::read(replay.root.join("visual.png"))
            .unwrap()
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );
    replay.cli(&["--mode", "screenshot", "press", "12", "34"]);
    replay.cli(&["--mode", "screenshot", "close"]);
    replay.expect_shutdown().await;
}
