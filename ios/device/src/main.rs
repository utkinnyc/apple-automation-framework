use ios_device::{Manager, ObservationMode};
use ios_protocol::{Device, DeviceError, Operation};
use serde_json::{Value, json};
use std::{
    env,
    fs::OpenOptions,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitCode,
};

fn usage() -> DeviceError {
    DeviceError::rejected(
        "USAGE",
        "ios-device [--mode accessibility|screenshot] open | ping | observe [PATH] | snapshot | screenshot PATH | press X Y | pan X Y DX DY MS | close",
    )
}

fn parse(
    args: &[String],
    mode: ObservationMode,
) -> Result<(Operation, Option<&Path>), DeviceError> {
    let number = |s: &str| s.parse().map_err(|_| usage());
    let (cmd, args) = args.split_first().ok_or_else(usage)?;
    let op = match (cmd.as_str(), args) {
        ("open", []) => Operation::Open,
        ("ping", []) => Operation::Ping,
        ("observe", []) if mode == ObservationMode::Accessibility => mode.operation(),
        ("observe", [path]) if mode == ObservationMode::Screenshot && !path.is_empty() => {
            return Ok((mode.operation(), Some(Path::new(path))));
        }
        ("observe", _) => {
            return Err(DeviceError::rejected(
                "USAGE",
                match mode {
                    ObservationMode::Accessibility => {
                        "Use observe without a path in accessibility mode"
                    }
                    ObservationMode::Screenshot => "Use observe PATH in screenshot mode",
                },
            ));
        }
        ("snapshot", []) => Operation::Snapshot,
        ("screenshot", [path]) if !path.is_empty() => {
            return Ok((Operation::Screenshot, Some(Path::new(path))));
        }
        ("press", [x, y]) => Operation::Press {
            x: number(x)?,
            y: number(y)?,
            settle: true,
        },
        ("pan", [x, y, dx, dy, ms]) => Operation::Pan {
            x: number(x)?,
            y: number(y)?,
            dx: number(dx)?,
            dy: number(dy)?,
            duration_ms: ms.parse().map_err(|_| usage())?,
        },
        ("close", []) => Operation::Close { keep_open: false },
        _ => return Err(usage()),
    };
    Ok((op, None))
}

fn run() -> Result<Value, DeviceError> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let root = env::var_os("IOS_AUTOMATION_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let manager = Manager::new(&root);
    let (mode, args) = match args.as_slice() {
        [flag, mode, rest @ ..] if flag == "--mode" => (mode.parse()?, rest),
        rest => (manager.observation_mode()?, rest),
    };
    let (op, path) = parse(args, mode)?;
    let mut data = manager.with_mode(mode).execute(op)?;
    if let Some(path) = path {
        let bytes: Vec<u8> = serde_json::from_value(data["png"].take())
            .map_err(|_| DeviceError::uncertain("INVALID_RESPONSE", "Invalid screenshot data"))?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(DeviceError::uncertain(
                "INVALID_RESPONSE",
                "Invalid PNG signature",
            ));
        }
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|_| DeviceError::uncertain("SCREENSHOT", "Cannot save to a new file"))?;
        if args[0] == "observe" {
            return Ok(json!({"saved":true, "viewport":data["viewport"]}));
        }
        return Ok(json!({"saved":true}));
    }
    Ok(data)
}

fn main() -> ExitCode {
    match run() {
        Ok(data) => {
            println!("{data}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", json!({"error":error}));
            ExitCode::FAILURE
        }
    }
}
