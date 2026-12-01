"use strict";

const q = (selector) => document.querySelector(selector);
const csrf = q('meta[name="csrf-token"]').content;
const plots = new Map();
const count = new Intl.NumberFormat();
let current;
let selected = "plot-0-0";
let view = "leaves";
let busy = false;
let localNoteUntil = 0;
let soilLoading = false;
let draws = [];
let rakeCursor;
let timelineCursor;

function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function formatBytes(bytes) {
  if (bytes < 1024) return count.format(bytes) + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KiB";
  return (bytes / (1024 * 1024)).toFixed(1) + " MiB";
}

function date(ms) {
  return new Date(ms).toLocaleTimeString([], {hour: "2-digit", minute: "2-digit", second: "2-digit"});
}

function note(message) {
  localNoteUntil = Date.now() + 5500;
  q("#event").textContent = message;
}

async function request(path, body) {
  const options = body === undefined ? {} : {
    method: "POST",
    headers: {"content-type": "application/json", "x-csrf-token": csrf},
    body: JSON.stringify(body)
  };
  const response = await fetch(path, options);
  if (!response.ok) {
    const type = response.headers.get("content-type") || "";
    const problem = type.includes("json") ? await response.json() : null;
    throw new Error(problem?.detail || problem?.message || response.statusText || "Request failed");
  }
  return response.json();
}

async function command(action, extra = {}) {
  if (busy) return;
  busy = true;
  if (current) renderControls(current);
  try {
    const result = await request("/api/action", {action, ...extra});
    note(result.event || (action === "reset" ? "Started a new run" : "Action completed"));
    if (action === "clear") await rake(false);
    if (["compact", "clear", "reset"].includes(action)) await loadSoil();
  } catch (error) {
    note(error.message);
  } finally {
    busy = false;
    if (current) renderControls(current);
  }
}

function makeMap() {
  for (let col = 0; col < 12; col++) q(".col-labels").append(element("span", String(col).padStart(2, "0")));
  for (let row = 0; row < 8; row++) {
    q(".row-labels").append(element("span", String(row).padStart(2, "0")));
    for (let col = 0; col < 12; col++) {
      const plot = "plot-" + col + "-" + row;
      const button = element("button", "", "plot dormant");
      button.type = "button";
      button.setAttribute("aria-label", "Plot " + col + ", " + row);
      button.setAttribute("aria-pressed", String(plot === selected));
      button.addEventListener("click", () => selectPlot(plot));
      q("#plots").append(button);
      plots.set(plot, button);
    }
  }
}

function selectPlot(plot) {
  selected = plot;
  rakeCursor = undefined;
  q("#rake-results").hidden = true;
  q("#strata").replaceChildren(element("p", "Reading the selected plot…", "empty"));
  q("#generations").replaceChildren(element("p", "Reading the replica ledger…", "empty"));
  q("#soil-meters").replaceChildren();
  q("#soil-total").textContent = "";
  for (const [name, button] of plots) button.setAttribute("aria-pressed", String(plot === name));
  if (current) renderSelected(current);
  loadSoil();
}

function renderSelected(frame) {
  const plot = frame.plots.find((entry) => entry.plot === selected);
  if (!plot) return;
  const [, col, row] = selected.split("-");
  q("#detail-title").textContent = "Plot " + col.padStart(2, "0") + " / " + row.padStart(2, "0");
  q("#plot-host").textContent = plot.ready ? plot.host : plot.host + " · restoring";
  q("#cadence").textContent = "Every " + frame.run.ship_every + " s";
}

function changeView(value, save = true) {
  view = value;
  q("#show-leaves").setAttribute("aria-pressed", String(value === "leaves"));
  q("#show-owners").setAttribute("aria-pressed", String(value === "owners"));
  if (current) renderPlots(current);
  if (save) request("/api/notebook/view", {view}).catch((error) => note(error.message));
}

function renderPlots(frame) {
  const ownerColors = {"host-a": "#4f6238", "host-b": "#73513d", "host-c": "#3b6359"};
  for (const plot of frame.plots) {
    const tile = plots.get(plot.plot);
    const color = view === "owners" ? ownerColors[plot.host] :
      "hsl(" + (plot.leaves ? plot.mean_hue : 91) + " " + (plot.leaves ? 40 : 24) +
      "% " + Math.min(55, 20 + plot.leaves / 1.4) + "%)";
    tile.style.setProperty("--tile", color);
    tile.classList.toggle("gap", !plot.ready);
    tile.classList.toggle("dormant", plot.ready && !plot.open);
    tile.classList.toggle("lost", plot.lost > 0);
    const metric = view === "owners" ? plot.host.slice(-1).toUpperCase() : (plot.leaves || "");
    if (tile.textContent !== String(metric)) tile.textContent = metric;
    const label = plot.plot + " · " + plot.host + " · " + plot.leaves + " leaves" + (plot.lost ? " · " + plot.lost + " lost" : "");
    tile.title = label;
    tile.setAttribute("aria-label", label);
  }
}

