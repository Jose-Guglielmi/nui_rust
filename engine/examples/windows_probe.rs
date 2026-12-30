//! Prueba de arranque de Windows para tools/test-windows.ps1.
#[cfg(windows)]
fn main() -> Result<(), engine::EngineError> {
    println!(
        "storage_dir = {:?}",
        engine::storage_dir("com.example.nuiprobe")
    );
    let mut first = true;
    let start = std::time::Instant::now();
    let config = engine::EngineConfig {
        title: "NUI Windows probe".into(),
        on_resume: Some(Box::new(move || {
            println!("on_resume {:?}", start.elapsed())
        })),
        on_frame: Some(Box::new(move |_, _| {
            if first {
                println!("on_frame {:?}", start.elapsed());
                first = false;
            }
            false
        })),
        ..Default::default()
    };
    let mut previous = None;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let options = engine::RuntimeOptions::default()
        .with_window(|window| {
            let handle = window.window_handle().expect("ventana nativa").as_raw();
            assert!(matches!(handle, RawWindowHandle::Win32(_)));
            println!("HWND OK");
        })
        .with_observer(Box::new(move |report| {
            if previous != Some(report.presented) {
                println!("presented={} {:?}", report.presented, start.elapsed());
                previous = Some(report.presented);
            }
        }));
    engine::run_with_options(config, options)
}

#[cfg(not(windows))]
fn main() {}
