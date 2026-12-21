//! Discord rich presence for the current track. It uses the owner's own
//! registered app, so there is nothing to type in: the switch alone turns it on.

use discord_rich_presence::{DiscordIpc, DiscordIpcClient};
use serde_json::{json, Value};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FALLBACK_ICON: &str = "https://raw.githubusercontent.com/DavidHiFi/seamless-music-player/800d5b6b2f1034e4a82e828525771894d27660f4/assets/icon-preview.png";
/// The owner's "Seamless Workshop" Discord app (a public id, not a secret).
const APP_ID: &str = "1573117909683798127";
const RETRY: Duration = Duration::from_secs(5);
const REFRESH: Duration = Duration::from_secs(30);

enum Command {
    Configure(String),
    Update(Value),
    Shutdown,
}

pub struct Discord {
    active: bool,
    tx: Sender<Command>,
}

impl Discord {
    pub fn new(enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("smp-discord".into())
            .spawn(move || {
                let mut id = String::new();
                let mut client: Option<DiscordIpcClient> = None;
                let mut latest = None;
                let mut sent: Option<(String, Instant, i64)> = None;
                let mut next_attempt = Instant::now();
                loop {
                    match rx.recv_timeout(RETRY) {
                        Ok(Command::Configure(next_id)) => {
                            disconnect(&mut client);
                            id = next_id;
                            latest = None;
                            sent = None;
                            next_attempt = Instant::now();
                        }
                        Ok(Command::Update(state)) => latest = Some(state),
                        Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    let Some(state) = latest.as_ref() else {
                        continue;
                    };
                    let track = &state["track"];
                    let title = track["title"].as_str().unwrap_or("").trim();
                    if title.is_empty() || !state["playing"].as_bool().unwrap_or(false) {
                        disconnect(&mut client);
                        sent = None;
                        continue;
                    }
                    let artists = track["artists"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .filter(|artists| !artists.is_empty())
                        .unwrap_or_else(|| "Unknown artist".to_string());
                    let cover = track["artworkUrl"]
                        .as_str()
                        .filter(|url| url.starts_with("https://"))
                        .unwrap_or(FALLBACK_ICON);
                    let speed = state["speed"].as_f64().unwrap_or(1.0).max(0.25);
                    let elapsed = state["position"].as_f64().unwrap_or(0.0).max(0.0) / speed;
                    let duration = state["duration"].as_f64().unwrap_or(0.0).max(0.0) / speed;
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let start = now - elapsed.floor() as i64;
                    let end = start + duration.ceil() as i64;
                    let signature = format!("{track}\0{duration}\0{cover}");
                    if let Some((previous, published, previous_start)) = sent.as_ref() {
                        let stable_time = duration == 0.0 || previous_start.abs_diff(start) <= 2;
                        if previous == &signature && stable_time && published.elapsed() < REFRESH {
                            continue;
                        }
                    }
                    if client.is_none() {
                        if id.is_empty() || Instant::now() < next_attempt {
                            continue;
                        }
                        next_attempt = Instant::now() + RETRY;
                        client = connect(&id);
                    }
                    let Some(connection) = client.as_mut() else {
                        continue;
                    };
                    let album = track["album"].as_str().unwrap_or("").trim();
                    let mut presence = json!({
                        "type": 2,
                        "status_display_type": 2,
                        "details": clip(title),
                        "state": clip(&artists),
                        "assets": {
                            "large_image": cover,
                            "large_text": clip(if album.is_empty() { "Seamless Music Player" } else { album }),
                            "small_image": "logo",
                            "small_text": "Seamless Music Player",
                        },
                    });
                    if duration > elapsed {
                        presence["timestamps"] = json!({ "start": start, "end": end });
                    }
                    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos().to_string();
                    let payload = json!({
                        "cmd": "SET_ACTIVITY",
                        "args": { "pid": std::process::id(), "activity": presence },
                        "nonce": nonce,
                    });
                    // A reply with an error code (opcode 2, or a code in data) is
                    // not success: drop the pipe and try again rather than
                    // keeping a dead status.
                    let accepted = connection.send(payload, 1).is_ok()
                        && matches!(connection.recv(), Ok((1, reply)) if reply["data"]["code"].is_null());
                    if accepted {
                        sent = Some((signature, Instant::now(), start));
                    } else {
                        client = None;
                        sent = None;
                    }
                }
                disconnect(&mut client);
            });
        let mut discord = Self { active: false, tx };
        discord.configure(enabled);
        discord
    }

    pub fn configure(&mut self, enabled: bool) {
        self.active = enabled;
        let id = if enabled { APP_ID } else { "" };
        let _ = self.tx.send(Command::Configure(id.to_string()));
    }

    pub fn update(&self, state: &Value) {
        if self.active {
            let _ = self.tx.send(Command::Update(state.clone()));
        }
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Shutdown);
    }
}

/// Discord drops a status whose text is over 128 characters or under 2.
fn clip(text: &str) -> String {
    let mut s: String = text.chars().take(128).collect();
    while s.chars().count() < 2 {
        s.push(' ');
    }
    s
}

fn connect(id: &str) -> Option<DiscordIpcClient> {
    let mut client = DiscordIpcClient::new(id).ok()?;
    client.connect_ipc().ok()?;
    client.send(json!({ "v": 1, "client_id": id }), 0).ok()?;
    let (opcode, reply) = client.recv().ok()?;
    (opcode == 1 && reply["evt"] == "READY").then_some(client)
}

fn disconnect(client: &mut Option<DiscordIpcClient>) {
    if let Some(mut connection) = client.take() {
        let _ = connection.clear_activity();
        let _ = connection.close();
    }
}
