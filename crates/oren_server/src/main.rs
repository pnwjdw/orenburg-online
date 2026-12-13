//! Локальная симуляция без окна и графического устройства.

use oren_net::{ClientEndpoint, create_loopback};
use oren_sim::{FixedStepPacer, Simulation, SimulationData};
use std::{
    error::Error,
    fs,
    path::Path,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type ServerResult<T = ()> = Result<T, Box<dyn Error>>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Ошибка сервера: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> ServerResult {
    let paths = oren_persist::RuntimePaths::initialize()?;
    let log = oren_persist::RunLog::start(&paths.userdata(), "server", env!("CARGO_PKG_VERSION"))?;
    log.install_panic_hook();
    log.install_tracing()?;
    let result = run_server(&paths);
    if let Err(error) = &result {
        log.record("ERROR", &error.to_string())?;
    }
    log.record(
        "INFO",
        if result.is_ok() {
            "Сервер завершён штатно"
        } else {
            "Сервер завершён с ошибкой"
        },
    )?;
    log.sync()?;
    fs::write(
        paths.userdata().join("reports/log-server.json"),
        serde_json::to_vec_pretty(
            &serde_json::json!({"version":1,"application":"server","game_version":env!("CARGO_PKG_VERSION"),"success":result.is_ok(),"directory":log.directory()?.to_string_lossy()}),
        )?,
    )?;
    result
}

fn run_server(paths: &oren_persist::RuntimePaths) -> ServerResult {
    fs::create_dir_all(paths.userdata().join("reports"))?;
    fs::write(
        paths.userdata().join("reports/runtime-server.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "version":1,"root":paths.root().to_string_lossy(),"origin":paths.origin(),"diagnostics":paths.diagnostics(),
        }))?,
    )?;
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    match arguments.as_slice() {
        [flag, count] if flag == "--ticks" => {
            let count: u64 = count.parse()?;
            if !(1..=1_000_000).contains(&count) {
                return Err("Число шагов должно быть от 1 до 1000000".into());
            }
            let (mut simulation, _client) = new_world()?;
            for _ in 0..count {
                simulation.step()?;
            }
            println!(
                "Выполнено шагов: {}, игровой час: {:.4}",
                simulation.tick(),
                simulation.snapshot()?.time_hour
            );
        }
        [] => run_realtime()?,
        _ => return Err("Параметры сервера: --ticks N".into()),
    }
    Ok(())
}

fn new_world() -> ServerResult<(Simulation, ClientEndpoint)> {
    let mut pair = create_loopback(64)?;
    let simulation = Simulation::new(
        pair.take_server()?,
        SimulationData::from_directory(Path::new("data"))?,
    )?;
    Ok((simulation, pair.take_client()?))
}

fn run_realtime() -> ServerResult {
    let running = Arc::new(AtomicBool::new(true));
    let signal = Arc::clone(&running);
    ctrlc::set_handler(move || signal.store(false, Ordering::Relaxed))?;
    let (mut simulation, _client) = new_world()?;
    let looks = Path::new("userdata/server");
    simulation.restore_looks(oren_sim::looks::load(looks));
    simulation.enable_world_saves(looks.to_path_buf());
    let mut pacer = FixedStepPacer::new();
    println!("Сервер без графики: 60 Гц, остановка Ctrl+C.");
    while running.load(Ordering::Relaxed) && !simulation.is_closed() {
        simulation.step()?;
        if let Some(changed) = simulation.take_changed_looks()
            && let Err(error) = oren_sim::looks::save(looks, &changed)
        {
            eprintln!("Внешность не сохранена: {error}");
        }
        pacer.wait_after_step()?;
    }
    match simulation.save_world() {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("Мир не сохранён при выходе: {error}"),
    }
    simulation.close();
    println!("Сервер остановлен на шаге {}.", simulation.tick());
    Ok(())
}
