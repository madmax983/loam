//! Routes the observer's loopback requests by floor coordinate.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use floor::{Leaf, Mode, Plot};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::wire::{Rake, Soil, TENANT_HEADER, Telemetry, Writes};

use super::hosts::Hosts;

pub(super) struct Wire {
    client: Client,
    routes: BTreeMap<Plot, Route>,
}

pub(super) struct Route {
    pub(super) group: usize,
    pub(super) tenant: String,
    pub(super) key: String,
}

impl Wire {
    pub(super) fn new(mode: Mode) -> Result<Self> {
        let routes = Plot::all()
            .map(|plot| {
                let tenant = match mode {
                    Mode::Tenant => plot.name(),
                    Mode::Slot => plot.slot_tenant(),
                };
                let slot = autumn_web::sharding::slot_for_key(tenant.as_str().into()).0;
                let key = match mode {
                    Mode::Tenant => format!("tenant:{tenant}"),
                    Mode::Slot => format!("slot:{slot:05}"),
                };
                (
                    plot,
                    Route {
                        group: usize::from(slot >= 8192),
                        tenant,
                        key,
                    },
                )
            })
            .collect();
        Ok(Self {
            routes,
            client: Client::builder().timeout(Duration::from_secs(3)).build()?,
        })
    }

    pub(super) fn route(&self, plot: Plot) -> &Route {
        &self.routes[&plot]
    }

    pub(super) fn request(
        &self,
        hosts: &Hosts,
        index: usize,
        plot: Plot,
        method: Method,
        path: &str,
    ) -> RequestBuilder {
        self.client
            .request(method, format!("{}{path}", hosts.url(index)))
            .header(TENANT_HEADER, &self.route(plot).tenant)
    }

    pub(super) async fn status(&self, hosts: &Hosts, index: usize) -> Result<Telemetry> {
        let response = self
            .client
            .get(format!("{}/status", hosts.url(index)))
            .header(TENANT_HEADER, "plot-0-0")
            .timeout(Duration::from_millis(400))
            .send()
            .await?;
        read_json(response).await
    }

    pub(super) async fn write(
        &self,
        hosts: &Hosts,
        index: usize,
        plot: Plot,
        writes: &Writes,
    ) -> Result<Option<u64>> {
        let response = self
            .request(hosts, index, plot, Method::POST, "/plot")
            .json(writes)
            .send()
            .await?;
        Ok(read_json::<Value>(response).await?["epoch"].as_u64())
    }

    pub(super) async fn page(
        &self,
        hosts: &Hosts,
        index: usize,
        plot: Plot,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Rake> {
        let mut request = self
            .request(hosts, index, plot, Method::GET, "/plot")
            .query(&[("limit", limit)]);
        if let Some(after) = after {
            request = request.query(&[("after", after)]);
        }
        read_json(request.send().await?).await
    }

    pub(super) async fn all_leaves(
        &self,
        hosts: &Hosts,
        index: usize,
        plot: Plot,
    ) -> Result<(Vec<Leaf>, Option<u64>)> {
        let mut cursor = None;
        let mut leaves = Vec::new();
        let mut first = true;
        let mut epoch = None;
        loop {
            let page = self
                .page(hosts, index, plot, cursor.as_deref(), 128)
                .await?;
            if first {
                epoch = page.epoch;
                first = false;
            }
            ensure!(epoch == page.epoch, "epoch changed during a paged rake");
            leaves.extend(page.leaves);
            cursor = page.after;
            if cursor.is_none() {
                return Ok((leaves, epoch));
            }
        }
    }

    pub(super) async fn soil(&self, hosts: &Hosts, index: usize, plot: Plot) -> Result<Soil> {
        read_json(
            self.request(hosts, index, plot, Method::GET, "/soil")
                .send()
                .await?,
        )
        .await
    }
}

#[derive(Debug, thiserror::Error)]
#[error("host returned {status}: {body}")]
pub(super) struct HostResponse {
    pub(super) status: StatusCode,
    body: String,
}

pub(super) async fn checked(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().await.unwrap_or_default();
    Err(HostResponse {
        status,
        body: text.chars().take(320).collect(),
    }
    .into())
}

async fn read_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    checked(response)
        .await?
        .json()
        .await
        .context("invalid host response")
}
