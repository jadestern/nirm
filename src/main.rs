mod app;
mod caption;
mod curves;
mod desktop;
mod dictation;
mod engine;
mod review;
mod text;
mod vad;
mod worker;

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        #[cfg(debug_assertions)]
        Some("--demo") => {
            demo();
            Ok(())
        }
        Some("--plugin") => worker::run(false),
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
        let task = caption::Caption::open(cx);
        cx.spawn(async move |cx| {
            let h = task.await.unwrap();
            async_io::Timer::after(std::time::Duration::from_millis(450)).await;
            h.update(cx, |v, _, cx| {
                v.set(
                    caption::Stage::Listen,
                    Some("회의는 월요일 아니, 화요일로 잡아 줘."),
                    cx,
                )
            })
            .unwrap();
            for i in 0..18 {
                async_io::Timer::after(std::time::Duration::from_millis(90)).await;
                h.update(cx, |v, _, cx| v.meter((i % 4) as f32 * 0.04, cx))
                    .unwrap();
            }
            h.update(cx, |v, _, cx| {
                v.set(caption::Stage::Done, Some("회의는 화요일로 잡아 줘."), cx)
            })
            .unwrap();
            async_io::Timer::after(std::time::Duration::from_millis(900)).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
