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

pub struct Manager {
    root: PathBuf,
}

impl Manager {
    pub fn new(root: &Path) -> Self {
        Self { root: root.into() }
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
        if !op.valid_gesture() {
            return Err(DeviceError::rejected("INVALID_REQUEST", "Invalid gesture"));
        }
        match (
            setting("IOS_RUNNER_ENDPOINT")?,
            setting("IOS_RUNNER_TOKEN")?,
        ) {
            (Some(endpoint), Some(token)) => loopback(&endpoint, token, op),
            (None, None) => native::execute(&self.root, op),
            _ => Err(invalid_settings()),
        }
    }
}

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
