use crate::{Result, random_hex};
use hyper_util::rt::TokioIo;
use ios_protocol::{DeviceError, Operation, RunnerClient};
use plist::{Dictionary, Value as Plist};
use serde_json::Value;
use std::{
    io,
    net::{SocketAddrV4, TcpStream},
    os::unix::net::UnixStream,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream as AsyncUnixStream,
    runtime::{Builder, Runtime},
    time::timeout,
};
use tonic::transport::Endpoint;

const MUX_TIMEOUT: Duration = Duration::from_secs(4);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

fn runtime() -> io::Result<Runtime> {
    Builder::new_current_thread().enable_all().build()
}

pub(crate) fn local(
    addr: SocketAddrV4,
    token: &str,
    app: Option<String>,
    op: Operation,
) -> Result<Value> {
    exchange(token, app, op, || {
        let stream = TcpStream::connect_timeout(&addr.into(), CONNECT_TIMEOUT)?;
        stream.set_nonblocking(true)?;
        tokio::net::TcpStream::from_std(stream)
    })
}

pub(crate) fn over_usb(stream: UnixStream, token: &str, app: &str, op: Operation) -> Result<Value> {
    exchange(token, Some(app.to_owned()), op, || {
        stream.set_nonblocking(true)?;
        AsyncUnixStream::from_std(stream)
    })
}

fn exchange<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    token: &str,
    app: Option<String>,
    op: Operation,
    connect: impl FnOnce() -> io::Result<S>,
) -> Result<Value> {
    let failed = || DeviceError::rejected("CONNECT", "Cannot connect to runner");
    let id = random_hex::<16>()?;
    runtime().map_err(|_| failed())?.block_on(async {
        // Only the preselected stream can reach the runner. Never reconnect or resolve the URI.
        let mut socket = Some(TokioIo::new(connect().map_err(|_| failed())?));
        let connector = tower::service_fn(move |_| {
            let closed = io::Error::from(io::ErrorKind::NotConnected);
            std::future::ready(socket.take().ok_or(closed))
        });
        let endpoint = Endpoint::from_static("http://127.0.0.1");
        let channel = timeout(CONNECT_TIMEOUT, endpoint.connect_with_connector(connector))
            .await
            .map_err(|_| failed())?
            .map_err(|_| failed())?;
        RunnerClient::new(channel, token, app)?
            .execute(&id, op)
            .await
    })
}

fn mux_error() -> DeviceError {
    DeviceError::rejected("USB", "Cannot establish verified USB connection")
}

// usbmuxd uses a little-endian length (including header), version, message and tag.
async fn plist_rpc(
    stream: &mut AsyncUnixStream,
    tag: u32,
    fields: Dictionary,
) -> io::Result<Dictionary> {
    const MAX_PLIST: usize = 1024 * 1024;
    let mut frame = vec![0; 16];
    Plist::Dictionary(fields)
        .to_writer_xml(&mut frame)
        .map_err(io::Error::other)?;
    let len = frame.len() as u32;
    let header = [len, 1, 8, tag].map(u32::to_le_bytes);
    frame[..16].copy_from_slice(header.as_flattened());
    stream.write_all(&frame).await?;
    let mut header = [0; 16];
    stream.read_exact(&mut header).await?;
    let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    let len = word(0) as usize;
    if !(17..=MAX_PLIST).contains(&len) || word(4) != 1 || word(8) != 8 || word(12) != tag {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len - 16];
    stream.read_exact(&mut body).await?;
    Plist::from_reader_xml(&body[..])
        .ok()
        .and_then(Plist::into_dictionary)
        .ok_or(io::ErrorKind::InvalidData.into())
}

fn message(kind: &str) -> Dictionary {
    let mut d = Dictionary::new();
    d.insert("MessageType".into(), kind.into());
    d.insert("ClientVersionString".into(), "ios-device/1".into());
    d.insert("ProgName".into(), "ios-device".into());
    d.insert("kLibUSBMuxVersion".into(), 3u32.into());
    d
}

