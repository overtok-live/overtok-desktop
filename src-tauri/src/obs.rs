//! OBS through the app (ADR 0010). A page can't always reach obs-websocket: the Mac app's web view
//! (WebKit) blocks `ws://` from an https page, and browsers ask before a site talks to the
//! computer. So the dashboard's OBS connection goes through these commands: one plain `ws://`
//! socket per connection, speaking only obs-websocket's JSON protocol, its messages handed to the
//! window that opened it. The app also reads obs-websocket's own settings file, so setup can offer
//! the port and password instead of asking the streamer to copy them.

use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager, State, Url, WebviewWindow};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, Role};
use tungstenite::{Message, WebSocket};

/// The only subprotocol the app speaks for the dashboard: obs-websocket's JSON.
pub const OBS_PROTOCOL: &str = "obswebsocket.json";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long OBS has to answer a close before the app drops the connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
enum Out {
    Text(String),
    Close,
}

#[derive(Default)]
pub struct ObsSockets {
    next: AtomicU32,
    open: Mutex<HashMap<u32, mpsc::Sender<Out>>>,
}

/// What reaches the page about a socket: a message, or its close.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
enum SocketEvent {
    Message { id: u32, data: String },
    Closed { id: u32, code: u16, reason: String },
}

/// An obs-websocket address the app will open: `ws://` with a host, nothing else.
pub fn check_address(address: &str) -> Result<Url, String> {
    let url = Url::parse(address).map_err(|_| "address".to_string())?;
    if url.scheme() != "ws" || url.host_str().is_none() {
        return Err("address".into());
    }
    Ok(url)
}

/// One connection used by two threads: one waits for OBS's messages, the other for the page's.
/// Both sleep until there is something to do (OBS stays connected for hours). A write goes out
/// whole before the next one starts, so the reader's own answers (pongs, a close) never land in the
/// middle of a message.
#[derive(Clone)]
struct Shared {
    stream: Arc<TcpStream>,
    writing: Arc<Mutex<()>>,
}

impl Shared {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream: Arc::new(stream),
            writing: Arc::default(),
        }
    }
}

impl Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        (&*self.stream).read(buf)
    }
}

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _turn = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        (&*self.stream).write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        (&*self.stream).flush()
    }
}

/// Sends the page's messages to OBS until its close, or until the reading side is done.
fn write_all(stream: Shared, out: &mpsc::Receiver<Out>) {
    let mut socket = WebSocket::from_raw_socket(stream.clone(), Role::Client, None);
    while let Ok(next) = out.recv() {
        match next {
            Out::Text(text) => {
                let _ = socket.send(Message::text(text));
            }
            Out::Close => {
                let _ = socket.close(Some(CloseFrame {
                    code: CloseCode::Normal,
                    reason: "".into(),
                }));
                let _ = socket.flush();
                // OBS answers and the reading side ends; an OBS that hangs is cut off.
                if out.recv_timeout(CLOSE_TIMEOUT) != Err(mpsc::RecvTimeoutError::Disconnected) {
                    let _ = stream.stream.shutdown(Shutdown::Both);
                }
                return;
            }
        }
    }
}

/// Hands on OBS's messages until the connection ends; answers its close code and reason.
fn read_all(mut socket: WebSocket<Shared>, on_text: impl Fn(String)) -> (u16, String) {
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => on_text(text.to_string()),
            Ok(Message::Close(frame)) => {
                let _ = socket.flush();
                return frame.map_or((1005, String::new()), |f| {
                    (u16::from(f.code), f.reason.to_string())
                });
            }
            Ok(_) => {}
            Err(tungstenite::Error::ConnectionClosed) => return (1000, String::new()),
            Err(_) => return (1006, String::new()),
        }
    }
}

fn open_socket(url: &Url) -> Result<WebSocket<Shared>, String> {
    let host = url.host_str().unwrap_or_default();
    let port = url.port_or_known_default().unwrap_or(4455);
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|_| "unreachable".to_string())?
        .next()
        .ok_or("unreachable")?;
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| "unreachable")?;
    stream.set_read_timeout(Some(CONNECT_TIMEOUT)).ok();
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| "address".to_string())?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        OBS_PROTOCOL.parse().expect("a valid header"),
    );
    let (socket, _) =
        tungstenite::client(request, Shared::new(stream)).map_err(|_| "unreachable")?;
    socket.get_ref().stream.set_read_timeout(None).ok();
    Ok(socket)
}

