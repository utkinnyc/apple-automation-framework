# Runner protocol v1

The [Protobuf schema](proto/runner.proto) defines eight unary gRPC methods under `automation.runner.v1.Runner`. The client uses HTTP/2 over a preselected USB tunnel or local loopback stream. The runner serializes UI operations on the main actor.

| RPC | Request and response |
| --- | --- |
| `Ping` | Check readiness |
| `Open` | Activate the configured app and return its bundle identifier |
| `Snapshot` | Read a depth-first accessibility tree with per-snapshot references |
| `Screenshot` | Return PNG bytes and the viewport in points |
| `Press` | Tap a coordinate with an explicit settle flag |
| `Pan` | Drag by signed offsets and duration |
| `Clear` | Clear a verified editable field using its latest reference and exact expected text |
| `Close` | Stop the runner and optionally keep the app open |

## Request contract

Each request carries `x-runner-version: 1`, a unique `x-request-id` of 1–128 ASCII letters, digits, dots, underscores, or hyphens, and `authorization: Bearer <token>`. The manager generates a random 32-byte token encoded as lowercase hexadecimal for each native session. Never expose the listener outside loopback.

The client checks the returned version and request ID. Requests are limited to 64 KiB and replies to 32 MiB. The RPC deadline is 30 seconds plus the requested drag duration for `Pan`. Zero coordinates and false flags must be present explicitly.

The runner rejects repeated request IDs. Errors carry `x-runner-code` and `x-dispatched`. A verified rejection before dispatch reports `no`. An unverified response, timeout, or possible execution reports `unknown`. Never automatically replay an uncertain operation.

## Snapshots

The Rust adapter returns JSON. Missing optional fields represent unknown state. A present but empty `visibility.reasons` list means the runner found evidence that neither vertical edge is hidden. Ambiguous scroll containers omit visibility. References such as `e3` are local to one snapshot. A gesture invalidates the prior snapshot for clearing.

See the synthetic [request](examples/request.json), [response](examples/response.json), [error](examples/error.json), and [replay screen](examples/notes.json).

## Testing

From the repository root, run `cargo test --locked -p ios-protocol` to exercise the Rust client against an in-process gRPC server. These tests do not require the Swift runner. The [iOS integration tests](../ios/device/tests/native.rs) use the same examples to check the Swift server and CLI together.

## Regeneration

Cargo generates Rust bindings from the schema during the build. Swift bindings are checked in. After a schema change, run `ios/runner/generate-bindings.sh` with `protoc` on the path or set `PROTOC` to its absolute path. Run `ios/check-native` to exercise both implementations together.
