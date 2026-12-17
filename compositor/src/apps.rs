//! Resolve a name in the launcher's catalog. IPC never accepts an executable or argv.
use std::{collections::BTreeMap, env, path::PathBuf, process::Command};

use crate::state::NirmState;

pub type Catalog = BTreeMap<String, Vec<String>>;

pub fn catalog() -> Result<Catalog, Box<dyn std::error::Error>> {
    let mut apps: Catalog = if let Some(config) = env::var_os("NIRM_APPS") {
        serde_json::from_str(&config.to_string_lossy())?
    } else {
        Catalog::new()
    };
    for (name, argv) in [
        ("ghostty", vec!["ghostty", "--gtk-single-instance=false"]),
        (
            "editor",
            vec!["ghostty", "--gtk-single-instance=false", "-e", "nano"],
        ),
        ("firefox", vec!["firefox", "--no-remote", "--new-instance"]),
    ] {
        apps.entry(name.into())
            .or_insert_with(|| argv.into_iter().map(String::from).collect());
    }
    apps.insert(
        "history".into(),
        vec![
            "/usr/bin/python".into(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../agent_history.py").into(),
        ],
    );
    if apps
        .iter()
        .any(|(key, args)| key.is_empty() || args.first().is_none_or(String::is_empty))
    {
        return Err("NIRM_APPS requires non-empty names and argument arrays".into());
    }
    Ok(apps)
}

impl NirmState {
    pub fn open_history(&mut self) {
        self.hud = None;
        let history = self.ordered_windows().into_iter().find(|w| {
            w.toplevel().is_some_and(|top| {
                use smithay::wayland::{
                    compositor::with_states, shell::xdg::XdgToplevelSurfaceData,
                };
                with_states(top.wl_surface(), |s| {
                    s.data_map.get::<XdgToplevelSurfaceData>().is_some_and(|a| {
                        a.lock()
                            .is_ok_and(|a| a.app_id.as_deref() == Some("dev.nirm.History"))
                    })
                })
            })
        });
        if let Some(window) = history {
            self.focus_window(Some(&window), smithay::utils::SERIAL_COUNTER.next_serial());
        } else if self.launch("history").is_err() {
            self.hud =
                crate::hud::Hud::new(crate::hud::Stage::Stop, "기록 창을 열 수 없습니다", "", 480);
        }
    }
    pub fn launch(&mut self, app: &str) -> Result<u32, &'static str> {
        let args = self.apps.get(app).ok_or("Unknown app")?;
        let executable = if args[0] == "firefox"
            && !std::path::Path::new("/usr/bin/firefox").exists()
            && std::path::Path::new("/usr/bin/firefox-developer-edition").exists()
        {
            "/usr/bin/firefox-developer-edition"
        } else {
            &args[0]
        };
        let mut cmd = Command::new(executable);
        cmd.args(&args[1..]);
        let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("No runtime directory")?);
        if app == "firefox" && args[0] == "firefox" {
            let profile = runtime.join(format!(
                "nirm-{}-firefox",
                self.socket_name.to_string_lossy()
            ));
            std::fs::create_dir_all(&profile)
                .map_err(|_| "Cannot create nested Firefox profile")?;
            cmd.arg("--profile")
                .arg(profile)
                .args(["--private-window", "about:blank"]);
        }
        cmd.env("WAYLAND_DISPLAY", &self.socket_name)
            .env(
                "NIRM_SOCKET",
                runtime.join(format!("nirm-{}.sock", self.socket_name.to_string_lossy())),
            )
            .env_remove("DISPLAY")
            .env_remove("XDG_ACTIVATION_TOKEN")
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("QT_QPA_PLATFORM", "wayland")
            .env("MOZ_ENABLE_WAYLAND", "1");
        let child = cmd.spawn().map_err(|_| "Cannot start app")?;
        let id = child.id();
        self.lifecycle.track(child);
        self.revision += 1;
        Ok(id)
    }
}