/// Opens a socket to obs-websocket; its messages and close come as `obs-socket` events.
#[tauri::command]
pub async fn obs_open(
    window: WebviewWindow,
    sockets: State<'_, ObsSockets>,
    url: String,
    protocol: String,
) -> Result<u32, String> {
    if protocol != OBS_PROTOCOL {
        return Err("protocol".into());
    }
    let url = check_address(&url)?;
    let socket = tauri::async_runtime::spawn_blocking(move || open_socket(&url))
        .await
        .map_err(|_| "unreachable".to_string())??;
    let id = sockets.next.fetch_add(1, Ordering::Relaxed) + 1;
    let (tx, rx) = mpsc::channel::<Out>();
    sockets.open.lock().unwrap().insert(id, tx);
    let label = window.label().to_string();
    let app = window.app_handle().clone();
    let writing = socket.get_ref().clone();
    std::thread::spawn(move || write_all(writing, &rx));
    std::thread::spawn(move || {
        let send = |event: SocketEvent| {
            let _ = app.emit_to(label.as_str(), "obs-socket", event);
        };
        let (code, reason) = read_all(socket, |data| send(SocketEvent::Message { id, data }));
        send(SocketEvent::Closed { id, code, reason });
        // Dropping its sender ends the writing thread too.
        if let Some(sockets) = app.try_state::<ObsSockets>() {
            sockets.open.lock().unwrap().remove(&id);
        }
    });
    Ok(id)
}

#[tauri::command]
pub fn obs_send(sockets: State<ObsSockets>, id: u32, data: String) -> Result<(), String> {
    let open = sockets.open.lock().unwrap();
    let tx = open.get(&id).ok_or("closed")?;
    tx.send(Out::Text(data)).map_err(|_| "closed".to_string())
}

#[tauri::command]
pub fn obs_close(sockets: State<ObsSockets>, id: u32) {
    if let Some(tx) = sockets.open.lock().unwrap().get(&id) {
        let _ = tx.send(Out::Close);
    }
}

/// obs-websocket's settings on this computer, as setup needs them.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsSettings {
    /// "Enable WebSocket server" is ticked.
    pub enabled: bool,
    pub port: u16,
    /// "Enable Authentication" is ticked; then the password is what OBS shows.
    pub auth: bool,
    pub password: Option<String>,
}

/// obs-websocket 5.3+ (OBS 30 and newer): `plugin_config/obs-websocket/config.json`.
pub fn parse_json_settings(text: &str) -> Option<ObsSettings> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let port = value.get("server_port")?.as_u64()?;
    Some(ObsSettings {
        enabled: value.get("server_enabled")?.as_bool()?,
        port: u16::try_from(port).ok()?,
        auth: value.get("auth_required")?.as_bool()?,
        password: value
            .get("server_password")
            .and_then(|p| p.as_str())
            .filter(|p| !p.is_empty())
            .map(str::to_string),
    })
}

/// obs-websocket 5.0–5.2 (OBS 28, 29): the `[OBSWebSocket]` section of `global.ini`.
pub fn parse_ini_settings(text: &str) -> Option<ObsSettings> {
    let mut in_section = false;
    let mut values: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[OBSWebSocket]";
        } else if in_section {
            if let Some((key, value)) = line.split_once('=') {
                values.insert(key.trim(), value.trim());
            }
        }
    }
    let truthy = |key: &str| values.get(key).is_some_and(|v| *v == "true");
    Some(ObsSettings {
        enabled: truthy("ServerEnabled"),
        port: values.get("ServerPort")?.parse().ok()?,
        auth: truthy("AuthRequired"),
        password: values
            .get("ServerPassword")
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string()),
    })
}

/// Where OBS keeps its settings on this computer (Linux: also the Flatpak's).
fn obs_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.extend(home.map(|h| h.join("Library/Application Support/obs-studio")));
    } else if cfg!(windows) {
        dirs.extend(std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("obs-studio")));
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.clone().map(|h| h.join(".config")));
        dirs.extend(config.map(|c| c.join("obs-studio")));
        dirs.extend(home.map(|h| h.join(".var/app/com.obsproject.Studio/config/obs-studio")));
    }
    dirs
}

fn read_settings(dir: &Path) -> Option<ObsSettings> {
    let json = dir.join("plugin_config/obs-websocket/config.json");
    if let Some(found) = std::fs::read_to_string(json)
        .ok()
        .and_then(|t| parse_json_settings(&t))
    {
        return Some(found);
    }
    ["user.ini", "global.ini"]
        .iter()
        .filter_map(|name| std::fs::read_to_string(dir.join(name)).ok())
        .find_map(|text| parse_ini_settings(&text))
}