fn matches_udid(serial: &str, udid: &str) -> bool {
    // Some mux implementations omit the separator in modern 8-16 UDIDs.
    serial.eq_ignore_ascii_case(udid)
        || (serial.len() == 24
            && udid.len() == 25
            && udid.as_bytes()[8] == b'-'
            && serial.eq_ignore_ascii_case(&udid.replace('-', "")))
}

async fn negotiate(
    mut daemon: impl AsyncFnMut() -> io::Result<AsyncUnixStream>,
    udid: &str,
    port: u16,
) -> Result<UnixStream> {
    let devices = {
        let mut stream = daemon().await.map_err(|_| mux_error())?;
        plist_rpc(&mut stream, 1, message("ListDevices"))
            .await
            .map_err(|_| mux_error())?
    };
    let mut matches = devices
        .get("DeviceList")
        .and_then(Plist::as_array)
        .ok_or_else(mux_error)?
        .iter()
        .filter_map(Plist::as_dictionary)
        .filter(|entry| {
            let Some(props) = entry.get("Properties").and_then(Plist::as_dictionary) else {
                return false;
            };
            props.get("ConnectionType").and_then(Plist::as_string) == Some("USB")
                && props
                    .get("SerialNumber")
                    .and_then(Plist::as_string)
                    .is_some_and(|s| matches_udid(s, udid))
        });
    let id = matches
        .next()
        .and_then(|d| d.get("DeviceID"))
        .and_then(Plist::as_unsigned_integer)
        .and_then(|id| u32::try_from(id).ok())
        .ok_or_else(mux_error)?;
    if matches.next().is_some() || id == 0 {
        return Err(mux_error());
    }
    let mut fields = message("Connect");
    fields.insert("DeviceID".into(), id.into());
    fields.insert("PortNumber".into(), u32::from(port.to_be()).into());
    let mut stream = daemon().await.map_err(|_| mux_error())?;
    let answer = plist_rpc(&mut stream, 2, fields)
        .await
        .map_err(|_| mux_error())?;
    if answer.get("MessageType").and_then(Plist::as_string) != Some("Result") {
        return Err(mux_error());
    }
    match answer.get("Number").and_then(Plist::as_unsigned_integer) {
        Some(0) => stream.into_std().map_err(|_| mux_error()),
        Some(3) => Err(DeviceError::rejected(
            "NOT_LISTENING",
            "Runner not listening",
        )),
        _ => Err(mux_error()),
    }
}

fn tunnel(
    daemon: impl AsyncFnMut() -> io::Result<AsyncUnixStream>,
    udid: &str,
    port: u16,
    limit: Duration,
) -> Result<UnixStream> {
    // Bound both connections and all plist I/O with one deadline.
    runtime().map_err(|_| mux_error())?.block_on(async {
        timeout(limit, negotiate(daemon, udid, port))
            .await
            .map_err(|_| mux_error())?
    })
}

