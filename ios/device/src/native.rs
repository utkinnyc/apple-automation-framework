use crate::{ObservationMode, Result, invalid_settings, random_hex, setting, transport, xcode};
use ios_protocol::{DEFAULT_PORT, DeviceError, Operation};
use serde_json::{Value, json};
use std::{
    fs::{self, DirBuilder, File},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Settings {
    pub udid: String,
    pub team: String,
    pub bundle: String,
    pub app: String,
    pub port: u16,
    pub mode: ObservationMode,
}

pub(crate) fn settings_reader(root: &Path) -> impl FnMut(&str) -> Result<Option<String>> + '_ {
    let mut file = None;
    move |key| {
        if let Some(value) = setting(key)? {
            return Ok(Some(value));
        }
        if file.is_none() {
            file = Some(match fs::read_to_string(root.join(".env")) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(_) => return Err(invalid_settings()),
            });
        }
        let mut value = None;
        for line in file.as_deref().unwrap().lines() {
            let line = line.trim();
            let Some((k, v)) = line.strip_prefix("export ").unwrap_or(line).split_once('=') else {
                continue;
            };
            if k.trim() != key {
                continue;
            }
            if value.is_some() {
                return Err(invalid_settings());
            }
            let raw = v.split('#').next().unwrap().trim();
            let unquoted = ['"', '\'']
                .into_iter()
                .find_map(|q| raw.strip_prefix(q)?.strip_suffix(q));
            value = Some(unquoted.unwrap_or(raw).to_owned());
        }
        Ok(value)
    }
}

impl Settings {
    fn parse(
        mode: ObservationMode,
        mut get: impl FnMut(&str) -> Result<Option<String>>,
    ) -> Result<Self> {
        let settings = Self {
            mode,
            udid: get("IOS_DEVICE_UDID")?.ok_or_else(invalid_settings)?,
            team: get("IOS_TEAM_ID")?.ok_or_else(invalid_settings)?,
            bundle: get("IOS_RUNNER_BUNDLE_ID")?.ok_or_else(invalid_settings)?,
            app: get("IOS_APP_BUNDLE")?.ok_or_else(invalid_settings)?,
            port: get("IOS_RUNNER_PORT")?
                .unwrap_or_else(|| DEFAULT_PORT.to_string())
                .parse()
                .map_err(|_| invalid_settings())?,
        };
        let valid_id = |s: &str| {
            s.len() <= 255
                && s.split('.').all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        };
        if settings.port == 0
            || !valid_id(&settings.bundle)
            || !valid_id(&settings.app)
            || settings.team.is_empty()
            || settings.team.len() > 64
            || !settings.team.bytes().all(|b| b.is_ascii_alphanumeric())
            || settings.udid.len() > 64
            || settings.udid.split('-').any(str::is_empty)
            || !settings
                .udid
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Err(invalid_settings());
        }
        Ok(settings)
    }
}

fn state_error() -> DeviceError {
    DeviceError::rejected("SESSION", "Private runner state is unavailable or invalid")
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn kill(pid: i32, sig: i32) -> i32;
}

fn exited(pid: i32) -> bool {
    // SAFETY: pid was validated as positive. Signal zero only checks existence.
    unsafe {
        kill(pid, 0) == -1 && io::Error::last_os_error().raw_os_error() == Some(3) /* ESRCH */
    }
}

fn private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(state_error()),
    }
    let meta = path.symlink_metadata().map_err(|_| state_error())?;
    // SAFETY: geteuid has no arguments or preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(state_error());
    }
    Ok(())
}

struct State {
    run: PathBuf,
    _lock: File,
}
struct Session {
    pid: i32,
    token: String,
}

impl State {
    fn acquire(root: &Path) -> Result<Self> {
        let dir = root.join(".ios-automation");
        private_dir(&dir)?;
        let lock = File::open(&dir).map_err(|_| state_error())?;
        lock.try_lock()
            .map_err(|_| DeviceError::rejected("BUSY", "Runner operation already in progress"))?;
        Ok(Self {
            run: dir.join("run"),
            _lock: lock,
        })
    }

