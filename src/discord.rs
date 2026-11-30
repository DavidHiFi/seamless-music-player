//! Discord rich presence for the current track.

use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use serde_json::{json, Value};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FALLBACK_ICON: &str = "https://raw.githubusercontent.com/DavidHiFi/seamless-music-player/800d5b6b2f1034e4a82e828525771894d27660f4/assets/icon-preview.png";
const DOPAMINE_ID: &str = "826521040275636325";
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
    pub fn new(enabled: bool, application_id: &str) -> Self {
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
                    let mut presence = activity::Activity::new()
                        .activity_type(activity::ActivityType::Listening)
                        .details(title)
                        .state(&artists)
                        .assets(
                            activity::Assets::new()
                                .large_image(cover)
                                .large_text("Seamless Music Player"),
                        );
                    if duration > elapsed {
                        presence =
                            presence.timestamps(activity::Timestamps::new().start(start).end(end));
                    }
                    if connection.set_activity(presence).is_ok() {
                        sent = Some((signature, Instant::now(), start));
                    } else {
                        client = None;
                        sent = None;
                    }
                }
                disconnect(&mut client);
            });
        let mut discord = Self { active: false, tx };
        discord.configure(enabled, application_id);
        discord
    }

    pub fn configure(&mut self, enabled: bool, application_id: &str) {
        self.active = enabled
            && application_id != DOPAMINE_ID
            && (17..=20).contains(&application_id.len())
            && application_id.bytes().all(|byte| byte.is_ascii_digit());
        let id = if self.active { application_id } else { "" };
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
