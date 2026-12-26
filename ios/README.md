# iOS automation

The client runs on a Mac and controls one configured iOS app. The XCTest runner targets iOS 18 or newer. Run all shell examples from the repository root.

## Build the CLI

```sh
cargo build --locked --bin ios-device
```

The executable is `target/debug/ios-device`. It needs the adjacent Swift project from the original source checkout when starting a new physical session. If you move the checkout, rebuild the executable.

## Configure a device session

Use an unlocked, paired USB device with Developer Mode enabled. Install the app under test and configure signing for both the runner host and its UI test target in Xcode.

Use a fresh shell without replay overrides. Set these values in the environment or in a local `.env` file. Environment values take precedence. The manager accepts simple assignments and never executes the file.

| Setting | Value |
| --- | --- |
| `IOS_DEVICE_UDID` | USB device identifier |
| `IOS_TEAM_ID` | Xcode development team |
| `IOS_RUNNER_BUNDLE_ID` | Unique signing identifier for the runner host. The test bundle uses the suffix `.uitests`. |
| `IOS_APP_BUNDLE` | Bundle identifier of the installed app to test |
| `IOS_OBSERVATION_MODE` | `accessibility` (default) or `screenshot` |
| `IOS_RUNNER_PORT` | Optional runner port, default `8765` |

The CLI reads `.env` and maintains private state in `.ios-automation/` under the current directory. Set `IOS_AUTOMATION_ROOT` to an existing directory to keep these in a fixed location. Rust callers pass the directory to `Manager::new`. Use the same directory and settings across commands.

**Only `open` starts a session.** It can build, sign, install, and launch the runner and activate the target app. The client selects the configured USB device and requires a free port. The runner listens on loopback and accepts one operation at a time.

## Observation modes

Choose one mode before opening a session. Use the same mode through `close`, then open a new session to switch. The flag `--mode accessibility` or `--mode screenshot` goes before the command and overrides the environment for that invocation. For replay, set the variable in both the server and client shells. Replay ignores `.env` and returns a synthetic 1×1 PNG unsuitable for OCR.

### Accessibility

```sh
export IOS_OBSERVATION_MODE=accessibility
target/debug/ios-device open
target/debug/ios-device observe
target/debug/ios-device close
```

`observe` returns the accessibility tree as JSON. The original `snapshot` and diagnostic `screenshot PATH` commands remain available.

### Screenshot

```sh
export IOS_OBSERVATION_MODE=screenshot
target/debug/ios-device open
target/debug/ios-device observe before.png
swift ios/ocr/recognize.swift < before.png
# Use press or pan with coordinates derived from the image.
target/debug/ios-device observe after.png
target/debug/ios-device close
```

Each observation saves a new owner-only PNG and prints the viewport in points. Use the next image to verify a gesture. OCR is optional and runs locally on the PNG. To target recognized text, multiply `centerX` by the viewport width and `centerY` by its height. For example, a center of (0.25, 0.5) in a 400 × 800 point viewport maps to `press 100 400`. Use the same orientation for capture and input.

The client and runner reject `Snapshot` and `Clear` with `OBSERVATION_MODE`. A failed image capture returns an error without reading the tree. The runner checks foreground state and derives the viewport from the captured image. XCTest still uses app geometry to check gesture bounds and deliver coordinate input. This mode makes no guarantee about XCTest internals or whether an app can detect automation.

Rust callers can use `Manager::new(root).with_mode(ObservationMode::Screenshot)` and call `observe()` to receive PNG bytes and viewport metadata. `ObservationMode::Accessibility` selects the tree.

## Commands

Each invocation prints one JSON result to standard output on success. A failure prints a JSON error to standard error and exits with status 1.

| Command after `ios-device` | Effect |
| --- | --- |
| `open` | Launch or attach to the runner and activate the target app |
| `ping` | Check runner readiness |
| `observe [PATH]` | Return the tree in accessibility mode or save a new PNG at PATH in screenshot mode |
| `snapshot` | Return the accessibility tree, viewport, and keyboard state |
| `screenshot PATH` | Create a new owner-only PNG file in an existing directory |
| `press X Y` | Tap once at a screen point |
| `pan X Y DX DY MS` | Drag from a point by signed offsets over 1–60,000 milliseconds |
| `close` | Terminate the target app and shut down the runner |

Coordinates are in points relative to the upper-left corner. A positive Y offset moves downward. Verify the resulting UI after each gesture. The library also supports guarded field clearing and `Operation::Close { keep_open: true }`.

To read a saved screenshot locally with Apple Vision, run the following command.

```sh
swift ios/ocr/recognize.swift < screen.png
```

The JSON contains pixel dimensions and recognized lines. Each line includes text, confidence, and normalized center coordinates measured from the upper left.

## Recovery and privacy

If an error has `dispatched: "unknown"`, check the screen before any further interaction. A repeated gesture could perform an action twice. The manager never retries an operation automatically.

After an interrupted launch, the manager may refuse to reuse incomplete state. Confirm that the corresponding XCTest process has ended before removing its abandoned `.ios-automation/run/` directory. Keep the entire directory private. It can contain session tokens and build products. Exclude it, local settings, screenshots, and logs from version control in any consuming project.

For local development, [use the replay server](../README.md#try-it-without-a-phone). Setting both `IOS_RUNNER_ENDPOINT` and `IOS_RUNNER_TOKEN` selects loopback transport and bypasses native settings, Xcode, and USB. Supplying only one rejects the command.
