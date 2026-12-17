mod apps;
mod arrangement;
mod handlers;
mod hud;
mod input;
mod ipc;
mod keys;
mod layout;
mod lifecycle;
mod state;
mod text;

use std::time::Duration;

use smithay::backend::renderer::damage::OutputDamageTracker;

use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::winit::{self, WinitEvent};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::EventLoop;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{Rectangle, Transform};
use tracing::info;

use crate::state::{CalloopData, NirmState};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        Some("msg") => {
            args.next();
            return ipc::message(args.collect());
        }
        Some("-h" | "--help") => {
            println!("nirm [--split] [COMMAND [ARGS...]]\nnirm msg windows | status | focus <id>");
            return Ok(());
        }
        _ => {}
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "nirm=info,smithay=warn".into()),
        )
        .init();

    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;
    let display: Display<NirmState> = Display::new()?;
    let display_handle = display.handle();

    let mut state = NirmState::new(&mut event_loop, display);
    state.apps = apps::catalog()?;
    let mut data = CalloopData {
        state,
        ipc: Default::default(),
        display_handle,
    };

    let (mut backend, winit_evt_loop) = winit::init::<GlesRenderer>()?;

    backend.window().set_title(&format!(
        "NIRM · {}",
        data.state.socket_name.to_string_lossy()
    ));

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };

    let output = Output::new(
        "nirm-nested".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "NIRM".into(),
            model: "Nested".into(),
        },
    );
    let _global = output.create_global::<NirmState>(&data.display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    data.state.space.map_output(&output, (0, 0));

    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    let socket_name = data.state.socket_name.clone();
    info!(
        "NIRM compositor listening on WAYLAND_DISPLAY={}",
        socket_name.to_string_lossy()
    );

    let ipc_path = ipc::listen(&mut event_loop, &socket_name.to_string_lossy())?;
    info!("NIRM_SOCKET={}", ipc_path.display());

    let split = args.next_if(|s| s == "--split").is_some();
    let mut command = if let Some(program) = args.next() {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args);
        cmd
    } else {
        let mut cmd = std::process::Command::new("ghostty");
        cmd.arg("--gtk-single-instance=false");
        cmd
    };
    command
        .env("WAYLAND_DISPLAY", &socket_name)
        .env("GSK_RENDERER", "cairo")
        .env("NIRM_SOCKET", &ipc_path)
        .env_remove("DISPLAY");
    for _ in 0..if split { 2 } else { 1 } {
        info!("Spawning client: {:?}", command.get_program());
        data.state.lifecycle.track(command.spawn()?);
    }

    let start_time = std::time::Instant::now();
    let loop_signal = event_loop.get_signal();
    let interval = Duration::from_millis(100);
    event_loop
        .handle()
        .insert_source(Timer::from_duration(interval), move |_, _, data| {
            let windows_open = data.state.space.elements().len() != 0;
            if data
                .state
                .lifecycle
                .tick(std::time::Instant::now(), windows_open)
            {
                loop_signal.stop();
                return TimeoutAction::Drop;
            }
            TimeoutAction::ToDuration(interval)
        })?;

    event_loop
        .handle()
        .insert_source(winit_evt_loop, move |event, _, data| match event {
            WinitEvent::Resized { size, .. } => {
                data.state.human_input += 1;
                output.change_current_state(
                    Some(Mode {
                        size,
                        refresh: 60_000,
                    }),
                    None,
                    None,
                    None,
                );
                if let Some(hud) = data.state.hud.as_mut() {
                    hud.resize(size.w);
                }
                data.state.relayout();
            }
            WinitEvent::Focus(focused) => {
                if data.state.host_focused != focused {
                    data.state.human_input += 1;
                    data.state.host_focused = focused;
                    if !focused && !data.state.hud.as_ref().is_some_and(hud::Hud::persistent) {
                        data.state.hud = None;
                    }
                    data.state.revision += 1;
                }
            }
            WinitEvent::Input(event) => {
                data.state.process_input_event(event);
            }
            WinitEvent::Redraw => {
                let size = backend.window_size();
                let damage = Rectangle::from_size(size);

                {
                    let (renderer, mut framebuffer) = backend.bind().unwrap();
                    if data.state.hud.as_ref().is_some_and(hud::Hud::expired) {
                        data.state.hud = None;
                    }
                    let overlay = data
                        .state
                        .hud
                        .as_ref()
                        .filter(|_| data.state.host_focused)
                        .and_then(|hud| hud.element(renderer, size.w, size.h));
                    let capture = data.ipc.capturing();
                    // Mapping GL pixels detaches the EGL surface. Always render
                    // the display pass afterwards, even if there is no overlay.
                    for pass in 0..=usize::from(capture) {
                        let reading = capture && pass == 0;
                        let elements = if reading { &[][..] } else { overlay.as_slice() };
                        smithay::desktop::space::render_output(
                            &output,
                            renderer,
                            &mut framebuffer,
                            1.0,
                            0,
                            [&data.state.space],
                            elements,
                            &mut damage_tracker,
                            [0.08, 0.09, 0.12, 1.0],
                        )
                        .unwrap();
                        if reading {
                            data.ipc
                                .frame(&data.state, renderer, &framebuffer, size.w, size.h);
                        }
                    }
                }
                backend.submit(Some(&[damage])).unwrap();

                data.state.space.elements().for_each(|window| {
                    window.send_frame(
                        &output,
                        start_time.elapsed(),
                        Some(Duration::ZERO),
                        |_, _| Some(output.clone()),
                    );
                });

                data.state.space.refresh();
                data.state.popups.cleanup();
                let _ = data.display_handle.flush_clients();

                backend.window().request_redraw();
            }
            WinitEvent::CloseRequested => {
                data.state.request_shutdown();
            }
        })?;

    event_loop.run(None, &mut data, |data| {
        data.ipc.dispatch(&mut data.state);
        data.state.space.refresh();
        data.state.popups.cleanup();
        let _ = data.display_handle.flush_clients();
    })?;

    Ok(())
}
