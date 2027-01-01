mod app;
mod ask;
mod caption;
mod curves;
mod dashboard;
mod desktop;
mod dictation;
mod engine;
mod formatting;
mod hotkey;
mod learning;
mod onnx;
mod review;
mod server;
mod shortcuts;
mod snippets;
mod text;
mod usage;
mod vad;
mod worker;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        #[cfg(debug_assertions)]
        Some("--demo") => {
            demo();
            Ok(())
        }
        Some("--onnx-server") => server::serve(),
        Some("--stats") => usage::report(),
        Some("--plugin") => {
            usage::start();
            let result = worker::run(false);
            let _ = usage::request(usage::Change::Read);
            result
        }
        Some("--worker") => worker::run(true),
        Some("--listen") => app::run(true),
        None | Some("--tray") => app::run(false),
        _ => anyhow::bail!("invalid mode"),
    }
}
#[cfg(debug_assertions)]
fn demo() {
    gpui_platform::application().run(|cx| {
        cx.set_quit_mode(gpui::QuitMode::Explicit);
        let task = caption::Caption::open(cx, true);
        cx.spawn(async move |cx| {
            let h = task.await.unwrap();
            use caption::Stage::*;
            let previews = [
                (Listen, "", 6),
                (Listen, "다음 주", 6),
                (Listen, "다음 주 월요일", 7),
                (Listen, "다음 주 화요일 오후", 7),
                (Listen, "다음 주 화요일 오후 세 시에", 7),
                (Listen, "다음 주 화요일 오후 세 시에 디자인 리뷰를", 7),
                (Listen, "다음 주 화요일 오후 세 시에 디자인 리뷰를 잡고 팀원들에게", 7),
                (Listen, "다음 주 화요일 오후 세 시에 디자인 리뷰를 잡고 팀원들에게 자료를 미리 보내 줘.", 7),
                (Process, "", 4),
                (Done, "다음 주 화요일 오후 세 시에 디자인 리뷰를 잡고 팀원들에게 자료를 미리 보내 줘.", 14),
                (Listen, "", 6),
            ];
            for (stage, message, ticks) in previews {
                h.update(cx, |v, _, cx| {
                    v.set(stage, (stage != Process).then_some(message), cx)
                }).unwrap();
                for i in 0..ticks {
                    async_io::Timer::after(std::time::Duration::from_millis(90)).await;
                    let rms = if message.is_empty() { 0. } else { [0.02, 0.06, 0.11, 0.05, 0.015][i % 5] };
                    h.update(cx, |v, _, cx| v.meter(rms, cx)).unwrap();
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