function renderControls(frame) {
  const selectedPlot = frame.plots.find((plot) => plot.plot === selected);
  const slot = frame.run.mode === "slot";
  const a = frame.hosts[0];
  const c = frame.hosts[2];
  q("#fly").replaceChildren(document.createTextNode(frame.flying ? "Pause" : "Fly"), element("span", frame.flying ? "Ⅱ" : "▶"));
  q("#fly").disabled = busy;
  q("#gust").disabled = busy || frame.gust_ms > 0;
  q("#gust").replaceChildren(document.createTextNode(frame.gust_ms ? "Gust running" : "Gust"), element("span", (frame.gust_ms ? Math.ceil(frame.gust_ms / 1000) : 30) + " s", "muted"));
  q("#compact").hidden = slot;
  q("#clear").hidden = !slot;
  for (const id of ["compact", "rake", "clear"]) q("#" + id).disabled = busy || !selectedPlot?.ready || frame.recovering;
  q("#clear").disabled ||= frame.flying || frame.gust_ms > 0;
  for (const name of ["stop", "kill", "freeze"]) q('[data-action="' + name + '"]').disabled = busy || a.process !== "running" || c.process !== "stopped";
  q('[data-action="failback"]').disabled = busy || frame.recovering || !c.status?.epoch;
  q('[data-action="thaw"]').disabled = busy || frame.recovering || a.process !== "frozen" || !c.status?.epoch;
  q("#reset-form button").disabled = busy;
}

function renderMetrics(frame) {
  const pairs = [
    ["Tick p95", frame.metrics.samples ? frame.metrics.tick_p95_ms + " ms" : "–"],
    ["Peak memtable", formatBytes(frame.metrics.peak_resident_bytes)],
    ["Write retries", count.format(frame.metrics.write_retries)],
    ["504 responses", count.format(frame.metrics.timeouts)]
  ];
  q("#run-metrics").replaceChildren(...pairs.map(([label, value]) => {
    const metric = element("div");
    metric.append(element("dt", label), element("dd", value));
    return metric;
  }));
  q("#hosts").replaceChildren(...frame.hosts.map((host) => {
    const node = element("div", undefined, "host");
    const title = element("strong", host.name);
    const status = host.status;
    const message = status?.epoch ? "Epoch " + status.epoch :
      (host.name === "host-c" && host.process === "stopped" ? "Standby" : host.process);
    title.append(element("span", message, "host-state"));
    const info = status ? status.open + " open · " + formatBytes(status.resident_bytes) +
      " / " + formatBytes(status.max_resident_bytes) + " · " + status.closes_total + " closes" +
      (status.files === null ? "" : " · " + status.files + " fds") : "No live metrics";
    node.append(title, element("small", info));
    return node;
  }));
}

function renderCensus(frame) {
  const labels = {
    pending: "Pending", settled: "On the floor", airborne: "Airborne", composted: "Composted",
    rewound: "Rewound", ghost: "Ghost", lost: "Lost"
  };
  q("#drop-count").textContent = count.format(frame.drops) + " dropped";
  q("#flight-count").textContent = frame.headcount.airborne + " airborne";
  q("#census-values").replaceChildren(...Object.entries(labels).map(([key, label]) => {
    const metric = element("div");
    metric.append(element("span", label), element("strong", count.format(frame.headcount[key])));
    return metric;
  }));
  q("#loss-list").hidden = frame.losses.length === 0;
  q("#loss-rows").replaceChildren(...frame.losses.map((loss) => element("li", "#" + loss.id + " · " + loss.plot +
    " · write " + date(loss.last_write_ms) + " · " + (loss.last_generation_ms ? "generation " + date(loss.last_generation_ms) : "no generation"))));
}

function render(frame) {
  if (!current || current.run.id !== frame.run.id) {
    q("#mode").value = frame.run.mode;
    q("#ship-every").value = frame.run.ship_every;
    q("#rake-results").hidden = true;
  }
  current = frame;
  q("#mode-tag").textContent = frame.run.mode === "tenant" ? "Tenant mode" : "Slot mode";
  q("#tick").textContent = "Tick " + String(frame.tick).padStart(4, "0");
  if (Date.now() >= localNoteUntil && q("#event").textContent !== frame.latest_event) q("#event").textContent = frame.latest_event;
  renderPlots(frame);
  renderSelected(frame);
  renderCensus(frame);
  renderMetrics(frame);
  renderControls(frame);
}

