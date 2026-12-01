//! Exercises the shipped binary against independently owned volumes.
#![allow(
    clippy::unwrap_used,
    reason = "integration assertions fail at the call site"
)]

use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use floor::{Leaf, LeafId, Mode, Plot};
use reqwest::Client;
use serde_json::{Value, json};

struct Host {
    child: Child,
    url: String,
}

impl Host {
    async fn start(lab: &Path, owner: &str, mode: Mode) -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = lab.join(owner);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(lab.join("shared")).unwrap();
        let config = include_str!("../../../host.toml")
            .replace("{{port}}", &port.to_string())
            .replace("{{mode}}", mode.as_str())
            .replace("{{ship_every}}", "30")
            .replace("{{owner}}", owner)
            .replace(
                "{{slots}}",
                if owner == "host-b" {
                    "8192-16383"
                } else {
                    "0-8191"
                },
            );
        fs::write(dir.join("autumn.toml"), config).unwrap();
        let log = fs::File::create(dir.join("test.log")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_loam"))
            .arg("host")
            .env("AUTUMN_PROFILE", "dev")
            .env_remove("AUTUMN_SERVER__PORT")
            .current_dir(&dir)
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        let mut host = Self {
            child,
            url: format!("http://127.0.0.1:{port}"),
        };
        let client = Client::new();
        for _ in 0..120 {
            if client
                .get(format!("{}/status", host.url))
                .header("x-tenant-id", "plot-0-0")
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                return host;
            }
            if host.child.try_wait().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "{owner} failed to start:\n{}",
            fs::read_to_string(dir.join("test.log")).unwrap()
        );
    }

    fn signal(&self, signal: &str) {
        assert!(
            Command::new("kill")
                .args([signal, &self.child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
    }

    fn get(&self, client: &Client, route: &str, tenant: &str) -> reqwest::RequestBuilder {
        client
            .get(format!("{}{route}", self.url))
            .header("x-tenant-id", tenant)
    }

    fn post(&self, client: &Client, route: &str, tenant: &str) -> reqwest::RequestBuilder {
        client
            .post(format!("{}{route}", self.url))
            .header("x-tenant-id", tenant)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn insert(host: &Host, client: &Client, tenant: &str, id: u64) {
    let response = host
        .post(client, "/plot", tenant)
        .json(&json!({
            "puts": [Leaf::new(LeafId(id), id)], "deletes": []
        }))
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
}

async fn page(host: &Host, client: &Client, tenant: &str) -> reqwest::Response {
    host.get(client, "/plot", tenant).send().await.unwrap()
}

async fn ids(response: reqwest::Response) -> Vec<u64> {
    let json: Value = response.error_for_status().unwrap().json().await.unwrap();
    json["leaves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_u64().unwrap())
        .collect()
}

#[tokio::test]
async fn clean_stop_and_killed_host_obey_generations_and_ownership() {
    let lab = tempfile::tempdir().unwrap();
    let client = Client::new();
    let mut a = Host::start(lab.path(), "host-a", Mode::Tenant).await;
    let b = Host::start(lab.path(), "host-b", Mode::Tenant).await;
    let first = Plot::all().find(|plot| plot.tenant_slot() < 8192).unwrap();
    let tenant = first.name();
    let destination = Plot::all()
        .find(|plot| plot.tenant_slot() >= 8192)
        .unwrap()
        .name();

    assert_eq!(page(&b, &client, &tenant).await.status().as_u16(), 421);
    insert(&a, &client, &tenant, 1).await;
    let initial: Value = a
        .post(&client, "/ship", &tenant)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(initial["generation"].is_string());
    insert(&a, &client, &tenant, 2).await;
    let second: Value = a
        .post(&client, "/ship", &tenant)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(second["reused"].as_u64().unwrap() > 0);
    insert(&a, &client, &tenant, 3).await;
    // The destination acknowledges a copy while the departing host still has an unshipped write.
    insert(&a, &client, &tenant, 4).await;
    insert(&b, &client, &destination, 4).await;
    a.signal("-KILL");
    a.child.wait().unwrap();
    let mut c = Host::start(lab.path(), "host-c", Mode::Tenant).await;
    let restored = loop {
        let response = page(&c, &client, &tenant).await;
        if response.status().is_success() {
            break response;
        }
        assert_eq!(response.status().as_u16(), 421);
        let marker = lab.path().join("host-c/test.log");
        assert!(
            fs::metadata(marker)
                .unwrap()
                .modified()
                .unwrap()
                .elapsed()
                .unwrap()
                .as_secs()
                < 16
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(ids(restored).await, [1, 2]);
    assert_eq!(ids(page(&b, &client, &destination).await).await, [4]);

    insert(&c, &client, &tenant, 5).await;
    c.signal("-TERM");
    assert!(c.child.wait().unwrap().success());
    // The original data directory is deliberately excluded from failback.
    fs::rename(
        lab.path().join("host-a/plots"),
        lab.path().join("host-a/old-plots"),
    )
    .unwrap();
    let a = Host::start(lab.path(), "host-a", Mode::Tenant).await;
    assert_eq!(ids(page(&a, &client, &tenant).await).await, [1, 2, 5]);
}

#[tokio::test]
async fn slot_scan_and_clear_isolate_tenants_in_the_same_database() {
    let lab = tempfile::tempdir().unwrap();
    let client = Client::new();
    let a = Host::start(lab.path(), "host-a", Mode::Slot).await;
    let mut plots = Plot::all().filter(|plot| plot.meadow_slot() == 0);
    let first = plots.next().unwrap().slot_tenant();
    let second = plots.next().unwrap().slot_tenant();
    insert(&a, &client, &first, 8).await;
    insert(&a, &client, &second, 9).await;
    let status: Value = a
        .get(&client, "/status", &first)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["open"], 1);
    assert_eq!(ids(page(&a, &client, &first).await).await, [8]);
    assert_eq!(ids(page(&a, &client, &second).await).await, [9]);
    let soil = a.get(&client, "/soil", &first).send().await.unwrap();
    assert_eq!(soil.status().as_u16(), 400);
    assert!(
        a.post(&client, "/clear", &first)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(ids(page(&a, &client, &first).await).await.is_empty());
    assert_eq!(ids(page(&a, &client, &second).await).await, [9]);
}

async fn disk(host: &Host, client: &Client, tenant: &str) -> u64 {
    let soil: Value = host
        .get(client, "/soil", tenant)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    soil["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["family"] == "litter")
        .map(|file| file["bytes"].as_u64().unwrap())
        .sum()
}

#[tokio::test]
async fn deletes_remove_live_keys_before_compaction_reclaims_their_sst_bytes() {
    let lab = tempfile::tempdir().unwrap();
    let client = Client::new();
    let host = Host::start(lab.path(), "host-a", Mode::Tenant).await;
    let tenant = Plot::all().find(|p| p.tenant_slot() < 8192).unwrap().name();
    let leaves = (1..=160)
        .map(|id| Leaf::new(LeafId(id), id))
        .collect::<Vec<_>>();
    let response = host
        .post(&client, "/plot", &tenant)
        .json(&json!({ "puts": leaves, "deletes": [] }))
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
    host.post(&client, "/ship", &tenant)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let before = disk(&host, &client, &tenant).await;
    assert!(before > 50_000, "expected pigmented leaves in live SSTs");
    let deletes: Vec<_> = leaves.into_iter().map(Leaf::key).collect();
    host.post(&client, "/plot", &tenant)
        .json(&json!({ "puts": [], "deletes": deletes }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(ids(page(&host, &client, &tenant).await).await.is_empty());
    assert_eq!(disk(&host, &client, &tenant).await, before);
    host.post(&client, "/compact", &tenant)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(disk(&host, &client, &tenant).await < before);
}
