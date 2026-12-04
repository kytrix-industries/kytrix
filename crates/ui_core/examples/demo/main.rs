pub mod scene;

use scene::Scene;
use ui_core::app::{App, Application};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "perf-probe")]
    let process_started = std::time::Instant::now();
    #[cfg(feature = "perf-probe")]
    let baseline = scene::perf_baseline::options_from_args();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let mut app = App::new(runtime.handle().clone());
    #[cfg(feature = "perf-probe")]
    if let Some(options) = baseline {
        return scene::perf_baseline::run(app, options, process_started);
    }
    let scene = Scene::open(&mut app);
    Scene::install(&mut app, scene);
    Application::new().run(app)?;
    Ok(())
}