function layer(label, value, className = "") {
  const row = element("div", undefined, "layer " + className);
  row.append(element("span", label), element("span", value));
  return row;
}

function renderSoil(data) {
  const soil = data.soil;
  q("#soil-title").textContent = soil ? "Soil strata" : (current?.run.mode === "slot" ? "Shared database" : "Soil strata");
  q("#soil-total").textContent = soil ? "Epoch " + soil.epoch : "";
  q("#soil-meters").replaceChildren();
  if (soil) {
    const memtable = soil.families.reduce((sum, family) => sum + family.memtable_bytes, 0);
    const pending = soil.families.reduce((sum, family) => sum + family.pending_bytes, 0);
    const tombstones = soil.files.reduce((sum, file) => sum + file.tombstones, 0);
    const stack = element("div", undefined, "sst-stack");
    const colors = ["#846343", "#75543a", "#664833", "#533a2c", "#493126"];
    for (const file of soil.files.sort((a, b) => a.level - b.level)) {
      const item = layer("L" + file.level + " · " + file.family + " / " + file.name, formatBytes(file.bytes));
      item.style.setProperty("--stratum", colors[Math.min(file.level, colors.length - 1)]);
      stack.append(item);
    }
    if (!stack.children.length) stack.append(layer("SST files", "None yet", "empty-layer"));
    q("#strata").replaceChildren(layer("Memtables", formatBytes(memtable), "memtable"), stack);
    if (tombstones) {
      const obsolete = soil.families.reduce((sum, family) =>
        sum + Math.max(0, family.sst_bytes - family.live_data_estimate_bytes), 0);
      const ghost = layer("Ghost bytes (estimated)", formatBytes(obsolete), "ghost");
      ghost.title = count.format(tombstones) + " tombstones in SSTs. Estimate includes file overhead.";
      q("#strata").append(ghost);
    }
    q("#soil-meters").append(element("span", formatBytes(pending) + " pending compaction"));
    q("#soil-meters").append(element("span", formatBytes(soil.files.reduce((sum, file) => sum + file.bytes, 0)) + " live SST bytes"));
  } else {
    q("#strata").replaceChildren(element("p", current?.run.mode === "slot" ?
      data.database + " · Rake reads this tenant’s keys." : "Waiting for the plot owner.", "empty"));
  }
  const expanded = new Set([...q("#generations").querySelectorAll("details[open]")].map((node) => node.dataset.generation));
  const nodes = data.generations.map(({manifest, totals}) => {
    const item = element("details", undefined, "generation");
    item.dataset.generation = manifest.generation;
    item.open = expanded.has(manifest.generation);
    const summary = element("summary");
    summary.append(element("span", date(manifest.created_ms) + " · epoch " + manifest.epoch),
      element("strong", formatBytes(totals.shipped_bytes)));
    const detail = element("small", totals.new_files + " new · " + totals.reused_files + " reused");
    const files = element("ul");
    for (const file of manifest.files) files.append(element("li", file.path + " · " +
      (file.holder === manifest.generation ? "shipped" : "reused") + " · " + formatBytes(file.len)));
    item.append(summary, detail, files);
    return item;
  });
  q("#generations").replaceChildren(...(nodes.length ? nodes : [element("p", "Generations appear after the first ship.", "empty")]));
}

async function loadSoil() {
  if (!current || soilLoading) return;
  soilLoading = true;
  const plot = selected;
  const run = current.run.id;
  try {
    const data = await request("/api/plots/" + plot);
    if (selected === plot && current.run.id === run) renderSoil(data);
  } catch (error) {
    if (selected === plot) q("#strata").replaceChildren(element("p", error.message, "empty"));
  } finally {
    soilLoading = false;
    if (selected !== plot) loadSoil();
  }
}

async function rake(more) {
  const plot = selected;
  if (!more) {
    rakeCursor = undefined;
    q("#rake-results").replaceChildren(element("h3", "Leaves in " + selected));
  }
  try {
    const suffix = rakeCursor ? "?after=" + encodeURIComponent(rakeCursor) : "";
    const data = await request("/api/plots/" + plot + "/rake" + suffix);
    if (plot !== selected) return;
    const panel = q("#rake-results");
    panel.querySelector("button")?.remove();
    panel.hidden = false;
    if (!data.leaves.length) panel.append(element("p", "No leaves in this plot.", "empty"));
    for (const leaf of data.leaves) {
      const row = element("div", undefined, "rake-line");
      row.append(element("span", "#" + leaf.id + " · " + leaf.species), element("span", "Fall tick " + leaf.fall_tick));
      panel.append(row);
    }
    rakeCursor = data.after;
    if (rakeCursor) {
      const next = element("button", "More leaves", "outline");
      next.addEventListener("click", () => rake(true));
      panel.append(next);
    }
  } catch (error) { note(error.message); }
}