    fn load(&self, settings: &Settings) -> Result<Option<Session>> {
        if !self.run.try_exists().map_err(|_| state_error())? {
            return Ok(None);
        }
        private_dir(&self.run)?;
        let path = self.run.join("state.json");
        let meta = path.symlink_metadata().map_err(|_| state_error())?;
        if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() > 4096 {
            return Err(state_error());
        }
        let data: Value = serde_json::from_reader(File::open(path).map_err(|_| state_error())?)
            .map_err(|_| state_error())?;
        let pid = data["pid"]
            .as_u64()
            .and_then(|p| i32::try_from(p).ok())
            .filter(|p| *p > 1)
            .ok_or_else(state_error)?;
        let token = data["token"].as_str().ok_or_else(state_error)?.to_owned();
        if !ios_protocol::valid_token(&token) {
            return Err(state_error());
        }
        // Sessions created before mode selection used accessibility.
        let mode = match data.get("mode") {
            Some(value) => value.as_str().ok_or_else(state_error)?,
            None => "accessibility",
        };
        if data["udid"] != settings.udid
            || data["app"] != settings.app
            || data["port"] != settings.port
            || data["team"] != settings.team
            || data["bundle"] != settings.bundle
            || mode != settings.mode.as_str()
        {
            return Err(DeviceError::rejected(
                "SESSION_MISMATCH",
                "Settings changed during an active session",
            ));
        }
        if exited(pid) {
            self.clean()?;
            return Ok(None);
        }
        Ok(Some(Session { pid, token }))
    }

    fn save(&self, s: &Settings, session: &Session) -> Result<()> {
        let data = json!({"udid":s.udid,"app":s.app,"port":s.port,"team":s.team,
            "bundle":s.bundle,"mode":s.mode.as_str(),"pid":session.pid,"token":session.token});
        let mut file =
            crate::create_private(&self.run.join("state.json")).map_err(|_| state_error())?;
        serde_json::to_writer(&mut file, &data).map_err(|_| state_error())?;
        file.sync_all().map_err(|_| state_error())
    }
    fn clean(&self) -> Result<()> {
        fs::remove_dir_all(&self.run).map_err(|_| state_error())
    }
}

struct Host<F> {
    program: PathBuf,
    connect: F,
}

impl<F: Fn(&str, u16) -> Result<UnixStream>> Host<F> {
    fn send(&self, s: &Settings, token: &str, op: Operation) -> Result<Value> {
        let stream = (self.connect)(&s.udid, s.port)?;
        transport::over_usb(stream, token, &s.app, op)
    }

