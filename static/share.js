// Veterinary share dashboard enhancements. Optional: every feature works
// without JavaScript through ordinary links, forms and <details>.
// No network requests, storage of health data, analytics or third parties.
(function () {
  "use strict";

  // Open any collapsed <details> that contains the URL target, then scroll.
  function revealTarget() {
    var id = decodeURIComponent((location.hash || "").slice(1));
    if (!id) return;
    var el = document.getElementById(id);
    if (!el) return;
    if (el.tagName === "DETAILS") el.open = true;
    for (var p = el.parentElement; p; p = p.parentElement) {
      if (p.tagName === "DETAILS") p.open = true;
    }
    el.scrollIntoView({ block: "start" });
  }

  document.addEventListener("DOMContentLoaded", function () {
    revealTarget();
    window.addEventListener("hashchange", revealTarget);

    // Keep the current section when switching language (the query string
    // already carries range, marker and comparison state).
    document.querySelectorAll("a[data-keep-hash]").forEach(function (a) {
      a.addEventListener("click", function () {
        if (location.hash) a.href = a.href.split("#")[0] + location.hash;
      });
    });

    // Searchable marker list.
    var search = document.getElementById("marker-search");
    if (search) {
      search.addEventListener("input", function () {
        var q = search.value.trim().toLowerCase();
        document.querySelectorAll(".marker-group").forEach(function (group) {
          var any = false;
          group.querySelectorAll("li[data-search]").forEach(function (li) {
            var hit = !q || li.getAttribute("data-search").indexOf(q) !== -1;
            li.hidden = !hit;
            any = any || hit;
          });
          group.hidden = !any;
        });
      });
    }

    // Tap/click/keyboard point details. Without JS the point links to its
    // table row; with JS a detail card appears and the row link remains.
    var panel = document.getElementById("pt-detail");
    var selected = null;
    function close() {
      if (!panel) return;
      panel.hidden = true;
      if (selected) selected.classList.remove("sel");
      selected = null;
    }
    if (panel) {
      panel.querySelector("button").addEventListener("click", close);
      document.addEventListener("keydown", function (e) {
        if (e.key === "Escape") close();
      });
      document.querySelectorAll("svg a[data-detail]").forEach(function (a) {
        a.addEventListener("click", function (e) {
          e.preventDefault();
          if (selected) selected.classList.remove("sel");
          selected = a;
          a.classList.add("sel");
          var href = a.getAttribute("href") || a.getAttribute("xlink:href") || "";
          var span = panel.querySelector("span");
          span.textContent = a.getAttribute("data-detail");
          if (href.charAt(0) === "#" && document.getElementById(href.slice(1))) {
            var link = document.createElement("a");
            link.href = href;
            link.textContent = " →";
            link.setAttribute("aria-label", "Source");
            link.addEventListener("click", function () { close(); });
            span.appendChild(link);
          }
          panel.hidden = false;
        });
      });
    }

    // Highlight the section in view in the navigation.
    var links = Array.prototype.slice.call(document.querySelectorAll(".vs-nav a[href^='#']"));
    if ("IntersectionObserver" in window && links.length) {
      var byId = {};
      links.forEach(function (l) { byId[l.getAttribute("href").slice(1)] = l; });
      var io = new IntersectionObserver(function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting && byId[entry.target.id]) {
            links.forEach(function (l) { l.classList.remove("on"); });
            byId[entry.target.id].classList.add("on");
          }
        });
      }, { rootMargin: "-40% 0px -55% 0px" });
      document.querySelectorAll("section.panel[id]").forEach(function (s) { io.observe(s); });
    }

    document.querySelectorAll("[data-print]").forEach(function (b) {
      b.addEventListener("click", function () { window.print(); });
    });
  });
})();