async function timeline(more) {
  if (!more) timelineCursor = undefined;
  try {
    const suffix = timelineCursor ? "?after=" + encodeURIComponent(timelineCursor) : "";
    const data = await request("/api/notebook/timeline" + suffix);
    q("#timeline-rows").replaceChildren(...data.entries.map(({tick, headcount}) => {
      const row = element("tr");
      for (const value of [tick, headcount.settled, headcount.airborne, headcount.composted, headcount.lost]) {
        row.append(element("td", count.format(value)));
      }
      return row;
    }));
    timelineCursor = data.after;
    q("#timeline-next").hidden = !data.after;
    q("#timeline-empty").hidden = data.entries.length !== 0;
  } catch (error) { q("#audit-result").textContent = error.message; }
}

function drawWind() {
  const canvas = q("#wind");
  const ctx = canvas.getContext("2d");
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  function locate() {
    const box = canvas.getBoundingClientRect();
    canvas.width = Math.round(box.width * devicePixelRatio);
    canvas.height = Math.round(box.height * devicePixelRatio);
    draws = [...plots].map(([name, node]) => {
      const tile = node.getBoundingClientRect();
      return [name, [tile.left - box.left + tile.width / 2, tile.top - box.top + tile.height / 2]];
    });
  }
  new ResizeObserver(locate).observe(canvas);
  function animate(time) {
    if (ctx) {
      ctx.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
      ctx.clearRect(0, 0, canvas.width / devicePixelRatio, canvas.height / devicePixelRatio);
      if (current?.flights.length) {
        const locations = new Map(draws);
        for (const flight of current.flights) {
          if (!locations.has(flight.from) || !locations.has(flight.to)) continue;
          const [x, y] = locations.get(flight.from);
          const [u, v] = locations.get(flight.to);
          const rise = Math.min(44, Math.hypot(u - x, v - y) / 2);
          const portion = motion.matches ? .55 : (time / 1100 + flight.id / 11) % 1;
          ctx.beginPath();
          ctx.moveTo(x, y);
          ctx.quadraticCurveTo((x + u) / 2, (y + v) / 2 - rise, u, v);
          ctx.strokeStyle = flight.witnessed ? "#edf6b1b0" : "#e4b174b0";
          ctx.lineWidth = 1.2;
          ctx.stroke();
          ctx.beginPath();
          ctx.ellipse(x + (u - x) * portion, y + (v - y) * portion - 2 * rise * portion * (1 - portion), 4, 2, -.4, 0, Math.PI * 2);
          ctx.fillStyle = "#ffeea5";
          ctx.fill();
        }
      }
    }
    requestAnimationFrame(animate);
  }
  requestAnimationFrame(animate);
}

makeMap();
drawWind();
const stream = new EventSource("/api/feed");
stream.onmessage = (event) => {
  q("#connection").classList.add("live");
  q("#connection-text").textContent = "Live";
  render(JSON.parse(event.data));
};
stream.onerror = () => {
  q("#connection").classList.remove("live");
  q("#connection-text").textContent = "Reconnecting";
};
setInterval(loadSoil, 1150);
request("/api/notebook/view").then((data) => changeView(data.view, false)).catch((error) => note(error.message));
q("#show-leaves").addEventListener("click", () => changeView("leaves"));
q("#show-owners").addEventListener("click", () => changeView("owners"));
q("#fly").addEventListener("click", () => command(current?.flying ? "pause" : "fly"));
q("#gust").addEventListener("click", () => command("gust"));
q("#compact").addEventListener("click", () => command("compact", {plot: selected}));
q("#clear").addEventListener("click", () => command("clear", {plot: selected}));
q("#rake").addEventListener("click", () => rake(false));
for (const button of document.querySelectorAll("[data-action]")) button.addEventListener("click", () => command(button.dataset.action));
q("#reset-form").addEventListener("submit", (event) => {
  event.preventDefault();
  command("reset", {mode: q("#mode").value, ship_every: Number(q("#ship-every").value)});
});
q("#open-notebook").addEventListener("click", () => {
  q("#notebook").showModal();
  timeline(false);
});
q("#timeline-next").addEventListener("click", () => timeline(true));
q("#audit").addEventListener("click", async () => {
  try {
    const report = await request("/api/notebook/audit");
    q("#audit-result").textContent = report.generations + " generations · " + report.databases + " databases · " +
      formatBytes(report.shipped_bytes) + " shipped · " + formatBytes(report.reshipped_sst_bytes) + " unchanged SST data re-shipped";
  } catch (error) { q("#audit-result").textContent = error.message; }
});
