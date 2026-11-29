//! Discord rich presence for the current track.

use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use serde_json::Value;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// Same public Discord application used by Dopamine Enhanced.
const CLIENT_ID: &str = "826521040275636325";

enum Command {
    Update(Value),
    Clear,
    Shutdown,
}

pub struct Discord {
    pub enabled: bool,
    tx: Sender<Command>,
}

impl Discord {
    pub fn new(enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("smp-discord".into())
            .spawn(move || {
                let mut client: Option<DiscordIpcClient> = None;
                let mut last_activity = String::new();
                let mut last_connect_attempt = Instant::now() - Duration::from_secs(10);
                while let Ok(command) = rx.recv() {
                    match command {
                        Command::Update(state) => {
                            let track = &state["track"];
                            let title = track["title"].as_str().unwrap_or("").trim();
                            if title.is_empty() {
                                if let Some(client) = client.as_mut() {
                                    let _ = client.clear_activity();
                                }
                                last_activity.clear();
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
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    track["artist"].as_str().unwrap_or("").to_string()
                                });
                            let album = track["album"].as_str().unwrap_or("");
                            let playing = state["playing"].as_bool().unwrap_or(false);
                            let signature = format!("{title}\0{artists}\0{album}\0{playing}");
                            if signature == last_activity && client.is_some() {
                                continue;
                            }
                            let now = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let elapsed = state["position"].as_f64().unwrap_or(0.0).max(0.0) as i64;
                            let duration =
                                state["duration"].as_f64().unwrap_or(0.0).max(0.0) as i64;
                            let mut activity = activity::Activity::new()
                                .activity_type(activity::ActivityType::Listening)
                                .details(title)
                                .state(if artists.is_empty() {
                                    "Unknown artist"
                                } else {
                                    &artists
                                })
                                .assets(
                                    activity::Assets::new()
                                        .large_image("icon")
                                        .large_text("Seamless Music Player"),
                                );
                            if playing && duration > elapsed && duration > 0 {
                                activity = activity.timestamps(
                                    activity::Timestamps::new()
                                        .start(now - elapsed)
                                        .end(now + duration - elapsed),
                                );
                            }
                            if client.is_none()
                                && last_connect_attempt.elapsed() >= Duration::from_secs(5)
                            {
                                last_connect_attempt = Instant::now();
                                if let Ok(mut new_client) = DiscordIpcClient::new(CLIENT_ID) {
                                    if new_client.connect().is_ok() {
                                        client = Some(new_client);
                                    }
                                }
                            }
                            match client
                                .as_mut()
                                .map(|active_client| active_client.set_activity(activity).is_ok())
                            {
                                Some(true) => last_activity = signature,
                                Some(false) => {
                                    if let Some(active_client) = client.as_mut() {
                                        let _ = active_client.close();
                                    }
                                    client = None;
                                    last_activity.clear();
                                }
                                None => {}
                            }
                        }
                        Command::Clear => {
                            if let Some(client) = client.as_mut() {
                                let _ = client.clear_activity();
                            }
                            last_activity.clear();
                        }
                        Command::Shutdown => {
                            if let Some(client) = client.as_mut() {
                                let _ = client.clear_activity();
                                let _ = client.close();
                            }
                            break;
                        }
                    }
                }
            });
        Discord { enabled, tx }
    }

    pub fn update(&mut self, state: &Value) {
        if self.enabled {
            let _ = self.tx.send(Command::Update(state.clone()));
        }
    }

    pub fn clear(&mut self) {
        let _ = self.tx.send(Command::Clear);
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
    }
}
