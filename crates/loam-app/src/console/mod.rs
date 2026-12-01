//! Supervises the persistent experiment and serves the observer UI.

mod actions;
mod client;
mod frame;
mod hosts;
mod notebook;
mod recovery;
mod replica;
mod routes;
mod run;
mod views;
mod world;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use autumn_plugin_rocksdb::RocksDb;
use autumn_web::prelude::*;
use floor::{Mode, Plot};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use actions::Action;
use frame::Frame;
use hosts::Hosts;
use run::Run;
use world::{ACTIVE, RunId, now_ms};

struct Lab {
    commands: mpsc::Sender<Command>,
    frames: watch::Receiver<Arc<Frame>>,
    root: PathBuf,
}

enum Work {
    Action(Action),
    Inspect(Plot),
    Rake(Plot, Option<String>, usize),
}

struct Command {
    work: Work,
    response: oneshot::Sender<Result<Value>>,
}

impl Lab {
    async fn request(&self, work: Work) -> Result<Value> {
        let (response, receipt) = oneshot::channel();
        self.commands
            .send(Command { work, response })
            .await
            .context("the conductor is unavailable")?;
        receipt
            .await
            .context("the conductor stopped before replying")?
    }
}

pub(super) fn lab_root() -> PathBuf {
    std::env::var_os("LOAM_LAB_DIR").map_or_else(|| PathBuf::from("loam-lab"), PathBuf::from)
}

fn run_directory(root: &Path, id: RunId) -> PathBuf {
    root.join("runs").join(format!("{:016x}", id.id))
}

fn browser_app() -> autumn_web::app::AppBuilder {
    let app = autumn_web::app();
    #[cfg(all(feature = "embed-assets", not(debug_assertions)))]
    let app = {
        static STATIC: autumn_web::include_dir::Dir<'static> = autumn_web::embed_static!();
        app.embedded_static(&STATIC)
    };
    app
}

pub(super) async fn launch() {
    let root = lab_root();
    let task = Arc::new(tokio::sync::Mutex::new(None));
    let start_task = Arc::clone(&task);
    let stop_task = Arc::clone(&task);
    Box::pin(
        browser_app()
            .plugin(notebook::plugin(&root, false))
            .routes(routes![
                routes::index,
                routes::feed,
                routes::state,
                routes::action,
                routes::inspect,
                routes::rake,
                routes::audit,
                routes::timeline,
                routes::serves,
                routes::view,
                routes::choose_view,
                notebook::download,
            ])
            .on_startup(move |state| {
                let root = root.clone();
                let task = Arc::clone(&start_task);
                async move {
                    let (lab, worker) = boot(&state, root, state.shutdown_token())
                        .await
                        .map_err(routes::internal)?;
                    state.insert_extension(lab);
                    *task.lock().await = Some(worker);
                    Ok(())
                }
            })
            .on_shutdown(move || {
                let task = Arc::clone(&stop_task);
                async move {
                    if let Some(worker) = task.lock().await.take()
                        && let Err(error) = worker.await
                    {
                        tracing::error!(%error, "the conductor did not shut down cleanly");
                    }
                }
            })
            .run(),
    )
    .await;
}

async fn boot(
    state: &AppState,
    root: PathBuf,
    stopping: CancellationToken,
) -> Result<(Lab, tokio::task::JoinHandle<()>)> {
    let db = RocksDb::from_state(state).context("the notebook is unavailable")?;
    notebook::check_schema(&db).await?;
    let port =
        std::env::var("LOAM_HOST_BASE_PORT").map_or(Ok(3201), |value| value.parse::<u16>())?;
    let id = db
        .get_json::<RunId>(ACTIVE)
        .await?
        .unwrap_or_else(|| RunId {
            id: now_ms(),
            mode: Mode::Tenant,
            ship_every: 5,
        });
    let hosts = Hosts::new(run_directory(&root, id), port, id.mode, id.ship_every)?;
    let mut run = Run::open(db.clone(), hosts, id).await?;
    db.put_json(ACTIVE, &id).await?;
    let (commands, rx) = mpsc::channel(32);
    let (frames, updates) = watch::channel(Arc::new(run.frame()));
    let worker = tokio::spawn(conduct(run, root.clone(), port, rx, frames, stopping));
    Ok((
        Lab {
            commands,
            frames: updates,
            root,
        },
        worker,
    ))
}

async fn conduct(
    mut run: Run,
    root: PathBuf,
    port: u16,
    mut commands: mpsc::Receiver<Command>,
    frames: watch::Sender<Arc<Frame>>,
    stopping: CancellationToken,
) {
    let mut timer = tokio::time::interval(Duration::from_millis(300));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            () = stopping.cancelled() => break,
            Some(command) = commands.recv() => {
                let result = serve(&mut run, &root, port, command.work).await;
                frames.send_replace(Arc::new(run.frame()));
                let _ = command.response.send(result);
                continue;
            }
            _ = timer.tick() => {
                if let Err(error) = run.cycle().await {
                    tracing::warn!(%error, "conductor cycle delayed");
                    run.latest_event = format!("Cycle delayed. {error}");
                }
            }
        }
        frames.send_replace(Arc::new(run.frame()));
    }
    if let Err(error) = run.hosts.stop_all().await {
        tracing::error!(%error, "a host did not stop cleanly");
    }
}

async fn serve(run: &mut Run, root: &Path, port: u16, work: Work) -> Result<Value> {
    match work {
        Work::Action(Action::Reset { mode, ship_every }) => {
            ensure!(
                (2..=30).contains(&ship_every),
                "generation cadence must be 2–30 seconds"
            );
            run.hosts.stop_all().await?;
            let id = RunId {
                id: now_ms().max(run.world.meta.run.id + 1),
                mode,
                ship_every,
            };
            let hosts = Hosts::new(run_directory(root, id), port, mode, ship_every)?;
            let replacement = Run::open(run.notebook.clone(), hosts, id).await?;
            run.notebook.put_json(ACTIVE, &id).await?;
            *run = replacement;
            Ok(json!({ "run": id }))
        }
        Work::Action(action) => run.act(action).await,
        Work::Inspect(plot) => run.plot_view(plot).await,
        Work::Rake(plot, after, limit) => {
            let host = run.host_for(plot);
            ensure!(
                run.ready(host) && !run.world.meta.recovering,
                "{plot} is restoring"
            );
            let result = run
                .wire
                .page(&run.hosts, host, plot, after.as_deref(), limit)
                .await?;
            Ok(serde_json::to_value(result)?)
        }
    }
}

pub(super) async fn naturalist() -> Result<()> {
    notebook::naturalist().await
}
