use super::{Bookmark, Item, protocol, runtime};
use crate::explorer::{open_with, view::ExplorerView};
use gpui::{Context, PromptButton, PromptLevel, Window};
#[cfg(not(target_os = "linux"))]
use std::path::Path;
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

struct Player {
    name: &'static str,
    path: PathBuf,
    #[cfg(target_os = "linux")]
    flatpak: Option<&'static str>,
}

impl Player {
    fn launch(&self, urls: &[String]) -> Result<std::process::Child, String> {
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut c = Command::new("/usr/bin/open");
            c.arg("-a").arg(&self.path);
            c
        };
        #[cfg(not(target_os = "macos"))]
        let mut command = Command::new(&self.path);
        #[cfg(target_os = "linux")]
        if let Some(id) = self.flatpak {
            command.args(["run", id]);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command
            .args(urls)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start {}. {e}", self.name))
    }
}

#[cfg(not(target_os = "macos"))]
fn executable(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))
        .find(|path| path.is_file())
}

fn players(item: &Item) -> (bool, Vec<Player>) {
    #[cfg(target_os = "linux")]
    let default = open_with::linux_default_desktop_id_for_mime(&item.mime)
        .unwrap_or_default()
        .to_lowercase();
    #[cfg(not(target_os = "linux"))]
    let association =
        open_with::default_application_for_file(&std::env::temp_dir().join(item.file_name()))
            .and_then(|app| app.path);
    #[cfg(not(target_os = "linux"))]
    let default = association
        .as_deref()
        .and_then(Path::file_stem)
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let mut result = Vec::new();
    for (name, cmd) in [("mpv", "mpv"), ("VLC", "vlc")] {
        #[cfg(target_os = "windows")]
        let path = association
            .clone()
            .filter(|p| default == cmd && p.is_absolute() && p.is_file())
            .or_else(|| executable(cmd))
            .or_else(|| {
                let relative = if cmd == "vlc" {
                    r"VideoLAN\VLC\vlc.exe"
                } else {
                    r"mpv\mpv.exe"
                };
                ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
                    .into_iter()
                    .filter_map(std::env::var_os)
                    .map(|dir| PathBuf::from(dir).join(relative))
                    .find(|p| p.is_file())
            });
        #[cfg(target_os = "macos")]
        let path = association
            .clone()
            .filter(|p| default == cmd && p.is_dir())
            .or_else(|| {
                std::iter::once(PathBuf::from("/Applications"))
                    .chain(
                        crate::explorer::filesystem::user_home_dir()
                            .map(|p| p.join("Applications")),
                    )
                    .map(|dir| dir.join(format!("{name}.app")))
                    .find(|p| p.is_dir())
            });
        #[cfg(target_os = "linux")]
        let (path, flatpak) = if let Some(p) = executable(cmd) {
            (Some(p), None)
        } else {
            let id = if cmd == "mpv" {
                "io.mpv.Mpv"
            } else {
                "org.videolan.VLC"
            };
            let installed = std::iter::once(PathBuf::from("/var/lib/flatpak/app"))
                .chain(
                    crate::explorer::filesystem::user_home_dir()
                        .map(|p| p.join(".local/share/flatpak/app")),
                )
                .any(|base| base.join(id).is_dir());
            (installed.then(|| executable("flatpak")).flatten(), Some(id))
        };
        if let Some(path) = path {
            result.push(Player {
                name,
                path,
                #[cfg(target_os = "linux")]
                flatpak,
            });
        }
    }
    let preferred = prefer_default(&mut result, &default);
    (preferred, result)
}

fn prefer_default(result: &mut [Player], default: &str) -> bool {
    let preferred = result.iter().position(|player| {
        default
            .trim_end_matches(".desktop")
            .rsplit('.')
            .next()
            .is_some_and(|id| id.eq_ignore_ascii_case(player.name))
    });
    if let Some(i) = preferred {
        result.swap(0, i)
    }
    preferred.is_some()
}

