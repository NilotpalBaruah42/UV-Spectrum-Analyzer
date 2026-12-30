/* Local inline SVG icon builder (createElementNS, zero network/CDN dependencies). */
(function () {
  "use strict";

  const SVG_NS = "http://www.w3.org/2000/svg";

  const PATHS = {
    activity: ["M2 12h3l2-6 4 12 2-6h7"],
    table: ["M3 5h18v14H3z", "M3 10h18", "M9 10v9"],
    history: ["M3 12a9 9 0 1 0 3-6.7L3 8", "M3 3v5h5", "M12 7v5l3 2"],
    chart: ["M3 19h18", "M6 15l4-5 4 3 5-7"],
    settings: [
      "M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7z",
      "M19.4 15a1.6 1.6 0 0 0 .3 1.8l.1.1-1.9 3.3-.1-.1a1.6 1.6 0 0 0-1.9-.3l-.1.1-.6 2.1h-3.8l-.6-2.1a1.6 1.6 0 0 0-2 .2l-.1.1-3.3-1.9.1-.1a1.6 1.6 0 0 0 .2-1.9l-.1-.1L2 14.3v-3.8l2.1-.6a1.6 1.6 0 0 0 .2-2l-.1-.1 1.9-3.3.1.1a1.6 1.6 0 0 0 1.9.2l.1-.1.6-2.1h3.8l.6 2.1a1.6 1.6 0 0 0 2-.2l.1-.1 3.3 1.9-.1.1a1.6 1.6 0 0 0-.2 1.9l.1.1 2.1.6v3.8l-2.1.6z",
    ],
    info: ["M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z", "M12 11v5", "M12 8h.01"],
  };

  function createIcon(name) {
    const svg = document.createElementNS(SVG_NS, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("width", "15");
    svg.setAttribute("height", "15");
    svg.setAttribute("fill", "none");
    svg.setAttribute("stroke", "currentColor");
    svg.setAttribute("stroke-width", "1.8");
    svg.setAttribute("stroke-linecap", "round");
    svg.setAttribute("stroke-linejoin", "round");
    const list = PATHS[name] || PATHS.info;
    for (const d of list) {
      const p = document.createElementNS(SVG_NS, "path");
      p.setAttribute("d", d);
      svg.appendChild(p);
    }
    return svg;
  }

  function hydrateIcons() {
    const slots = document.querySelectorAll("[data-icon]");
    for (const el of slots) {
      el.textContent = "";
      el.appendChild(createIcon(el.getAttribute("data-icon")));
    }
  }

  window.EBCNIcons = { createIcon, hydrateIcons };
})();
