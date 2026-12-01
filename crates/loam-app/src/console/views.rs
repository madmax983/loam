//! Maud views for the observer and the read-only notebook.

use autumn_web::assets::asset_url;
use autumn_web::prelude::{Markup, html};
use maud::DOCTYPE;

pub(super) fn observatory(csrf: &str) -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="csrf-token" content=(csrf);
                title { "Loam · Forest floor observatory" }
                link rel="stylesheet" href=(asset_url("css/loam.css"));
                script src=(asset_url("js/loam.js")) defer {}
            }
            body {
                header class="masthead" {
                    a class="wordmark" href="/" aria-label="Loam home" {
                        span class="mark" aria-hidden="true" {} "Loam"
                    }
                    span class="mast-label" { "Autumn RocksDB fleet observatory" }
                    button class="outline" id="open-notebook" {
                        "Field notebook " span aria-hidden="true" { "↗" }
                    }
                }
                main {
                    (hero())
                    div class="layout" { (floor()) (inspector()) }
                    (census())
                    (fleet())
                }
                footer {
                    "Loam " span class="divider" {} " Autumn 0.11 · RocksDB fleet plugin 0.5"
                }
                (notebook())
            }
        }
    }
}

fn hero() -> Markup {
    html! {
        section class="hero" aria-labelledby="title" {
            div {
                p class="caption" {
                    "Live experiment " span class="divider" {} " " span id="mode-tag" { "Tenant mode" }
                }
                h1 id="title" { "The forest floor" span class="period" { "." } }
                p class="intro" {
                    "Follow falling leaves from the memtable to compacted soil, across a three-host fleet."
                }
            }
            div class="hero-live" {
                span class="lamp" id="connection" {}
                span id="connection-text" { "Connecting" }
                span class="divider" {}
                span id="tick" { "Tick 0000" }
            }
        }
    }
}

fn floor() -> Markup {
    html! {
        section class="field panel" aria-labelledby="floor-label" {
            div class="panel-head" {
                div {
                    h2 id="floor-label" { "Plot map" }
                    p class="muted" { "96 plots · 12 columns × 8 rows" }
                }
                fieldset class="view-switch" {
                    legend class="sr-only" { "Plot map color" }
                    button type="button" id="show-leaves" aria-pressed="true" { "Leaves" }
                    button type="button" id="show-owners" aria-pressed="false" { "Owners" }
                }
            }
            div class="floor-wrap" {
                div class="col-labels" aria-hidden="true" {}
                div class="row-labels" aria-hidden="true" {}
                div id="plots" aria-label="Choose a plot to inspect" {}
                canvas id="wind" aria-hidden="true" {}
            }
            div class="field-key" {
                @for (class, label) in [
                    ("key open", " Open"), ("key dormant", " Dormant"),
                    ("key gap", " Restoring"), ("key lost", " Loss recorded"),
                ] {
                    span { i class=(class) {} (label) }
                }
                span class="flight-count" id="flight-count" { "0 airborne" }
            }
            div class="controls" {
                button class="primary" id="fly" { "Fly " span aria-hidden="true" { "▶" } }
                button class="outline" id="gust" { "Gust " span class="muted" { "30 s" } }
                p id="event" role="status" aria-live="polite" { "Waiting for the host leases" }
            }
        }
    }
}

fn inspector() -> Markup {
    html! {
        aside class="panel detail" aria-labelledby="detail-title" {
            div class="panel-head" {
                div {
                    p class="caption" { "Plot inspector" }
                    h2 id="detail-title" { "Plot 00 / 00" }
                }
                span class="tag" id="plot-host" { "Waiting" }
            }
            div class="detail-actions" {
                button class="outline" id="compact" { "Compact soil" }
                button class="outline" id="rake" { "Rake" }
                button class="outline" id="clear" hidden { "Clear plot" }
            }
            div class="section-label" {
                h3 id="soil-title" { "Soil strata" }
                span id="soil-total" class="mono" {}
            }
            div id="strata" { p class="empty" { "Waiting for the plot owner." } }
            div class="meters" id="soil-meters" {}
            div class="section-label" {
                h3 { "Replica generations" }
                span id="cadence" class="mono" { "Every 5 s" }
            }
            div id="generations" { p class="empty" { "Generations appear after the first ship." } }
            div id="rake-results" hidden {}
        }
    }
}

