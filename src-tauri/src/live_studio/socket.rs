//! Whether LIVE Studio is LIVE now, asked on the local socket its own Stream Deck plugin uses
//! (socket.io on 127.0.0.1, subprotocol `streamdeck_ttls_v1`). Read only: the app joins the room,
//! asks for the settings once and reads `stream_status`. LIVE Studio answers only in its editor
//! (where a LIVE runs): connected without an answer means it's elsewhere, so not LIVE; anything
//! less than a connection is "can't tell", which the setup treats as a reason to stop.

use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

/// The ports LIVE Studio tries, in its order (it takes the first free one).
const PORTS: [u16; 7] = [28189, 39728, 34246, 42205, 38534, 40825, 40622];
const PROTOCOL: &str = "streamdeck_ttls_v1";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(1500);
const ANSWER_TIMEOUT: Duration = Duration::from_millis(1500);

/// What one socket.io packet says about LIVE, if it is the settings: `Some(true)` when LIVE.
pub fn live_in_packet(text: &str) -> Option<bool> {
    let body = text.strip_prefix("42")?;
    let event: serde_json::Value = serde_json::from_str(body).ok()?;
    let parts = event.as_array()?;
    if parts.first()?.as_str()? != "stream_deck/sync_settings" {
        return None;
    }
    // The settings come as a JSON string inside the event.
    let settings: serde_json::Value = match parts.get(1)? {
        serde_json::Value::String(text) => serde_json::from_str(text).ok()?,
        other => other.clone(),
    };
    Some(settings.get("stream_status")?.as_i64()? != 0)
}

fn open(port: u16) -> Option<WebSocket<TcpStream>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    // A busy computer (encoding a LIVE) may answer the upgrade slowly: wait for it whole.
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
    let mut request = format!("ws://127.0.0.1:{port}/socket.io/?EIO=4&transport=websocket")
        .into_client_request()
        .ok()?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", HeaderValue::from_static(PROTOCOL));
    let (socket, _) = tungstenite::client(request, stream).ok()?;
    // Short reads from here, so the loop below can watch its own deadline.
    socket
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)))
        .ok()?;
    Some(socket)
}

/// `Some(true)` LIVE; `Some(false)` connected and not LIVE (its settings say so, or it's not in
/// the editor); `None` can't tell (no socket, or it broke off before connecting).
pub fn is_live() -> Option<bool> {
    let mut socket = PORTS.iter().find_map(|port| open(*port))?;
    let deadline = Instant::now() + ANSWER_TIMEOUT;
    let mut asked = false;
    let mut connected = false;
    while Instant::now() < deadline {
        match socket.read() {
            Ok(Message::Text(text)) => {
                let text = text.as_str();
                if text.starts_with('0') {
                    let _ = socket.send(Message::text("40"));
                } else if text.starts_with("40") && !asked {
                    asked = true;
                    connected = true;
                    let _ = socket.send(Message::text(r#"42["stream_deck/join_room"]"#));
                    let _ = socket.send(Message::text(r#"42["stream_deck/sync_settings"]"#));
                } else if text == "2" {
                    let _ = socket.send(Message::text("3"));
                } else if let Some(live) = live_in_packet(text) {
                    let _ = socket.close(None);
                    return Some(live);
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    }
    let _ = socket.close(None);
    connected.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_live_from_the_settings_packet() {
        let packet = |status: i64| {
            let settings = serde_json::json!({ "stream_status": status, "scene": "A" }).to_string();
            format!(
                "42{}",
                serde_json::json!(["stream_deck/sync_settings", settings])
            )
        };
        assert_eq!(live_in_packet(&packet(0)), Some(false));
        assert_eq!(live_in_packet(&packet(2)), Some(true));
        assert_eq!(live_in_packet(r#"42["stream_deck/join_room"]"#), None);
        assert_eq!(live_in_packet("40{\"sid\":\"x\"}"), None);
        assert_eq!(live_in_packet("2"), None);
    }
}
