use crate::{DeviceError, MAX_REQUEST, MAX_RESPONSE, Operation, VERSION, wire};
use prost::Message;
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tonic::{
    Code, Request, Response, Status,
    metadata::{Ascii, MetadataMap, MetadataValue},
    transport::Channel,
};

type Result<T> = std::result::Result<T, DeviceError>;

/// The device manager supplies an already connected channel and unique call IDs.
/// Only the client boundary uses JSON. Every RPC has a typed Protobuf body.
pub struct RunnerClient {
    runner: wire::runner_client::RunnerClient<Channel>,
    authorization: MetadataValue<Ascii>,
    expected_bundle: Option<String>,
}

impl RunnerClient {
    pub fn new(channel: Channel, token: &str, expected_bundle: Option<String>) -> Result<Self> {
        if !crate::valid_token(token) {
            return Err(invalid_request());
        }
        let mut authorization =
            MetadataValue::try_from(format!("Bearer {token}")).map_err(|_| invalid_request())?;
        authorization.set_sensitive(true);
        Ok(Self {
            runner: wire::runner_client::RunnerClient::new(channel)
                .max_encoding_message_size(MAX_REQUEST)
                .max_decoding_message_size(MAX_RESPONSE),
            authorization,
            expected_bundle,
        })
    }

    /// Issue exactly one RPC. A missing or unverifiable reply cannot rule out execution.
    pub async fn execute(&mut self, id: &str, op: Operation) -> Result<Value> {
        // Bound the full exchange, allowing for the requested gesture itself.
        let mut timeout = Duration::from_secs(30);
        if let Operation::Pan { duration_ms, .. } = &op {
            timeout += Duration::from_millis((*duration_ms).min(60_000));
        }
        tokio::time::timeout(timeout, self.execute_once(id, op))
            .await
            .map_err(|_| DeviceError::uncertain("TIMEOUT", "Runner deadline exceeded"))?
    }

    async fn execute_once(&mut self, id: &str, op: Operation) -> Result<Value> {
        if !op.valid_gesture() {
            return Err(invalid_request());
        }
        let call = Call::new(id, &self.authorization)?;
        let empty = wire::Empty {};
        let ack = match op {
            Operation::Ping => {
                let reply = call.reply(self.runner.ping(call.request(empty)?).await)?;
                return reply
                    .ready
                    .then(|| json!({"ready": true}))
                    .ok_or_else(invalid_response);
            }
            Operation::Open => {
                let reply = call.reply(self.runner.open(call.request(empty)?).await)?;
                self.check_bundle(&reply.app_bundle_id)?;
                return Ok(json!({"appBundleId": reply.app_bundle_id}));
            }
            Operation::Snapshot => {
                let screen = call.reply(self.runner.snapshot(call.request(empty)?).await)?;
                self.check_bundle(&screen.app_bundle_id)?;
                validate_screen(&screen)?;
                return serde_json::to_value(screen).map_err(|_| invalid_response());
            }
            Operation::Screenshot => {
                let image = call.reply(self.runner.screenshot(call.request(empty)?).await)?;
                if image.png.is_empty() {
                    return Err(invalid_response());
                }
                return serde_json::to_value(image).map_err(|_| invalid_response());
            }
            Operation::Press { x, y, settle } => {
                let body = wire::PressRequest {
                    x: Some(x),
                    y: Some(y),
                    settle: Some(settle),
                };
                self.runner.press(call.request(body)?).await
            }
            Operation::Pan {
                x,
                y,
                dx,
                dy,
                duration_ms,
            } => {
                let body = wire::PanRequest {
                    x: Some(x),
                    y: Some(y),
                    dx: Some(dx),
                    dy: Some(dy),
                    duration_ms,
                };
                self.runner.pan(call.request(body)?).await
            }
            Operation::Clear {
                reference,
                expected,
            } => {
                if !valid_ref(&reference) || expected.is_empty() {
                    return Err(invalid_request());
                }
                let body = wire::ClearRequest {
                    r#ref: reference,
                    expected,
                };
                self.runner.clear(call.request(body)?).await
            }
            Operation::Close { keep_open } => {
                let body = wire::CloseRequest {
                    keep_open: Some(keep_open),
                };
                self.runner.close(call.request(body)?).await
            }
        };
        call.reply(ack)?
            .completed
            .then(|| json!({}))
            .ok_or_else(invalid_response)
    }

    fn check_bundle(&self, bundle: &str) -> Result<()> {
        if bundle.is_empty() || self.expected_bundle.as_deref().is_some_and(|b| b != bundle) {
            return Err(invalid_response());
        }
        Ok(())
    }
}

