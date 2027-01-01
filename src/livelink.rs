//! Cheat-gated loopback Live Link client for `r1xo` (CoDOL), `IW4x`, `iw3xo`, and `T6`.
//!
//! Uses a simple newline-delimited JSON protocol over `127.0.0.1` (default port `28971`).
//! All socket calls use tight non-blocking timeouts and fail soft when no game client is running.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 28971;
pub const PROTOCOL_VERSION: u32 = 1;

/// Live Link connection status.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LinkState {
    #[default]
    Disconnected,
    Connected {
        game: String,
        map: String,
    },
}

/// Outbound Live Link command sent to a listening game client.
#[derive(Clone, Debug)]
pub enum LinkCommand {
    Hello { build_id: String },
    CameraSync { pos: [f32; 3], yaw_deg: f32, pitch_deg: f32, fov_deg: f32 },
    VisionPush { text: String },
    Reload { command: String },
}

impl LinkCommand {
    #[must_use]
    pub fn to_json_line(&self) -> String {
        let val = match self {
            Self::Hello { build_id } => serde_json::json!({
                "type": "hello",
                "protocol": PROTOCOL_VERSION,
                "build_id": build_id,
                "cheats_required": true,
            }),
            Self::CameraSync { pos, yaw_deg, pitch_deg, fov_deg } => serde_json::json!({
                "type": "camera",
                "pos": pos,
                "yaw": yaw_deg,
                "pitch": pitch_deg,
                "fov": fov_deg,
            }),
            Self::VisionPush { text } => serde_json::json!({
                "type": "vision",
                "text": text,
            }),
            Self::Reload { command } => serde_json::json!({
                "type": "reload",
                "command": command,
            }),
        };
        format!("{val}\n")
    }
}

/// Lightweight loopback Live Link client.
pub struct LiveLinkClient {
    pub port: u16,
    pub state: LinkState,
    pub last_note: Option<String>,
    stream: Option<TcpStream>,
}

impl Default for LiveLinkClient {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            state: LinkState::Disconnected,
            last_note: None,
            stream: None,
        }
    }
}

impl LiveLinkClient {
    #[must_use]
    pub fn is_connected(&self) -> bool {
        matches!(self.state, LinkState::Connected { .. })
    }

    /// Connects to `127.0.0.1:<port>`, exchanges `hello` -> `welcome`, and verifies `sv_cheats`.
    pub fn connect(&mut self) -> Result<()> {
        self.disconnect();
        let addr: SocketAddr = ([127, 0, 0, 1], self.port).into();
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(150))
            .with_context(|| format!("no Live Link client listening on {addr}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));

        let hello = LinkCommand::Hello {
            build_id: format!("atlas-{}", env!("CARGO_PKG_VERSION")),
        };
        stream.write_all(hello.to_json_line().as_bytes())?;
        stream.flush()?;

        let mut line = String::new();
        let mut reader = BufReader::new(stream.try_clone()?);
        reader.read_line(&mut line).context("Live Link handshake timed out")?;
        let reply: serde_json::Value =
            serde_json::from_str(line.trim()).context("invalid Live Link handshake JSON")?;
        if reply.get("sv_cheats").and_then(serde_json::Value::as_bool) == Some(false) {
            bail!("Live Link refused: sv_cheats 1 is required on the game client");
        }
        let game = reply
            .get("game")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("CoD")
            .to_string();
        let map = reply
            .get("map")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        self.state = LinkState::Connected {
            game: game.clone(),
            map: map.clone(),
        };
        self.last_note = Some(format!("Connected to {game} ({map})"));
        self.stream = Some(stream);
        Ok(())
    }

    /// Sends one command over the active loopback socket.
    pub fn send(&mut self, cmd: &LinkCommand) -> Result<()> {
        let Some(stream) = self.stream.as_mut() else {
            bail!("Live Link is not connected");
        };
        if let Err(e) = stream.write_all(cmd.to_json_line().as_bytes()).and_then(|()| stream.flush()) {
            self.disconnect();
            return Err(e).context("Live Link connection lost");
        }
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.stream = None;
        self.state = LinkState::Disconnected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn loopback_handshake_and_commands_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut hello = String::new();
            reader.read_line(&mut hello).unwrap();
            assert!(hello.contains("\"type\":\"hello\""));
            sock.write_all(b"{\"type\":\"welcome\",\"game\":\"r1xo-3.19\",\"map\":\"mp_nuked\",\"sv_cheats\":true}\n")
                .unwrap();
            sock.flush().unwrap();
            let mut cmd = String::new();
            reader.read_line(&mut cmd).unwrap();
            cmd
        });

        let mut client = LiveLinkClient { port, ..Default::default() };
        client.connect().unwrap();
        assert_eq!(
            client.state,
            LinkState::Connected {
                game: "r1xo-3.19".into(),
                map: "mp_nuked".into()
            }
        );
        client
            .send(&LinkCommand::Reload { command: "map_restart".into() })
            .unwrap();
        let got = server.join().unwrap();
        assert!(got.contains("map_restart"));
        client.disconnect();
        assert!(!client.is_connected());
    }
}
