# Apple Automation Framework

Inspect and control an iOS app from a Mac using a Rust CLI or library. A Swift XCTest runner captures screenshots, reads the accessibility tree, and performs gestures. The Rust client manages the runner and sends authenticated gRPC requests over USB.

## Choose an observation mode

Use `ios-device observe` for the accessibility tree (the default). For a screenshot-only session, set `IOS_OBSERVATION_MODE=screenshot` before opening the runner and use `ios-device observe screen.png`. This saves a PNG and reports the viewport in points. Screenshot mode blocks accessibility snapshots and field clearing, even if capture fails. [See the mode examples and XCTest limitations](ios/README.md#observation-modes).

## Try it without a phone

Use a Mac with macOS 15 or newer, full Xcode selected, and stable Rust with Cargo, rustfmt, and Clippy. The first build downloads the packages pinned in the lockfiles.

From the repository root, run the complete local check.

```sh
./ios/check-native
```

This runs the Rust and Swift suites, type-checks the OCR script, builds the unsigned runner for a generic iOS destination, and tests the CLI against a local Swift server. No signing, device, or simulator is required.

To explore the CLI interactively, start the replay server in one terminal. The token below is a public test value for this loopback example only.

```sh
export IOS_RUNNER_TOKEN=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
export IOS_RUNNER_PORT=18765
swift run --package-path ios/runner --force-resolved-versions AutomationRunnerFake "$PWD/protocol/examples/notes.json"
```

In a second terminal at the same repository root, run these commands together.

```sh
export IOS_RUNNER_TOKEN=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
export IOS_RUNNER_ENDPOINT=127.0.0.1:18765
cargo run --locked --bin ios-device -- ping
cargo run --locked --bin ios-device -- snapshot
cargo run --locked --bin ios-device -- close
unset IOS_RUNNER_TOKEN IOS_RUNNER_ENDPOINT
```

The snapshot contains a synthetic Notes screen with a **New note** button. The fake acknowledges gestures without changing screens and returns a one-pixel PNG. Closing it stops the server.

## Use the Rust library

Add the device crate to a Cargo project. Pin a revision for reproducible builds.

```toml
[dependencies]
ios-device = { git = "https://github.com/utkinnyc/apple-automation-framework.git" }
```

The crate exports the manager, device trait, operations, and errors. This example reads a snapshot from an existing session using the same environment settings as the CLI.

```rust
use ios_device::{Device, DeviceError, Manager, Operation};

fn main() -> Result<(), DeviceError> {
    let mut device = Manager::new(std::path::Path::new("."));
    let screen = device.execute(Operation::Snapshot)?;
    println!("{}", screen["nodes"]);
    Ok(())
}
```

The manager is synchronous. Its working directory holds configuration and session state. The runner project lives alongside the crate in the source checkout, so keep that checkout available at runtime.

## Project guide

- [iOS setup and CLI](ios/README.md) covers device configuration, commands, and session cleanup.
- [Device manager](ios/device/src) handles Xcode builds, runner lifecycle, and USB transport.
- [Shared protocol](protocol/README.md) contains the Protobuf schema, Rust client, example messages, and transport tests.
- [Swift runner](ios/runner) contains the XCTest target, shared server, and local replay executable.
- [OCR utility](ios/ocr/recognize.swift) reads a screenshot from standard input and returns recognized text as JSON.

Use only on devices and apps you have permission to test. Screenshots and accessibility snapshots may contain private information.
