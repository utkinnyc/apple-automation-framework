//! Mac device manager. Construction does not access settings, files or hardware.
mod native;
mod transport;
mod xcode;

pub use ios_protocol::{Device, DeviceError, Dispatched, Operation};
use serde_json::Value;
use std::{
    env,
    fs::{File, OpenOptions},
    io::{self, Read},
    net::{Ipv4Addr, SocketAddrV4},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, DeviceError>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObservationMode {
    #[default]
    Accessibility,
    Screenshot,
}

impl ObservationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accessibility => "accessibility",
            Self::Screenshot => "screenshot",
        }
    }

    pub fn operation(self) -> Operation {
        match self {
            Self::Accessibility => Operation::Snapshot,
            Self::Screenshot => Operation::Screenshot,
        }
    }

    fn check(self, op: &Operation) -> Result<()> {
        if self == Self::Screenshot && matches!(op, Operation::Snapshot | Operation::Clear { .. }) {
            return Err(DeviceError::rejected(
                "OBSERVATION_MODE",
                "Accessibility operations are disabled in screenshot mode",
            ));
        }
        Ok(())
    }
}

impl std::str::FromStr for ObservationMode {
    type Err = DeviceError;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "accessibility" => Ok(Self::Accessibility),
            "screenshot" => Ok(Self::Screenshot),
            _ => Err(DeviceError::rejected(
                "CONFIGURATION",
                "Expected observation mode accessibility or screenshot",
            )),
        }
    }
}

pub struct Manager {
    root: PathBuf,
    mode: Option<ObservationMode>,
}

impl Manager {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.into(),
            mode: None,
        }
    }

    pub fn with_mode(mut self, mode: ObservationMode) -> Self {
        self.mode = Some(mode);
        self
    }

    pub fn observation_mode(&self) -> Result<ObservationMode> {
        if let Some(mode) = self.mode {
            return Ok(mode);
        }
        let key = "IOS_OBSERVATION_MODE";
        let value = if env::var_os("IOS_RUNNER_ENDPOINT").is_some() {
            setting(key)?
        } else {
            native::settings_reader(&self.root)(key)?
        };
        value.as_deref().unwrap_or("accessibility").parse()
    }

    /// Return either the accessibility tree or PNG bytes and the viewport in points.
    pub fn observe(&mut self) -> Result<Value> {
        let mode = self.observation_mode()?;
        self.dispatch(mode, mode.operation())
    }
}

fn invalid_settings() -> DeviceError {
    DeviceError::rejected("CONFIGURATION", "Missing or invalid runner settings")
}

fn setting(name: &str) -> Result<Option<String>> {
    env::var_os(name)
        .map(|v| v.into_string().map_err(|_| invalid_settings()))
        .transpose()
}

fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

fn random_hex<const N: usize>() -> Result<String> {
    let mut bytes = [0; N];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| DeviceError::rejected("RANDOMNESS", "Cannot generate runner credentials"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn loopback(endpoint: &str, token: String, op: Operation) -> Result<Value> {
    let addr: SocketAddrV4 = endpoint.parse().map_err(|_| invalid_settings())?;
    if addr.ip() != &Ipv4Addr::LOCALHOST || addr.port() == 0 {
        return Err(invalid_settings());
    }
    if !ios_protocol::valid_token(&token) {
        return Err(DeviceError::rejected(
            "INVALID_REQUEST",
            "Invalid runner token",
        ));
    }
    transport::local(addr, &token, setting("IOS_APP_BUNDLE")?, op)
}

impl Device for Manager {
    fn execute(&mut self, op: Operation) -> Result<Value> {
        self.dispatch(self.observation_mode()?, op)
    }
}

impl Manager {
    fn dispatch(&self, mode: ObservationMode, op: Operation) -> Result<Value> {
        mode.check(&op)?;
        if !op.valid_gesture() {
            return Err(DeviceError::rejected("INVALID_REQUEST", "Invalid gesture"));
        }
        match (
            setting("IOS_RUNNER_ENDPOINT")?,
            setting("IOS_RUNNER_TOKEN")?,
        ) {
            (Some(endpoint), Some(token)) => loopback(&endpoint, token, op),
            (None, None) => native::execute(&self.root, mode, op),
            _ => Err(invalid_settings()),
        }
    }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
