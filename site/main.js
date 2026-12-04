// thingsvu-tools landing page: platform-aware download, install command, barcode, indicator dots.
(function () {
  "use strict";
  document.documentElement.classList.add("js");

  var REPO = "bkrajendra/thingsvu-tools";
  var RELEASES = "https://github.com/" + REPO + "/releases/latest";
  var version = "0.18.0";

  // ---------------------------------------------------------------- platform

  function detectOs() {
    var p = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
    var ua = navigator.userAgent || "";
    var s = (p + " " + ua).toLowerCase();
    if (s.indexOf("win") !== -1) return "windows";
    if (s.indexOf("mac") !== -1 || s.indexOf("iphone") !== -1 || s.indexOf("ipad") !== -1) return "mac";
    if (s.indexOf("linux") !== -1 || s.indexOf("x11") !== -1 || s.indexOf("android") !== -1) return "linux";
    return "windows";
  }

  var ASSETS = {
    windows: { suffix: "windows-x64.zip", name: "Windows" },
    mac: { suffix: "macos-universal.tar.gz", name: "macOS" },
    linux: { suffix: "linux-x64.tar.gz", name: "Linux" },
    "linux-arm64": { suffix: "linux-arm64.tar.gz", name: "Linux arm64" }
  };

  // The file names in the latest release, once the page has read them.
  var published = null;

  function asset(os) {
    return "thingsvu-tools-v" + version + "-" + ASSETS[os].suffix;
  }

  // A direct link to the file, or the release page when the latest release does not have it.
  function assetUrl(os) {
    if (published && published.indexOf(asset(os)) === -1) return RELEASES;
    return "https://github.com/" + REPO + "/releases/download/v" + version + "/" + asset(os);
  }

  var UNIX_CMD = "curl -fsSL https://raw.githubusercontent.com/" + REPO + "/main/scripts/install.sh | bash";

  var INSTALL = {
    windows: {
      what: "Install in one line · PowerShell",
      cmd: function () {
        return "irm https://raw.githubusercontent.com/" + REPO + "/main/scripts/install.ps1 | iex";
      },
      note: "Checks the download against its published checksum, installs the server and the KiCad plugin, and offers to connect Claude Code and Claude Desktop."
    },
    linux: {
      what: "Install in one line · Terminal",
      cmd: function () { return UNIX_CMD; },
      note: "x64 and arm64. Checks the download against its published checksum, installs the server and the KiCad plugin under your home folder (no sudo), and offers to connect Claude Code and Claude Desktop."
    },
    mac: {
      what: "Install in one line · Terminal",
      cmd: function () { return UNIX_CMD; },
      note: "Apple silicon and Intel. Checks the download against its published checksum, installs the server and the KiCad plugin under your home folder (no sudo), and offers to connect Claude Code and Claude Desktop."
    }
  };

  var current = detectOs();

  function setDownload(os) {
    var label = document.getElementById("download-label");
    var file = document.getElementById("download-file");
    var btn = document.getElementById("download");
    var btn2 = document.getElementById("download-2");
    var label2 = document.getElementById("download-label-2");
    var name = ASSETS[os].name;
    label.textContent = "Download for " + name;
    file.textContent = asset(os);
    btn.href = assetUrl(os);
    btn2.href = assetUrl(os);
    label2.textContent = "Download for " + name;
    var links = document.querySelectorAll("#platforms a");
    for (var i = 0; i < links.length; i++) {
      var o = links[i].getAttribute("data-os");
      links[i].setAttribute("aria-current", o === os ? "true" : "false");
      links[i].href = assetUrl(o);
    }
  }

  function setInstall(os) {
    var data = INSTALL[os];
    document.getElementById("install-what").textContent = data.what;
    document.getElementById("install-cmd").textContent = data.cmd();
    document.getElementById("install-note").textContent = data.note;
    var tabs = document.querySelectorAll("[data-tab]");
    for (var i = 0; i < tabs.length; i++) {
      tabs[i].setAttribute("aria-selected", tabs[i].getAttribute("data-tab") === os ? "true" : "false");
    }
  }

  function applyVersion() {
    var v = document.querySelectorAll("[data-version]");
    for (var i = 0; i < v.length; i++) v[i].textContent = version;
    var text = "THINGSVU-" + version;
    var t = document.querySelector("[data-barcode-text]");
    if (t) t.textContent = "*" + text + "*";
    drawBarcode(text);
    setDownload(current);
    setInstall(document.querySelector('[data-tab][aria-selected="true"]').getAttribute("data-tab"));
  }

  function showOwnPlatform() {
    setInstall(current);
  }

  document.addEventListener("click", function (e) {
    var tab = e.target.closest("[data-tab]");
    if (tab) {
      setInstall(tab.getAttribute("data-tab"));
    }
  });

  // Arrow keys move between the platform tabs.
  document.querySelector(".strip__os").addEventListener("keydown", function (e) {
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    var tabs = Array.prototype.slice.call(this.querySelectorAll("[data-tab]"));
    var i = tabs.indexOf(document.activeElement);
    if (i < 0) return;
    var next = tabs[(i + (e.key === "ArrowRight" ? 1 : tabs.length - 1)) % tabs.length];
    next.focus();
    setInstall(next.getAttribute("data-tab"));
  });

  // ---------------------------------------------------------------- copy

  var copyBtn = document.getElementById("copy");
  var copyLabel = document.getElementById("copy-label");
  var copyTimer;
  copyBtn.addEventListener("click", function () {
    var text = document.getElementById("install-cmd").textContent;
    var done = function () {
      copyBtn.setAttribute("data-done", "");
      copyLabel.textContent = "Copied";
      clearTimeout(copyTimer);
      copyTimer = setTimeout(function () {
        copyBtn.removeAttribute("data-done");
        copyLabel.textContent = "Copy";
      }, 1800);
    };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(done, function () { selectCommand(); });
    } else {
      selectCommand();
    }
  });
  function selectCommand() {
    var r = document.createRange();
    r.selectNodeContents(document.getElementById("install-cmd"));
    var s = window.getSelection();
    s.removeAllRanges();
    s.addRange(r);
    copyLabel.textContent = "Press Ctrl+C";
  }

  // ---------------------------------------------------------------- barcode (Code 39)

  var CODE39 = {
    "0": "nnnwwnwnn", "1": "wnnwnnnnw", "2": "nnwwnnnnw", "3": "wnwwnnnnn", "4": "nnnwwnnnw",
    "5": "wnnwwnnnn", "6": "nnwwwnnnn", "7": "nnnwnnwnw", "8": "wnnwnnwnn", "9": "nnwwnnwnn",
    "A": "wnnnnwnnw", "B": "nnwnnwnnw", "C": "wnwnnwnnn", "D": "nnnnwwnnw", "E": "wnnnwwnnn",
    "F": "nnwnwwnnn", "G": "nnnnnwwnw", "H": "wnnnnwwnn", "I": "nnwnnwwnn", "J": "nnnnwwwnn",
    "K": "wnnnnnnww", "L": "nnwnnnnww", "M": "wnwnnnnwn", "N": "nnnnwnnww", "O": "wnnnwnnwn",
    "P": "nnwnwnnwn", "Q": "nnnnnnwww", "R": "wnnnnnwwn", "S": "nnwnnnwwn", "T": "nnnnwnwwn",
    "U": "wwnnnnnnw", "V": "nwwnnnnnw", "W": "wwwnnnnnn", "X": "nwnnwnnnw", "Y": "wwnnwnnnn",
    "Z": "nwwnwnnnn", "-": "nwnnnnwnw", ".": "wwnnnnwnn", " ": "nwwnnnwnn", "*": "nwnnwnwnn"
  };

  function drawBarcode(text) {
    var svg = document.getElementById("barcode");
    if (!svg) return;
    var chars = ("*" + text.toUpperCase() + "*").split("");
    var x = 0, rects = [];
    for (var c = 0; c < chars.length; c++) {
      var p = CODE39[chars[c]];
      if (!p) continue;
      for (var i = 0; i < 9; i++) {
        var w = p[i] === "w" ? 3 : 1;
        if (i % 2 === 0) rects.push('<rect x="' + x + '" y="0" width="' + w + '" height="10"/>');
        x += w;
      }
      x += 1; // gap between characters
    }
    svg.setAttribute("viewBox", "0 0 " + x + " 10");
    svg.setAttribute("aria-label", "Barcode reading " + text);
    svg.innerHTML = '<g fill="currentColor">' + rects.join("") + "</g>";
  }

  // ---------------------------------------------------------------- latest release

  applyVersion();
  showOwnPlatform();
  if (window.fetch) {
    fetch("https://api.github.com/repos/" + REPO + "/releases/latest", { headers: { Accept: "application/vnd.github+json" } })
      .then(function (r) { return r.ok ? r.json() : null; })
      .then(function (data) {
        if (data && typeof data.tag_name === "string" && /^v\d+\.\d+\.\d+/.test(data.tag_name)) {
          version = data.tag_name.slice(1);
          if (Array.isArray(data.assets)) {
            published = data.assets.map(function (a) { return a.name; });
          }
          applyVersion();
        }
      })
      .catch(function () { /* the page already shows the version it was published with */ });
  }

  // ---------------------------------------------------------------- the indicator dots

  function turn(dot, delay) {
    setTimeout(function () { dot.classList.add("is-on"); }, delay);
  }

  var reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // Hero: the four checks turn, one after another, once.
  var heroDots = document.querySelectorAll("#hero-dots [data-dot]");
  for (var h = 0; h < heroDots.length; h++) turn(heroDots[h], reduce ? 0 : 500 + h * 380);

  // Example: each step's dot turns as it comes into view, and stays turned.
  var ops = document.querySelectorAll("[data-op]");
  if ("IntersectionObserver" in window && !reduce) {
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (en) {
        if (en.isIntersecting) {
          var d = en.target.querySelector("[data-dot]");
          if (d) turn(d, 120);
          io.unobserve(en.target);
        }
      });
    }, { rootMargin: "0px 0px -35% 0px" });
    for (var k = 0; k < ops.length; k++) io.observe(ops[k]);
  } else {
    for (var m = 0; m < ops.length; m++) {
      var dd = ops[m].querySelector("[data-dot]");
      if (dd) dd.classList.add("is-on");
    }
  }
})();