pub(crate) fn usb(udid: &str, port: u16) -> Result<UnixStream> {
    tunnel(
        || AsyncUnixStream::connect("/var/run/usbmuxd"),
        udid,
        port,
        MUX_TIMEOUT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{Read, Write},
        thread,
        time::Instant,
    };

    fn fake_daemon(
        peers: impl IntoIterator<Item = UnixStream>,
    ) -> impl AsyncFnMut() -> io::Result<AsyncUnixStream> {
        let mut streams = peers.into_iter();
        async move || {
            let stream = streams.next().expect("unexpected connection");
            stream.set_nonblocking(true)?;
            AsyncUnixStream::from_std(stream)
        }
    }

    fn read_request(s: &mut UnixStream, tag: u32) -> Dictionary {
        let mut header = [0; 16];
        s.read_exact(&mut header).unwrap();
        let [len, version, kind, id] = header
            .as_chunks::<4>()
            .0
            .first_chunk::<4>()
            .unwrap()
            .map(u32::from_le_bytes);
        assert_eq!([version, kind, id], [1, 8, tag]);
        let mut body = vec![0; len as usize - 16];
        s.read_exact(&mut body).unwrap();
        Plist::from_reader_xml(&body[..])
            .unwrap()
            .into_dictionary()
            .unwrap()
    }

    fn reply(s: &mut UnixStream, tag: u32, body: Value) {
        let mut buf = vec![];
        plist::to_writer_xml(&mut buf, &body).unwrap();
        for n in [buf.len() as u32 + 16, 1, 8, tag] {
            s.write_all(&n.to_le_bytes()).unwrap();
        }
        s.write_all(&buf).unwrap();
    }

    fn fake_mux(
        devices: Value,
        result: Option<u32>,
    ) -> (
        impl AsyncFnMut() -> io::Result<AsyncUnixStream>,
        thread::JoinHandle<()>,
    ) {
        let (a, mut b) = UnixStream::pair().unwrap();
        let (c, mut d) = UnixStream::pair().unwrap();
        let handle = thread::spawn(move || {
            let req = read_request(&mut b, 1);
            assert_eq!(req["MessageType"].as_string(), Some("ListDevices"));
            reply(&mut b, 1, json!({"DeviceList":devices}));
            drop(b);
            if let Some(n) = result {
                let req = read_request(&mut d, 2);
                assert_eq!(req["MessageType"].as_string(), Some("Connect"));
                assert_eq!(req["DeviceID"].as_unsigned_integer(), Some(7));
                assert_eq!(req["PortNumber"].as_unsigned_integer(), Some(0x3412));
                reply(&mut d, 2, json!({"MessageType":"Result","Number":n}));
                if n == 0 {
                    d.write_all(b"tunneled").unwrap();
                }
            }
        });
        (fake_daemon([a, c]), handle)
    }

    #[test]
    fn selects_exact_usb_match_and_preserves_tunnel_bytes() {
        let usb = json!({"DeviceID":7,"Properties":{"ConnectionType":"USB","SerialNumber":"a1"}});
        let network =
            json!({"DeviceID":5,"Properties":{"ConnectionType":"Network","SerialNumber":"A1"}});
        let other = json!({"DeviceID":6,"Properties":{"ConnectionType":"USB","SerialNumber":"A2"}});
        let devices = json!([network, other, usb]);
        let (s, handle) = fake_mux(devices.clone(), Some(0));
        let mut socket = tunnel(s, "A1", 0x1234, MUX_TIMEOUT).unwrap();
        socket.set_nonblocking(false).unwrap();
        let mut text = String::new();
        socket.read_to_string(&mut text).unwrap();
        assert_eq!(text, "tunneled");
        handle.join().unwrap();
        for (list, result, code) in [
            (devices, Some(3), "NOT_LISTENING"),
            (json!([usb, usb]), None, "USB"),
            (json!([other, network]), None, "USB"),
            (json!([usb]), Some(1), "USB"),
        ] {
            let (s, handle) = fake_mux(list, result);
            assert_eq!(tunnel(s, "A1", 0x1234, MUX_TIMEOUT).unwrap_err().code, code);
            handle.join().unwrap();
        }
    }

    #[test]
    fn bad_mux_lengths_versions_messages_and_tags_fail_before_allocation() {
        for header in [
            [15u32, 1, 8, 1],
            [u32::MAX, 1, 8, 1],
            [32, 2, 8, 1],
            [32, 1, 7, 1],
            [32, 1, 8, 2],
        ] {
            let (a, mut b) = UnixStream::pair().unwrap();
            for n in header {
                b.write_all(&n.to_le_bytes()).unwrap();
            }
            assert_eq!(
                tunnel(fake_daemon([a]), "A1", 1, MUX_TIMEOUT)
                    .unwrap_err()
                    .code,
                "USB"
            );
        }
    }

    #[test]
    fn stalled_peer_hits_deadline() {
        let (a, _b) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let limit = Duration::from_millis(25);
        let err = tunnel(fake_daemon([a]), "A1", 1, limit).unwrap_err();
        assert_eq!(err.code, "USB");
        assert!(start.elapsed() >= limit);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
