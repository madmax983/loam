//! Owns child processes and their independent storage volumes.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use floor::Mode;
use serde::Serialize;
use tokio::process::{Child, Command};

const TEMPLATE: &str = include_str!("../../../../host.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Process {
    Stopped,
    Running,
    Frozen,
}

pub(super) struct Hosts {
    volumes: [Host; 3],
    exe: PathBuf,
    lab: PathBuf,
    mode: Mode,
    ship_every: u64,
}

struct Host {
    name: &'static str,
    port: u16,
    child: Option<Child>,
    frozen: bool,
}

impl Host {
    fn process(&mut self) -> Process {
        if self
            .child
            .as_mut()
            .and_then(|child| child.try_wait().ok())
            .flatten()
            .is_some()
        {
            self.child = None;
            self.frozen = false;
        }
        match (&self.child, self.frozen) {
            (None, _) => Process::Stopped,
            (Some(_), true) => Process::Frozen,
            (Some(_), false) => Process::Running,
        }
    }

    async fn signal(&self, signal: &str) -> Result<()> {
        let pid = self
            .child
            .as_ref()
            .and_then(Child::id)
            .context("host is stopped")?;
        let ok = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .await?
            .success();
        ensure!(ok, "{} failed to receive {signal}", self.name);
        Ok(())
    }

    async fn stop(&mut self, clean: bool) -> Result<()> {
        if self.process() == Process::Stopped {
            return Ok(());
        }
        if self.frozen && clean {
            self.signal("-CONT").await?;
            self.frozen = false;
        }
        let child = self.child.as_mut().context("host is stopped")?;
        if clean {
            if let Some(pid) = child.id() {
                let status = Command::new("kill")
                    .args(["-TERM", &pid.to_string()])
                    .status()
                    .await?;
                ensure!(status.success(), "could not stop {}", self.name);
            }
        } else {
            child.start_kill()?;
        }
        let exit = tokio::time::timeout(Duration::from_secs(32), child.wait()).await;
        let status = if let Ok(status) = exit {
            status?
        } else {
            child.kill().await?;
            self.child = None;
            self.frozen = false;
            bail!("{} exceeded its shutdown budget", self.name);
        };
        self.child = None;
        self.frozen = false;
        ensure!(
            !clean || status.success(),
            "{} clean stop exited with {status}",
            self.name
        );
        Ok(())
    }
}

impl Hosts {
    pub(super) fn new(lab: PathBuf, base_port: u16, mode: Mode, ship_every: u64) -> Result<Self> {
        ensure!(
            base_port <= u16::MAX - 2 && base_port > 0,
            "LOAM_HOST_BASE_PORT must leave room for three ports"
        );
        let volumes = [
            ("host-a", base_port),
            ("host-b", base_port + 1),
            ("host-c", base_port + 2),
        ]
        .map(|(name, port)| Host {
            name,
            port,
            child: None,
            frozen: false,
        });
        Ok(Self {
            volumes,
            exe: std::env::current_exe()?,
            lab,
            mode,
            ship_every,
        })
    }

    pub(super) fn url(&self, index: usize) -> String {
        format!("http://127.0.0.1:{}", self.volumes[index].port)
    }

    pub(super) const fn name(&self, index: usize) -> &'static str {
        self.volumes[index].name
    }

    pub(super) fn process(&mut self, index: usize) -> Process {
        self.volumes[index].process()
    }

    pub(super) async fn start(&mut self, index: usize) -> Result<()> {
        let host = &mut self.volumes[index];
        ensure!(
            host.process() == Process::Stopped,
            "{} is already running",
            host.name
        );
        let dir = self.lab.join(host.name);
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::create_dir_all(self.lab.join("shared").join("replica")).await?;
        let span = if index == 1 { "8192-16383" } else { "0-8191" };
        let text = TEMPLATE
            .replace("{{port}}", &host.port.to_string())
            .replace("{{mode}}", self.mode.as_str())
            .replace("{{ship_every}}", &self.ship_every.to_string())
            .replace("{{slots}}", span)
            .replace("{{owner}}", host.name);
        tokio::fs::write(dir.join("autumn.toml"), text).await?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("host.log"))?;
        host.child = Some(
            Command::new(&self.exe)
                .arg("host")
                .current_dir(dir)
                .env("AUTUMN_PROFILE", "dev")
                .env_remove("AUTUMN_SERVER__PORT")
                .env_remove("AUTUMN_SERVER__HOST")
                .env_remove("AUTUMN_DATABASE__URL")
                .env_remove("AUTUMN_ROCKSDB_FLEET__ROOT")
                .env_remove("AUTUMN_ROCKSDB_FLEET__OWNERSHIP__OWNER")
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .kill_on_drop(true)
                .spawn()?,
        );
        Ok(())
    }

    pub(super) async fn freeze(&mut self, index: usize) -> Result<()> {
        let host = &mut self.volumes[index];
        ensure!(
            host.process() == Process::Running,
            "{} is not running",
            host.name
        );
        host.signal("-STOP").await?;
        host.frozen = true;
        Ok(())
    }

    pub(super) async fn thaw(&mut self, index: usize) -> Result<()> {
        let host = &mut self.volumes[index];
        ensure!(
            host.process() == Process::Frozen,
            "{} is not frozen",
            host.name
        );
        host.signal("-CONT").await?;
        host.frozen = false;
        Ok(())
    }

    pub(super) async fn stop(&mut self, index: usize, clean: bool) -> Result<()> {
        self.volumes[index].stop(clean).await
    }

    pub(super) async fn stop_all(&mut self) -> Result<()> {
        let [primary, secondary, standby] = &mut self.volumes;
        let (primary, secondary, standby) =
            tokio::join!(primary.stop(true), secondary.stop(true), standby.stop(true));
        primary.and(secondary).and(standby)
    }

    pub(super) async fn archive(&self, index: usize, suffix: u64) -> Result<()> {
        let dir = self.lab.join(self.volumes[index].name);
        let active = dir.join("plots");
        if tokio::fs::try_exists(&active).await? {
            tokio::fs::rename(active, dir.join(format!("before-epoch-{suffix}"))).await?;
        }
        Ok(())
    }

    pub(super) fn replica(&self) -> PathBuf {
        self.lab
            .join(Path::new("shared/replica"))
            .join(crate::wire::REPLICA_ROOT)
    }
}