    fn launch(&self, state: &State, project: &Path, s: &Settings) -> Result<Session> {
        let token = random_hex::<32>()?;
        let plan = xcode::prepare(&self.program, project, &state.run, s, &token)?;
        match (self.connect)(&s.udid, s.port) {
            Ok(_) => {
                return Err(DeviceError::rejected(
                    "PORT_BUSY",
                    "Runner port is already in use",
                ));
            }
            Err(e) if e.code == "NOT_LISTENING" => (),
            Err(e) => return Err(e),
        }
        let mut child = xcode::launch(&self.program, &state.run, &plan, s)?;
        let deadline = Instant::now() + Duration::from_secs(90);
        let stream = loop {
            child.running()?;
            match (self.connect)(&s.udid, s.port) {
                Ok(stream) => break stream,
                Err(e) if e.code == "NOT_LISTENING" && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(400));
                }
                Err(_) => return Err(xcode::launch_error()),
            }
        };
        transport::over_usb(stream, &token, &s.app, Operation::Ping)
            .map_err(|_| xcode::launch_error())?;
        child.running()?;
        fs::remove_file(plan).map_err(|_| state_error())?;
        let session = Session {
            pid: child.pid() as i32,
            token,
        };
        state.save(s, &session)?;
        child.detach();
        Ok(session)
    }

    fn run(&self, root: &Path, s: &Settings, op: Operation) -> Result<Value> {
        let root = root.canonicalize().map_err(|_| state_error())?;
        let state = State::acquire(&root)?;
        let session = match state.load(s)? {
            Some(existing) => existing,
            None if op == Operation::Open => {
                let project = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../runner/AutomationRunner.xcodeproj");
                DirBuilder::new()
                    .mode(0o700)
                    .create(&state.run)
                    .map_err(|_| state_error())?;
                self.launch(&state, &project, s).inspect_err(|_| {
                    let _ = state.clean();
                })?
            }
            None => return Err(DeviceError::rejected("NO_SESSION", "No active runner")),
        };
        let closing = matches!(op, Operation::Close { .. });
        let reply = self.send(s, &session.token, op)?;
        if closing {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !exited(session.pid) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(100));
            }
            if !exited(session.pid) || state.clean().is_err() {
                return Err(DeviceError::uncertain(
                    "CLEANUP",
                    "Close acknowledged but cleanup incomplete",
                ));
            }
        }
        Ok(reply)
    }
}

pub(crate) fn execute(root: &Path, mode: ObservationMode, op: Operation) -> Result<Value> {
    let settings = Settings::parse(mode, settings_reader(root))?;
    Host {
        program: "/usr/bin/xcodebuild".into(),
        connect: transport::usb,
    }
    .run(root, &settings, op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::{self, Calls, Fake};
    use ios_protocol::wire::runner_server::RunnerServer;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use tonic::transport::Server;

    fn fake_stream(rt: &tokio::runtime::Runtime, fake: Fake) -> UnixStream {
        let (client, server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        rt.spawn(async move {
            let stream = tokio::net::UnixStream::from_std(server);
            Server::builder()
                .add_service(RunnerServer::new(fake))
                .serve_with_incoming(tokio_stream::once(stream))
                .await
                .unwrap()
        });
        client
    }

    fn fake_host(
        rt: &tokio::runtime::Runtime,
        fake: Fake,
    ) -> Host<impl Fn(&str, u16) -> Result<UnixStream> + '_> {
        Host {
            program: PathBuf::new(),
            connect: move |_: &str, _| Ok(fake_stream(rt, fake.clone())),
        }
    }

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let root = std::env::temp_dir().join(random_hex::<16>().unwrap());
            DirBuilder::new().mode(0o700).create(&root).unwrap();
            Self(root.canonicalize().unwrap())
        }
        fn program(&self, script: &str) -> PathBuf {
            let fake = self.0.join("fake-build");
            fs::write(&fake, format!("#!/bin/sh\nset -eu\n{script}")).unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
            fake
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn settings() -> Settings {
        Settings::parse(ObservationMode::Accessibility, |k| {
            Ok(match k {
                "IOS_DEVICE_UDID" => Some("ABC-123".into()),
                "IOS_APP_BUNDLE" => Some("com.example.demo".into()),
                "IOS_TEAM_ID" => Some("TEAM1".into()),
                "IOS_RUNNER_BUNDLE_ID" => Some("com.example.runner".into()),
                _ => None,
            })
        })
        .unwrap()
    }

    const FAKE: &str = r#"
case "$1" in
build-for-testing)
    test "$2" = "-project"
    test -f "$3/project.pbxproj"
    test "$4 $5 $6 $7" = "-scheme AutomationRunner -destination generic/platform=iOS"
    test "$8" = "-derivedDataPath"
    test "${10} ${11}" = "IOS_RUNNER_BUNDLE_ID=com.example.runner DEVELOPMENT_TEAM=TEAM1"
    mkdir -p "$9/Build/Products"
    echo '<plist version="1.0"><dict><key>AutomationRunnerUITests</key><dict/></dict></plist>' > "$9/Build/Products/Fake.xctestrun"
    ;;
test-without-building)
    test "$2" = "-xctestrun"
    test "$4 $5" = "-destination platform=iOS,id=ABC-123"
    test -z "${IOS_RUNNER_TOKEN:-}"
    test -f "$3"
    touch ready
    i=0
    while test ! -f done && test $i -lt 100; do sleep 0.05; i=$((i+1)); done
    ;;
