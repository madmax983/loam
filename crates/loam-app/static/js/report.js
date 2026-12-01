"use strict";

fetch("/api/report").then((response) => response.json()).then((report) => {
  document.querySelector("#stamp").textContent =
    "As of open · " + new Date(report.as_of_open_ms).toLocaleString();
  document.querySelector("#data").textContent = JSON.stringify(report.census, null, 2);
}).catch(() => {
  document.querySelector("#stamp").textContent = "The notebook could not be read.";
});