/// obs-websocket's settings, if OBS is installed here; none otherwise.
#[tauri::command]
pub fn obs_settings() -> Option<ObsSettings> {
    obs_dirs().iter().find_map(|dir| read_settings(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_plain_obs_addresses() {
        assert!(check_address("ws://127.0.0.1:4455").is_ok());
        assert!(check_address("ws://192.168.1.20:4456").is_ok());
        assert!(check_address("wss://example.com").is_err());
        assert!(check_address("https://127.0.0.1:4455").is_err());
        assert!(check_address("not an address").is_err());
    }

    /// An OBS on this computer: takes one connection and hands it to `play`.
    fn fake_obs(play: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> Url {
        use tungstenite::handshake::server::{Request, Response};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            #[allow(clippy::result_large_err)]
            let socket = tungstenite::accept_hdr(stream, |_: &Request, mut answer: Response| {
                answer
                    .headers_mut()
                    .insert("Sec-WebSocket-Protocol", OBS_PROTOCOL.parse().unwrap());
                Ok(answer)
            });
            play(socket.unwrap());
        });
        Url::parse(&format!("ws://127.0.0.1:{port}")).unwrap()
    }

    #[test]
    fn messages_cross_both_ways_while_the_other_side_waits() {
        // OBS answers each message, sends one of its own with a ping before it, then sees the close.
        let url = fake_obs(|mut obs| {
            obs.send(Message::text("hello")).unwrap();
            for _ in 0..2 {
                let text = loop {
                    match obs.read().unwrap() {
                        Message::Text(text) => break text,
                        Message::Pong(_) => {}
                        other => panic!("{other:?}"),
                    }
                };
                obs.send(Message::Ping("p".into())).unwrap();
                obs.send(Message::text(format!("got {text}"))).unwrap();
            }
            while obs.read().is_ok() {}
        });
        let socket = open_socket(&url).unwrap();
        let (tx, rx) = mpsc::channel();
        let (heard, hear) = mpsc::channel();
        let writing = socket.get_ref().clone();
        let writer = std::thread::spawn(move || write_all(writing, &rx));
        let reader = std::thread::spawn(move || read_all(socket, |text| heard.send(text).unwrap()));
        let next = || hear.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), "hello");
        let big = "x".repeat(300_000);
        tx.send(Out::Text("one".into())).unwrap();
        assert_eq!(next(), "got one");
        tx.send(Out::Text(big.clone())).unwrap();
        assert_eq!(next(), format!("got {big}"));
        tx.send(Out::Close).unwrap();
        assert_eq!(reader.join().unwrap().0, 1000);
        drop(tx);
        writer.join().unwrap();
    }

    #[test]
    fn a_connection_obs_drops_ends_both_sides() {
        let url = fake_obs(drop);
        let socket = open_socket(&url).unwrap();
        let (tx, rx) = mpsc::channel();
        let writing = socket.get_ref().clone();
        let writer = std::thread::spawn(move || write_all(writing, &rx));
        assert_eq!(read_all(socket, |_| {}).0, 1006);
        drop(tx);
        writer.join().unwrap();
    }

    #[test]
    fn reads_obs_30_settings() {
        let text = r#"{"alerts_enabled":false,"auth_required":true,"first_load":false,
            "server_enabled":true,"server_password":"s3cret","server_port":4455}"#;
        assert_eq!(
            parse_json_settings(text),
            Some(ObsSettings {
                enabled: true,
                port: 4455,
                auth: true,
                password: Some("s3cret".into())
            })
        );
        let off = r#"{"auth_required":false,"server_enabled":false,"server_password":"","server_port":4456}"#;
        assert_eq!(
            parse_json_settings(off),
            Some(ObsSettings {
                enabled: false,
                port: 4456,
                auth: false,
                password: None
            })
        );
        assert_eq!(parse_json_settings("{}"), None);
    }

    #[test]
    fn reads_obs_28_settings_from_its_section_only() {
        let text = "[General]\nServerPort=1\n\n[OBSWebSocket]\nFirstLoad=false\nServerEnabled=true\nServerPort=4455\nAlertsEnabled=false\nAuthRequired=true\nServerPassword=abc123\n";
        assert_eq!(
            parse_ini_settings(text),
            Some(ObsSettings {
                enabled: true,
                port: 4455,
                auth: true,
                password: Some("abc123".into())
            })
        );
        assert_eq!(parse_ini_settings("[General]\nServerPort=4455\n"), None);
    }
}