#[cfg(test)]
#[test]
fn player_selection_prefers_only_a_compatible_default() {
    let player = |name| Player {
        name,
        path: PathBuf::new(),
        #[cfg(target_os = "linux")]
        flatpak: None,
    };
    let mut players = [player("mpv"), player("VLC")];
    assert!(!prefer_default(&mut [], "vlc"));
    assert!(!prefer_default(&mut players, "unrelated.desktop"));
    assert!(prefer_default(&mut players, "org.videolan.vlc.desktop"));
    assert_eq!(players[0].name, "VLC");
    assert!(prefer_default(&mut players, "mpv"));
    assert_eq!(players[0].name, "mpv");
}

async fn prepare(paths: Vec<PathBuf>) -> Result<(bool, Vec<Player>, Vec<String>), String> {
    let mut urls = Vec::new();
    let mut first = None;
    let mut streamable = true;
    let client = protocol::client()?;
    let mut devices = std::collections::HashMap::new();
    for path in paths {
        let location = Bookmark::from_path(&path).ok_or("Unknown media location.")?;
        if !devices.contains_key(&location.server.id) {
            devices.insert(location.server.id.clone(), location.connect(&client).await?);
        }
        let item = devices[&location.server.id]
            .item(&client, &location)
            .await?;
        let url = item
            .url
            .as_ref()
            .ok_or("No supported stream is available.")?;
        streamable &= matches!(
            item.mime.split('/').next(),
            Some("audio" | "video" | "image")
        ) || mime_guess::from_path(&item.target.name)
            .first()
            .is_some_and(|mime| matches!(mime.type_().as_str(), "audio" | "video" | "image"));
        urls.push(url.to_string());
        if first.is_none() {
            first = Some(item)
        }
    }
    let first = first.ok_or("No media selected.")?;
    if !streamable {
        return Ok((false, Vec::new(), urls));
    }
    let (preferred, choices) = runtime()
        .spawn_blocking(move || players(&first))
        .await
        .map_err(|e| e.to_string())?;
    Ok((preferred, choices, urls))
}

impl ExplorerView {
    pub(in crate::explorer) fn open_media_files(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = runtime().spawn(prepare(paths.clone()));
        let revision = self.clipboard_target_revision;
        self.open_with_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = query.await.map_err(|e| e.to_string()).and_then(|r| r);
            let current = this.update_in(cx, |view, _, cx| {
                // The player can outlive the tab. Allow further opens once the URL is ready.
                if let Some(task) = view.open_with_task.take() {
                    task.detach();
                }
                cx.notify();
                view.clipboard_target_revision == revision
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            let (mut auto, mut choices, urls) = match result {
                Ok(selection) => selection,
                Err(error) => {
                    let _ = this.update_in(cx, |view, _, cx| {
                        view.set_error_notice(error);
                        cx.notify();
                    });
                    return;
                }
            };
            let mut message = if choices.is_empty() {
                "Streaming is unavailable. Download the selection to open it locally."
            } else {
                "Choose a player or download the selection."
            }.to_owned();
            loop {
                let selection = if auto {
                    auto = false;
                    0
                } else {
                    let mut buttons = choices.iter()
                        .map(|player| PromptButton::new(player.name))
                        .collect::<Vec<_>>();
                    buttons.push(PromptButton::new("Download…"));
                    buttons.push(PromptButton::cancel("Cancel"));
                    let Ok(answer) = this.update_in(cx, |_, window, cx| {
                        window.prompt(PromptLevel::Info, "Open media", Some(&message), &buttons, cx)
                    }) else { return };
                    let Ok(choice) = answer.await else { return };
                    choice
                };
                if selection == choices.len() {
                    let Ok(prompt) = this.update_in(cx, |_, _, cx| {
                        cx.prompt_for_paths(gpui::PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some("Choose download folder".into()),
                        })
                    }) else { return };
                    if let Ok(Ok(Some(dirs))) = prompt.await
                        && let Some(dir) = dirs.into_iter().next()
                    {
                        let _ = this.update_in(cx, |view, _, cx| {
                            view.start_media_copy(paths, dir, cx)
                        });
                    }
                    return;
                }
                if selection > choices.len() {
                    return;
                }
                let player = choices.remove(selection);
                let name = player.name;
                let args = urls.clone();
                let launch = runtime().spawn_blocking(move || {
                    player.launch(&args)?.wait().map_err(|e| e.to_string())
                });
                if matches!(launch.await, Ok(Ok(status)) if status.success()) {
                    return;
                }
                message = format!("{name} could not open this stream. Try another player or download the selection.");
            }
        }));
    }
}