struct Call {
    headers: MetadataMap,
}

impl Call {
    fn new(id: &str, authorization: &MetadataValue<Ascii>) -> Result<Self> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err(invalid_request());
        }
        let mut headers = MetadataMap::new();
        headers.insert("authorization", authorization.clone());
        headers.insert("x-request-id", id.parse().map_err(|_| invalid_request())?);
        headers.insert("x-runner-version", MetadataValue::from(u16::from(VERSION)));
        Ok(Self { headers })
    }

    fn request<T: Message>(&self, body: T) -> Result<Request<T>> {
        if body.encoded_len() > MAX_REQUEST {
            return Err(invalid_request());
        }
        let mut request = Request::new(body);
        *request.metadata_mut() = self.headers.clone();
        Ok(request)
    }

    fn matches(&self, headers: &MetadataMap) -> bool {
        ["x-request-id", "x-runner-version"].iter().all(|&key| {
            let mut values = headers.get_all(key).iter();
            values.next() == self.headers.get(key) && values.next().is_none()
        })
    }

    fn reply<T>(&self, reply: std::result::Result<Response<T>, Status>) -> Result<T> {
        match reply {
            Ok(reply)
                if self.matches(reply.metadata())
                    && !reply.metadata().contains_key("x-runner-code")
                    && !reply.metadata().contains_key("x-dispatched") =>
            {
                Ok(reply.into_inner())
            }
            Ok(_) => Err(invalid_response()),
            Err(status) => Err(self.failure(status)),
        }
    }

    fn failure(&self, status: Status) -> DeviceError {
        // Never propagate transport diagnostics or runner messages containing UI content.
        let headers = status.metadata();
        if !self.matches(headers) {
            return DeviceError::uncertain("TRANSPORT", "Unverified runner failure");
        }
        let mut codes = headers.get_all("x-runner-code").iter();
        let mut dispatch = headers.get_all("x-dispatched").iter();
        let Some(code) = codes.next().and_then(|c| c.to_str().ok()) else {
            return invalid_response();
        };
        let outcome = dispatch.next().and_then(|v| v.to_str().ok());
        if codes.next().is_some()
            || dispatch.next().is_some()
            || code.is_empty()
            || code.len() > 48
            || !code.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
        {
            return invalid_response();
        }
        // A repeated ID could refer to an earlier call that already took effect.
        if code == "DUPLICATE_ID" {
            return DeviceError::uncertain(code, "Runner received this request before");
        }
        match (status.code(), outcome) {
            (Code::FailedPrecondition, Some("no")) => {
                DeviceError::rejected(code, "Runner rejected request")
            }
            (_, Some("unknown")) => DeviceError::uncertain(code, "Runner outcome unknown"),
            _ => invalid_response(),
        }
    }
}

fn invalid_request() -> DeviceError {
    DeviceError::rejected("INVALID_REQUEST", "Invalid runner request")
}

fn invalid_response() -> DeviceError {
    DeviceError::uncertain("INVALID_RESPONSE", "Unverified runner reply")
}

fn valid_ref(reference: &str) -> bool {
    reference.strip_prefix('e').is_some_and(|digits| {
        !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

fn validate_screen(screen: &wire::Screen) -> Result<()> {
    let viewport = screen.viewport.ok_or_else(invalid_response)?;
    let keyboard = screen.keyboard.as_ref().ok_or_else(invalid_response)?;
    let valid_rect = |rect: wire::Rect| {
        [rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .all(f64::is_finite)
            && rect.width >= 0.0
            && rect.height >= 0.0
    };
    if let Some(visibility) = &screen.visibility {
        // The client interprets absent reasons in a known list as visible edges.
        if visibility.reasons.iter().any(|reason| {
            !matches!(
                reason.as_str(),
                "scroll-hidden-above" | "scroll-hidden-below"
            )
        }) {
            return Err(invalid_response());
        }
    }
    let mut references = HashSet::new();
    if ![viewport.width, viewport.height]
        .into_iter()
        .all(|n| n.is_finite() && n > 0.0)
        || keyboard.kind.is_empty()
        || keyboard.frame.is_some_and(|frame| !valid_rect(frame))
        || screen.nodes.iter().any(|node| {
            node.r#type.is_empty()
                || !references.insert(&node.r#ref)
                || !valid_ref(&node.r#ref)
                || !node.rect.is_some_and(valid_rect)
        })
    {
        return Err(invalid_response());
    }
    Ok(())
}