fn census() -> Markup {
    html! {
        section class="panel census" aria-labelledby="census-title" {
            div class="panel-head" {
                div {
                    h2 id="census-title" { "Leaf census" }
                    p class="muted" { "Every dropped leaf has one fate." }
                }
                strong class="mono" id="drop-count" { "0 dropped" }
            }
            div id="census-values" class="census-values" {}
            details id="loss-list" hidden {
                summary { "Show leaves lost during recovery" }
                ol id="loss-rows" {}
            }
        }
    }
}

fn fleet() -> Markup {
    html! {
        section class="panel fleet" aria-labelledby="fleet-title" {
            div class="panel-head" {
                div {
                    h2 id="fleet-title" { "Fleet controls" }
                    p class="muted" { "Host C takes over Host A’s plots after the ownership lease expires." }
                }
            }
            div id="hosts" class="host-list" {}
            div class="controls frost" {
                @for (action, label) in [
                    ("stop", "Stop A cleanly"), ("kill", "Kill A"), ("freeze", "Freeze A"),
                    ("thaw", "Thaw and probe"), ("failback", "Fail back to A"),
                ] {
                    button class="outline" data-action=(action) { (label) }
                }
            }
            div class="experiment" {
                dl id="run-metrics" {}
                form id="reset-form" {
                    label {
                        "Storage mode"
                        select id="mode" {
                            option value="tenant" { "Tenant" }
                            option value="slot" { "Slot" }
                        }
                    }
                    label {
                        "Ship cadence"
                        select id="ship-every" {
                            @for secs in [2, 5, 10, 30] {
                                option value=(secs) selected[secs == 5] { (secs) " s" }
                            }
                        }
                    }
                    button class="outline" type="submit" { "Start new run" }
                }
            }
        }
    }
}

fn notebook() -> Markup {
    html! {
        dialog id="notebook" aria-labelledby="notebook-title" {
            div class="panel-head" {
                div {
                    p class="caption" { "Observation log" }
                    h2 id="notebook-title" { "Field notebook" }
                }
                form method="dialog" { button class="outline" { "Close" } }
            }
            div class="notebook-bar" {
                a class="outline" href="/notebook/download" { "Download checkpoint" }
                button class="outline" id="audit" { "Audit replicas" }
            }
            p class="muted" id="audit-result" aria-live="polite" {}
            div class="table-wrap" {
                table {
                    thead {
                        tr {
                            @for label in ["Tick", "Settled", "Airborne", "Composted", "Lost"] {
                                th { (label) }
                            }
                        }
                    }
                    tbody id="timeline-rows" {}
                }
            }
            p class="empty" id="timeline-empty" hidden { "Leaf fall will add census entries here." }
            button class="outline" id="timeline-next" hidden { "Next page" }
        }
    }
}

pub(super) fn naturalist() -> Markup {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { "Loam · Naturalist" }
                script src=(asset_url("js/report.js")) defer {}
            }
            body {
                main {
                    h1 { "Naturalist’s notebook" }
                    p id="stamp" { "Reading the open snapshot…" }
                    pre id="data" {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{naturalist, observatory};

    #[test]
    fn view_escapes_its_csrf_attribute_and_references_autumn_assets() {
        let display = observatory("a\"<&").into_string();
        assert!(display.contains(r#"name="csrf-token" content="a&quot;&lt;&amp;""#));
        assert!(display.contains(r#"href="/static/css/loam.css""#));
        assert!(display.contains(r#"src="/static/js/loam.js""#));
        assert!(display.contains(r#"id="plots""#));
        assert!(display.contains(r#"id="notebook""#));
    }

    #[test]
    fn naturalist_uses_the_read_only_report_asset() {
        let display = naturalist().into_string();
        assert!(display.contains(r#"src="/static/js/report.js""#));
        assert!(display.contains(r#"id="stamp""#));
        assert!(display.contains(r#"id="data""#));
    }
}