*) exit 1 ;;
esac
"#;

    #[test]
    fn only_open_launches_and_close_cleans_scoped_state() {
        let temp = Sandbox::new();
        let root = &temp.0;
        let dir = root.join(".ios-automation");
        let run = dir.join("run");
        let rt = support::runtime();
        let calls = Calls::default();
        let checked = std::cell::Cell::new(false);
        let host = Host {
            program: temp.program(FAKE),
            connect: |udid: &str, port| {
                assert_eq!((udid, port), ("ABC-123", 8765));
                if !checked.replace(true) {
                    return Err(DeviceError::rejected("NOT_LISTENING", "fixture"));
                }
                let token = if calls.lock().unwrap().is_empty() {
                    for _ in 0..100 {
                        if run.join("ready").exists() {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }
                    assert!(run.join("ready").exists());
                    let path = run.join("DerivedData/Build/Products/session.xctestrun");
                    let plan = plist::Value::from_file(path).unwrap();
                    let env = plan.as_dictionary().unwrap()["AutomationRunnerUITests"]
                        .as_dictionary()
                        .unwrap()["EnvironmentVariables"]
                        .as_dictionary()
                        .unwrap();
                    assert_eq!(
                        env["IOS_OBSERVATION_MODE"].as_string(),
                        Some("accessibility")
                    );
                    assert_eq!(env["IOS_RUNNER_PORT"].as_string(), Some("8765"));
                    assert_eq!(env["IOS_APP_BUNDLE"].as_string(), Some("com.example.demo"));
                    env["IOS_RUNNER_TOKEN"].as_string().unwrap().to_owned()
                } else {
                    let data: Value =
                        serde_json::from_slice(&fs::read(run.join("state.json")).unwrap()).unwrap();
                    data["token"].as_str().unwrap().to_owned()
                };
                Ok(fake_stream(
                    &rt,
                    Fake {
                        token,
                        calls: calls.clone(),
                        done: Some(run.join("done")),
                        ..Default::default()
                    },
                ))
            },
        };
        let mut s = settings();
        for op in [
            Operation::Ping,
            Operation::Snapshot,
            Operation::Close { keep_open: true },
        ] {
            assert_eq!(host.run(root, &s, op).unwrap_err().code, "NO_SESSION");
        }
        fs::write(dir.join("sibling"), "keep").unwrap();
        host.run(root, &s, Operation::Open).unwrap();
        assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(
            run.join("state.json").metadata().unwrap().mode() & 0o777,
            0o600
        );
        assert!(
            !run.join("DerivedData/Build/Products/session.xctestrun")
                .exists()
        );
        s.mode = ObservationMode::Screenshot;
        assert_eq!(
            host.run(root, &s, Operation::Screenshot).unwrap_err().code,
            "SESSION_MISMATCH"
        );
        s.mode = ObservationMode::Accessibility;
        s.port = 8766;
        assert_eq!(
            host.run(root, &s, Operation::Snapshot).unwrap_err().code,
            "SESSION_MISMATCH"
        );
        s.port = 8765;
        host.run(root, &s, Operation::Snapshot).unwrap();
        let clear = Operation::Clear {
            reference: "e1".into(),
            expected: "fixture draft".into(),
        };
        host.run(root, &s, clear.clone()).unwrap();
        host.run(root, &s, Operation::Close { keep_open: true })
            .unwrap();
        let ops: Vec<_> = calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, op)| op.clone())
            .collect();
        assert_eq!(
            ops,
            [
                Operation::Ping,
                Operation::Open,
                Operation::Snapshot,
                clear,
                Operation::Close { keep_open: true }
            ]
        );
        assert!(!run.exists());
        assert!(dir.join("sibling").exists());
    }

    #[test]
    fn uncertain_and_rejected_taps_are_redacted_and_never_replayed() {
        use ios_protocol::Dispatched;
        use tonic::Code;
        let rt = support::runtime();
        let token = "a".repeat(64);
        let press = Operation::Press {
            x: 0.,
            y: 4.,
            settle: false,
        };
        for (status, code, outcome) in [
            (Code::Unavailable, "TRANSPORT", Dispatched::Unknown),
            (Code::FailedPrecondition, "NOT_FOREGROUND", Dispatched::No),
        ] {
            let fake = Fake {
                token: token.clone(),
                failure: Some(status),
                ..Default::default()
            };
            let calls = fake.calls.clone();
            let host = fake_host(&rt, fake);
            let err = host.send(&settings(), &token, press.clone()).unwrap_err();
            assert_eq!(err.code, code);
            assert_eq!(err.dispatched, outcome);
            assert!(!err.message.contains("sensitive"));
            let recorded = calls.lock().unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].1, press);
        }
    }

    #[test]
    fn runner_must_match_configured_application() {
        let rt = support::runtime();
        let token = "a".repeat(64);
        let host = fake_host(
            &rt,
            Fake {
                token: token.clone(),
                ..Default::default()
            },
        );
        let mut s = settings();
        s.app = "another.bundle".into();
        for op in [Operation::Open, Operation::Snapshot] {
            let err = host.send(&s, &token, op).unwrap_err();
            assert_eq!(err.code, "INVALID_RESPONSE");
            assert_eq!(err.dispatched, ios_protocol::Dispatched::Unknown);
        }
    }

    #[test]
    fn occupied_port_receives_no_secret_or_operation() {
        let temp = Sandbox::new();
        let (stream, mut peer) = UnixStream::pair().unwrap();
        let host = Host {
            program: temp.program(FAKE),
            connect: move |_: &str, _| Ok(stream.try_clone().unwrap()),
        };
        assert_eq!(
            host.run(&temp.0, &settings(), Operation::Open)
                .unwrap_err()
                .code,
            "PORT_BUSY"
        );
        drop(host);
        let mut received = Vec::new();
        std::io::Read::read_to_end(&mut peer, &mut received).unwrap();
        assert!(received.is_empty());
        assert!(!temp.0.join(".ios-automation/run").exists());
    }

    #[test]
    fn build_failure_does_not_launch_or_leave_state() {
        let temp = Sandbox::new();
        let host = Host {
            program: temp.program("exit 1"),
            connect: |_: &str, _| panic!(),
        };
        assert_eq!(
            host.run(&temp.0, &settings(), Operation::Open)
                .unwrap_err()
                .code,
            "BUILD"
        );
        assert!(!temp.0.join(".ios-automation/run").exists());
    }

    #[test]
    fn rejects_concurrent_use_symlinks_and_corrupt_state() {
        let temp = Sandbox::new();
        let root = &temp.0;
        let path = root.join(".ios-automation");
        symlink(root, &path).unwrap();
        assert!(State::acquire(root).is_err());
        fs::remove_file(&path).unwrap();
        let state = State::acquire(root).unwrap();
        assert!(matches!(State::acquire(root),Err(e) if e.code=="BUSY"));
        private_dir(&state.run).unwrap();
        let s = settings();
        let invalid = Session {
            pid: std::process::id() as i32,
            token: "A".repeat(64),
        };
        state.save(&s, &invalid).unwrap();
        assert!(matches!(state.load(&s), Err(e) if e.code == "SESSION"));
        fs::write(state.run.join("state.json"), b"{").unwrap();
        assert!(state.load(&s).is_err());
    }
}
