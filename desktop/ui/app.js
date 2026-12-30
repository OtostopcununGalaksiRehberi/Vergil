"use strict";

(function () {
  const ALLOWED_SVG_TAGS = new Set([
    "svg",
    "g",
    "path",
    "rect",
    "circle",
    "line",
    "polygon",
    "polyline",
    "defs",
    "clippath",
    "title",
  ]);

  const VALID_STATS_RANGES = new Set(["7d", "30d", "all"]);
  const DEFAULT_QR_TTL_SECS = 120;
  const PROJECTS_POLL_INTERVAL_MS = 4000;
  const AGENT_PROMPT_BUTTON_LABEL = "Ajan Kurulum Promptunu Kopyala";
  const AGENT_SETUP_PROMPT = [
    "Create a concise .vergil.yaml file in this project root for Vergil v3 monitoring (optional; passive detection already works).",
    "",
    "Schema & security rules:",
    "- Optional fields: agent, task, status (RUNNING | STOPPING | QUOTA_WAIT | BLOCKED | ACTIVE | IDLE).",
    "- Optional metrics: up to 4 short items with { key, label, value, tone } where tone is ok | warn | danger | accent | muted.",
    "- Optional start_cmd: MUST be an argv string array (e.g. [\"cargo\", \"test\"]) with optional project-relative cwd inside the project root. Never use a shell string or wrapper (sh -c, cmd /C, powershell -Command).",
    "- Never add stop_cmd (ignored by Vergil; stopping uses OS PID verification only).",
    "- Do not include secrets, tokens, or personal paths, and keep .vergil.yaml under 64 KiB.",
    "- Note: start_cmd will only run after I approve its SHA-256 fingerprint in Vergil Desktop (Settings -> Proje Komut Onaylari).",
  ].join("\n");

  const state = {
    activeTab: "setup",
    appState: null,
    p2pStatus: null,
    qrTotalSecs: DEFAULT_QR_TTL_SECS,
    qrRemainingSecs: 0,
    qrCountdownTimer: null,
    watchRoots: [],
    watchRootSummaries: new Map(),
    watchRootSummariesLoaded: false,
    watchRootSummariesRequestId: 0,
    deepseekLedgerPaths: [],
    commandApprovals: [],
    statsRange: "all",
    statsData: null,
    statsError: null,
    statsLoaded: false,
    statsRequestId: 0,
    projects: [],
    projectsLoaded: false,
    projectsError: null,
    selectedProjectSlug: null,
    selectedProjectDetail: null,
    projectConsoleTab: "runner-log",
    forceConfirmSlug: null,
    projectsPollTimer: null,
    projectsOverviewReqId: 0,
    projectDetailReqId: 0,
    toastTimer: null,
    busy: {
      refreshAll: false,
      save: false,
      pickFolder: false,
      p2pStatus: false,
      issueQr: false,
      stats: false,
      commandApprovals: false,
      projectsPoll: false,
      projectAction: false,
    },
    revokingPeers: new Set(),
    approvingSlugs: new Set(),
    revokingSlugs: new Set(),
  };

  const els = {};

  function getInvoke() {
    if (
      window.__TAURI__ &&
      window.__TAURI__.core &&
      typeof window.__TAURI__.core.invoke === "function"
    ) {
      return window.__TAURI__.core.invoke;
    }
    return null;
  }

  async function invokeIpc(command, args) {
    const invoke = getInvoke();
    if (!invoke) {
      throw new Error(
        "Tauri IPC köprüsü bulunamadı. Lütfen uygulamayı Vergil masaüstü penceresi içinde açın."
      );
    }
    if (args === undefined) {
      return invoke(command);
    }
    return invoke(command, args);
  }

  function formatError(err) {
    if (typeof err === "string" && err.trim().length > 0) {
      return err.trim();
    }
    if (err && typeof err.message === "string" && err.message.trim().length > 0) {
      return err.message.trim();
    }
    return "Beklenmeyen bir hata oluştu.";
  }

  function summarizeError(rawError, maxLen) {
    const cleaned = String(rawError || "")
      .replace(/\s+/g, " ")
      .trim();
    if (!cleaned) return "P2P Hatası";
    if (cleaned.length <= maxLen) return cleaned;
    return cleaned.slice(0, Math.max(1, maxLen - 1)) + "…";
  }

  function shortenId(idStr) {
    const trimmed = String(idStr || "").trim();
    if (!trimmed) return "—";
    if (trimmed.length <= 16) return trimmed;
    return trimmed.slice(0, 8) + "…" + trimmed.slice(-6);
  }

  function formatCountdown(totalSecs) {
    const clamped = Math.max(0, Math.floor(Number(totalSecs) || 0));
    const mins = Math.floor(clamped / 60);
    const secs = clamped % 60;
    return String(mins).padStart(2, "0") + ":" + String(secs).padStart(2, "0");
  }

  function formatLastSeen(unixMs) {
    const ts = Number(unixMs);
    if (!Number.isFinite(ts) || ts <= 0) {
      return "Bilinmiyor";
    }
    const diffMs = Date.now() - ts;
    if (diffMs >= 0 && diffMs < 60 * 1000) {
      return "Az önce";
    }
    if (diffMs >= 0 && diffMs < 60 * 60 * 1000) {
      return String(Math.floor(diffMs / 60000)) + " dk önce";
    }
    const parsed = new Date(ts);
    if (Number.isNaN(parsed.getTime())) {
      return "Bilinmiyor";
    }
    try {
      return new Intl.DateTimeFormat("tr-TR", {
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
      }).format(parsed);
    } catch (_) {
      return parsed.toISOString();
    }
  }

  function formatRelayDisplay(relayUrl, running) {
    const raw = typeof relayUrl === "string" ? relayUrl.trim() : "";
    if (!running) {
      return { text: "Çevrimdışı", tone: "tone-red", title: "" };
    }
    if (!raw) {
      return {
        text: "Yerel Ağ / Bağlanıyor",
        tone: "tone-amber",
        title: "Röle bağlantısı kuruluyor veya yalnızca yerel ağ aktif.",
      };
    }
    try {
      const parsed = new URL(raw);
      return {
        text: parsed.host,
        tone: "tone-green",
        title: raw,
      };
    } catch (_) {
      return { text: raw, tone: "tone-green", title: raw };
    }
  }

  function normalizePathForCompare(pathStr) {
    const cleaned = String(pathStr || "")
      .trim()
      .replace(/\\/g, "/");
    const withoutTrailing =
      cleaned.length > 1 ? cleaned.replace(/\/+$/, "") : cleaned;
    const isWindows =
      typeof navigator !== "undefined" &&
      /win/i.test(navigator.platform || navigator.userAgent || "");
    return isWindows ? withoutTrailing.toLowerCase() : withoutTrailing;
  }

  function showToast(message, tone) {
    const toneClass =
      tone === "success"
        ? "alert-success"
        : tone === "error"
          ? "alert-error"
          : tone === "amber"
            ? "alert-amber"
            : "alert-info";

    els.toastBanner.className = "alert " + toneClass;
    els.toastText.textContent = message;

    if (state.toastTimer) {
      clearTimeout(state.toastTimer);
      state.toastTimer = null;
    }

    if (tone !== "error") {
      state.toastTimer = setTimeout(function () {
        hideToast();
      }, 4200);
    }
  }

  function hideToast() {
    if (state.toastTimer) {
      clearTimeout(state.toastTimer);
      state.toastTimer = null;
    }
    els.toastBanner.classList.add("hidden");
  }

  function setSettingsFeedback(message, tone) {
    if (!message) {
      els.settingsFeedback.className = "save-feedback hidden";
      els.settingsFeedback.textContent = "";
      return;
    }
    const cls = tone === "success" ? "is-success" : "is-error";
    els.settingsFeedback.className = "save-feedback " + cls;
    els.settingsFeedback.textContent = message;
  }

  async function copyTextToClipboard(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch (_) {
        // Fallback below
      }
    }

    const helper = document.createElement("textarea");
    helper.value = text;
    helper.setAttribute("readonly", "");
    helper.style.position = "fixed";
    helper.style.top = "-9999px";
    helper.style.left = "-9999px";
    helper.style.opacity = "0";
    document.body.appendChild(helper);
    try {
      helper.focus();
      helper.select();
      return document.execCommand("copy");
    } catch (_) {
      return false;
    } finally {
      helper.value = "";
      helper.remove();
    }
  }

  function flashButtonLabel(button, tempText, originalText) {
    if (!button) return;
    button.textContent = tempText;
    setTimeout(function () {
      if (button.textContent === tempText) {
        button.textContent = originalText;
      }
    }, 1800);
  }

  function parseSafeQrSvg(svgMarkup) {
    if (typeof svgMarkup !== "string" || !svgMarkup.trim()) {
      return null;
    }
    const parser = new DOMParser();
    const doc = parser.parseFromString(svgMarkup, "image/svg+xml");

    if (doc.querySelector("parsererror")) {
      return null;
    }

    const root = doc.documentElement;
    if (
      !root ||
      root.localName.toLowerCase() !== "svg" ||
      root.namespaceURI !== "http://www.w3.org/2000/svg"
    ) {
      return null;
    }

    const stack = [root];
    while (stack.length > 0) {
      const node = stack.pop();
      if (node.nodeType !== Node.ELEMENT_NODE) {
        continue;
      }
      const tag = node.localName.toLowerCase();
      if (!ALLOWED_SVG_TAGS.has(tag)) {
        return null;
      }

      const attrs = Array.from(node.attributes);
      for (let i = 0; i < attrs.length; i += 1) {
        const attrName = attrs[i].name.toLowerCase();
        if (
          attrName.startsWith("on") ||
          attrName === "href" ||
          attrName === "xlink:href"
        ) {
          node.removeAttribute(attrs[i].name);
        }
      }

      for (let j = 0; j < node.children.length; j += 1) {
        stack.push(node.children[j]);
      }
    }

    const imported = document.importNode(root, true);
    imported.setAttribute("class", "qr-svg");
    imported.setAttribute("role", "img");
    imported.setAttribute("aria-label", "Vergil P2P Telefon Eşleştirme QR Kodu");
    return imported;
  }

  function switchTab(tabName) {
    state.activeTab =
      tabName === "settings"
        ? "settings"
        : tabName === "stats"
          ? "stats"
          : tabName === "projects"
            ? "projects"
            : "setup";

    const isSetup = state.activeTab === "setup";
    const isProjects = state.activeTab === "projects";
    const isStats = state.activeTab === "stats";
    const isSettings = state.activeTab === "settings";

    els.tabBtnSetup.classList.toggle("is-active", isSetup);
    els.tabBtnSetup.setAttribute("aria-selected", String(isSetup));
    els.panelSetup.classList.toggle("hidden", !isSetup);

    els.tabBtnProjects.classList.toggle("is-active", isProjects);
    els.tabBtnProjects.setAttribute("aria-selected", String(isProjects));
    els.panelProjects.classList.toggle("hidden", !isProjects);

    els.tabBtnStats.classList.toggle("is-active", isStats);
    els.tabBtnStats.setAttribute("aria-selected", String(isStats));
    els.panelStats.classList.toggle("hidden", !isStats);

    els.tabBtnSettings.classList.toggle("is-active", isSettings);
    els.tabBtnSettings.setAttribute("aria-selected", String(isSettings));
    els.panelSettings.classList.toggle("hidden", !isSettings);

    if (isProjects) {
      renderProjectsView();
      refreshProjectsView({ forceOverview: false, silent: false });
      syncProjectsPolling();
    } else {
      stopProjectsPolling();
    }

    if (isStats) {
      renderStats();
      if (!state.statsLoaded && !state.busy.stats) {
        refreshStats(state.statsRange);
      }
    }

    if (isSettings && !state.busy.commandApprovals) {
      refreshCommandApprovals(true);
    }
  }

  function renderRailStatus() {
    const p2p = state.p2pStatus;
    const app = state.appState;

    if (!p2p && !app) {
      els.serverStatusRow.className = "rail-status is-muted";
      els.serverStatusText.textContent = "Yükleniyor…";
      els.serverErrorBanner.classList.add("hidden");
      return;
    }

    const running = p2p ? Boolean(p2p.running) : Boolean(app && app.p2p_running);
    const rawError =
      (p2p && p2p.server_error) || (app && app.server_error) || "";
    const trimmedError = String(rawError).trim();

    if (running) {
      els.serverStatusRow.className = "rail-status is-green";
      els.serverStatusText.textContent = "P2P Hazır";
      els.serverStatusRow.title = "P2P Düğümü Aktif";
      els.serverErrorBanner.classList.add("hidden");
      els.serverErrorText.textContent = "";
    } else if (trimmedError) {
      els.serverStatusRow.className = "rail-status is-red";
      els.serverStatusText.textContent = summarizeError(trimmedError, 24);
      els.serverStatusRow.title = trimmedError;
      els.serverErrorText.textContent = trimmedError;
      els.serverErrorBanner.classList.remove("hidden");
    } else {
      els.serverStatusRow.className = "rail-status is-red";
      els.serverStatusText.textContent = "P2P Kapalı";
      els.serverStatusRow.title = "P2P Düğümü Kapalı";
      els.serverErrorBanner.classList.add("hidden");
      els.serverErrorText.textContent = "";
    }
  }

  function extractFolderBasename(folderPath) {
    const cleaned = String(folderPath || "")
      .trim()
      .replace(/\\/g, "/")
      .replace(/\/+$/, "");
    if (!cleaned) return "";
    const idx = cleaned.lastIndexOf("/");
    return idx >= 0 ? cleaned.slice(idx + 1) : cleaned;
  }

  function buildWatchRootStatusDisplay(folderPath) {
    const summary = state.watchRootSummaries.get(
      normalizePathForCompare(folderPath)
    );
    if (!summary) {
      return {
        tone: "is-muted",
        text: state.watchRootSummariesLoaded
          ? "Keşif durumu bekleniyor"
          : "Taranıyor…",
      };
    }

    if (!summary.exists) {
      return {
        tone: "is-red",
        text: "Klasör bulunamadı",
      };
    }

    const names = Array.isArray(summary.project_names)
      ? summary.project_names
          .map(function (n) {
            return String(n || "").trim();
          })
          .filter(Boolean)
      : [];
    const count = Number(summary.project_count) || 0;

    if (summary.direct_project) {
      const directName = names[0] || extractFolderBasename(folderPath) || "proje";
      return {
        tone: "is-green",
        text: "Doğrudan proje • " + directName,
      };
    }

    if (count > 0) {
      let namesText = names.join(", ");
      if (count > names.length && namesText) {
        namesText += "…";
      }
      return {
        tone: "is-green",
        text: namesText
          ? String(count) + " proje • " + namesText
          : String(count) + " proje",
      };
    }

    return {
      tone: "is-amber",
      text: "0 proje — proje kökü (.git, .vergil.yaml, package.json vb.) bulunamadı",
    };
  }

  async function refreshWatchRootSummaries(options) {
    const opts = options || {};
    const explicitRoots = Array.isArray(opts.watchRoots)
      ? opts.watchRoots
      : null;
    const reqId = ++state.watchRootSummariesRequestId;

    try {
      const args = explicitRoots ? { watchRoots: explicitRoots } : undefined;
      const items = await invokeIpc("list_watch_root_summaries", args);
      if (reqId !== state.watchRootSummariesRequestId) {
        return;
      }
      const nextMap = new Map();
      if (Array.isArray(items)) {
        items.forEach(function (item) {
          if (item && typeof item.path === "string") {
            nextMap.set(normalizePathForCompare(item.path), item);
          }
        });
      }
      state.watchRootSummaries = nextMap;
      state.watchRootSummariesLoaded = true;
      renderAllWatchRoots();
    } catch (err) {
      if (reqId !== state.watchRootSummariesRequestId) {
        return;
      }
      if (!opts.silent) {
        showToast(formatError(err), "error");
      }
    }
  }

  function renderWatchRootsList(listEl, emptyEl, countEl, instantSave) {
    const roots = state.watchRoots;
    countEl.textContent = String(roots.length);
    listEl.replaceChildren();

    if (roots.length === 0) {
      emptyEl.classList.remove("hidden");
      listEl.classList.add("hidden");
      return;
    }

    emptyEl.classList.add("hidden");
    listEl.classList.remove("hidden");

    roots.forEach(function (folderPath, index) {
      const li = document.createElement("li");
      li.className = "flat-row folder-row";

      const infoEl = document.createElement("div");
      infoEl.className = "folder-info";

      const pathEl = document.createElement("span");
      pathEl.className = "folder-path mono";
      pathEl.textContent = folderPath;
      pathEl.title = folderPath;

      const statusDisplay = buildWatchRootStatusDisplay(folderPath);
      const statusEl = document.createElement("div");
      statusEl.className = "folder-status " + statusDisplay.tone;

      const dotEl = document.createElement("span");
      dotEl.className = "folder-status-dot";
      dotEl.setAttribute("aria-hidden", "true");

      const statusTextEl = document.createElement("span");
      statusTextEl.className = "folder-status-text";
      statusTextEl.textContent = statusDisplay.text;
      statusTextEl.title = statusDisplay.text;

      statusEl.appendChild(dotEl);
      statusEl.appendChild(statusTextEl);

      infoEl.appendChild(pathEl);
      infoEl.appendChild(statusEl);

      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "btn-row-danger";
      removeBtn.textContent = "Kaldır";
      removeBtn.disabled = state.busy.save || state.busy.pickFolder;
      removeBtn.addEventListener("click", function () {
        handleRemoveWatchRoot(index, instantSave);
      });

      li.appendChild(infoEl);
      li.appendChild(removeBtn);
      listEl.appendChild(li);
    });
  }

  function renderAllWatchRoots() {
    renderWatchRootsList(
      els.quickRootsList,
      els.quickRootsEmpty,
      els.quickRootsCount,
      true
    );
    renderWatchRootsList(
      els.settingsRootsList,
      els.settingsRootsEmpty,
      els.settingsRootsCount,
      false
    );
    const pickerDisabled = state.busy.pickFolder || state.busy.save;
    els.btnPickFolderMain.disabled = pickerDisabled;
    els.btnPickFolderSettings.disabled = pickerDisabled;
  }

  async function handlePickWatchFolder(instantSave) {
    if (state.busy.pickFolder || state.busy.save) return;
    state.busy.pickFolder = true;
    renderAllWatchRoots();

    try {
      const picked = await invokeIpc("pick_watch_folder");
      const trimmed = typeof picked === "string" ? picked.trim() : "";
      if (!trimmed) {
        return;
      }

      const candidateNorm = normalizePathForCompare(trimmed);
      const exists = state.watchRoots.some(function (existing) {
        return normalizePathForCompare(existing) === candidateNorm;
      });
      if (exists) {
        showToast("Bu klasör zaten izleme listesinde.", "amber");
        return;
      }

      const nextRoots = state.watchRoots.concat([trimmed]);
      state.watchRoots = nextRoots;
      renderAllWatchRoots();

      if (instantSave) {
        state.busy.pickFolder = false;
        const input = buildSaveInputFromForm({ watch_roots: nextRoots });
        await saveSettingsPayload(input, {
          fromSettingsTab: false,
          successMessage: "Klasör eklendi ve kaydedildi.",
        });
      } else {
        await refreshWatchRootSummaries({
          silent: true,
          watchRoots: nextRoots,
        });
      }
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.pickFolder = false;
      renderAllWatchRoots();
    }
  }

  async function handleRemoveWatchRoot(index, instantSave) {
    if (index < 0 || index >= state.watchRoots.length) return;
    const nextRoots = state.watchRoots.slice();
    nextRoots.splice(index, 1);
    state.watchRoots = nextRoots;
    renderAllWatchRoots();

    if (instantSave) {
      const input = buildSaveInputFromForm({ watch_roots: nextRoots });
      await saveSettingsPayload(input, {
        fromSettingsTab: false,
        successMessage: "Klasör listeden kaldırıldı.",
      });
    } else {
      await refreshWatchRootSummaries({
        silent: true,
        watchRoots: nextRoots,
      });
    }
  }

  function stopQrCountdown(options) {
    const markExpired = Boolean(options && options.expired);
    if (state.qrCountdownTimer) {
      clearInterval(state.qrCountdownTimer);
      state.qrCountdownTimer = null;
    }
    state.qrRemainingSecs = 0;
    els.p2pQrSvgHost.replaceChildren();
    els.p2pQrActiveView.classList.add("hidden");
    els.p2pQrExpiredView.classList.toggle("hidden", !markExpired);
    els.p2pQrProgressBar.style.width = "0%";
  }

  function updateQrCountdownUi() {
    els.p2pQrCountdownValue.textContent = formatCountdown(state.qrRemainingSecs);
    const total = Math.max(1, state.qrTotalSecs);
    const ratio = Math.max(0, Math.min(1, state.qrRemainingSecs / total));
    els.p2pQrProgressBar.style.width = String(ratio * 100) + "%";
  }

  function startQrCountdown(svgNode, ttlSecs) {
    if (state.qrCountdownTimer) {
      clearInterval(state.qrCountdownTimer);
      state.qrCountdownTimer = null;
    }
    const clampedTtl = Math.max(
      1,
      Math.floor(Number(ttlSecs) || DEFAULT_QR_TTL_SECS)
    );
    state.qrTotalSecs = clampedTtl;
    state.qrRemainingSecs = clampedTtl;

    els.p2pQrSvgHost.replaceChildren(svgNode);
    els.p2pQrExpiredView.classList.add("hidden");
    els.p2pQrActiveView.classList.remove("hidden");
    updateQrCountdownUi();

    state.qrCountdownTimer = setInterval(function () {
      state.qrRemainingSecs -= 1;
      if (state.qrRemainingSecs <= 0) {
        stopQrCountdown({ expired: true });
        return;
      }
      updateQrCountdownUi();
    }, 1000);
  }

  function renderP2pStatus() {
    const p2p = state.p2pStatus;

    if (!p2p) {
      els.p2pNodeId.textContent = "—";
      els.p2pNodeId.removeAttribute("title");
      els.btnCopyNodeId.disabled = true;
      els.p2pRelayStatus.className = "meta-value tone-muted";
      els.p2pRelayStatus.textContent = "—";
      els.p2pRelayStatus.removeAttribute("title");
      els.btnIssueP2pQr.disabled = true;
      renderAuthorizedPeers([]);
      return;
    }

    const running = Boolean(p2p.running);
    const fullNodeId =
      typeof p2p.node_id === "string" ? p2p.node_id.trim() : "";

    if (fullNodeId) {
      els.p2pNodeId.textContent = shortenId(fullNodeId);
      els.p2pNodeId.title = fullNodeId;
      els.btnCopyNodeId.disabled = false;
    } else {
      els.p2pNodeId.textContent = "—";
      els.p2pNodeId.removeAttribute("title");
      els.btnCopyNodeId.disabled = true;
    }

    const relay = formatRelayDisplay(p2p.relay_url, running);
    els.p2pRelayStatus.className = "meta-value " + relay.tone;
    els.p2pRelayStatus.textContent = relay.text;
    if (relay.title) {
      els.p2pRelayStatus.title = relay.title;
    } else {
      els.p2pRelayStatus.removeAttribute("title");
    }

    els.btnIssueP2pQr.disabled = !running || state.busy.issueQr;

    const peers = Array.isArray(p2p.authorized_peers)
      ? p2p.authorized_peers
      : [];
    renderAuthorizedPeers(peers);
  }

  function renderAuthorizedPeers(peers) {
    const list = Array.isArray(peers) ? peers : [];
    els.p2pPeersCount.textContent = String(list.length);
    els.p2pPeersList.replaceChildren();

    if (list.length === 0) {
      els.p2pPeersEmpty.classList.remove("hidden");
      els.p2pPeersList.classList.add("hidden");
      return;
    }

    els.p2pPeersEmpty.classList.add("hidden");
    els.p2pPeersList.classList.remove("hidden");

    list.forEach(function (peer) {
      const peerId = String(peer && peer.peer_id ? peer.peer_id : "").trim();
      const deviceName =
        String(peer && peer.device_name ? peer.device_name : "").trim() ||
        "İsimsiz Cihaz";

      const li = document.createElement("li");
      li.className = "flat-row peer-row";

      const info = document.createElement("div");
      info.className = "peer-info";

      const nameEl = document.createElement("span");
      nameEl.className = "peer-name";
      nameEl.textContent = deviceName;

      const metaEl = document.createElement("div");
      metaEl.className = "peer-meta";

      const idEl = document.createElement("code");
      idEl.className = "peer-id-code mono";
      idEl.textContent = shortenId(peerId);
      if (peerId) {
        idEl.title = peerId;
      }

      const seenEl = document.createElement("span");
      seenEl.textContent = formatLastSeen(peer && peer.last_seen_unix_ms);

      metaEl.appendChild(idEl);
      metaEl.appendChild(seenEl);

      info.appendChild(nameEl);
      info.appendChild(metaEl);

      const revokeBtn = document.createElement("button");
      revokeBtn.type = "button";
      revokeBtn.className = "btn-row-danger";
      const isRevoking = state.revokingPeers.has(peerId);
      revokeBtn.disabled = isRevoking || !peerId;
      revokeBtn.textContent = isRevoking ? "Kaldırılıyor…" : "Yetkiyi Kaldır";
      revokeBtn.addEventListener("click", function () {
        handleRevokePeer(peerId, deviceName);
      });

      li.appendChild(info);
      li.appendChild(revokeBtn);
      els.p2pPeersList.appendChild(li);
    });
  }

  async function handleCopyNodeId() {
    const nodeId =
      state.p2pStatus && typeof state.p2pStatus.node_id === "string"
        ? state.p2pStatus.node_id.trim()
        : "";
    if (!nodeId) {
      showToast("Kopyalanacak Node ID bulunamadı.", "amber");
      return;
    }
    const copied = await copyTextToClipboard(nodeId);
    if (copied) {
      flashButtonLabel(els.btnCopyNodeId, "Kopyalandı", "Kopyala");
    } else {
      showToast("Node ID panoya kopyalanamadı.", "error");
    }
  }

  async function handleCopyAgentSetupPrompt(button) {
    const copied = await copyTextToClipboard(AGENT_SETUP_PROMPT);
    if (copied) {
      flashButtonLabel(button, "Kopyalandı", AGENT_PROMPT_BUTTON_LABEL);
      showToast("Ajan kurulum promptu panoya kopyalandı.", "success");
    } else {
      showToast("Ajan kurulum promptu panoya kopyalanamadı.", "error");
    }
  }

  async function handleIssueP2pQr() {
    if (state.busy.issueQr) return;
    state.busy.issueQr = true;
    els.btnIssueP2pQr.disabled = true;
    els.btnIssueP2pQr.textContent = "QR Üretiliyor…";

    try {
      const qr = await invokeIpc("issue_p2p_pairing_qr");
      const svgNode = parseSafeQrSvg(qr && qr.svg);
      if (!svgNode) {
        stopQrCountdown({ expired: false });
        throw new Error("QR görseli güvenlik doğrulamasından geçemedi.");
      }

      const ttlSecs =
        qr && typeof qr.expires_in_secs === "number" && qr.expires_in_secs > 0
          ? qr.expires_in_secs
          : DEFAULT_QR_TTL_SECS;
      startQrCountdown(svgNode, ttlSecs);
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.issueQr = false;
      els.btnIssueP2pQr.textContent = "Eşleştirme QR'ı Üret (2 dk)";
      renderP2pStatus();
    }
  }

  async function handleRevokePeer(peerId, deviceName) {
    if (!peerId || state.revokingPeers.has(peerId)) return;
    state.revokingPeers.add(peerId);
    renderP2pStatus();

    try {
      const updatedPeers = await invokeIpc("revoke_p2p_peer", {
        peerId: peerId,
      });
      if (state.p2pStatus) {
        state.p2pStatus.authorized_peers = Array.isArray(updatedPeers)
          ? updatedPeers
          : [];
      }
      showToast(
        "'" + deviceName + "' cihazının yetkisi kaldırıldı.",
        "success"
      );
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.revokingPeers.delete(peerId);
      renderP2pStatus();
    }
  }

  function renderCommandApprovals() {
    const list = Array.isArray(state.commandApprovals)
      ? state.commandApprovals
      : [];

    // 1. Compact single-line notice in Bağlantı & QR left column (only when pending/changed exist)
    const attentionItems = list.filter(function (item) {
      return item && (item.status === "pending" || item.status === "changed");
    });
    if (attentionItems.length > 0) {
      const hasChanged = attentionItems.some(function (item) {
        return item.status === "changed";
      });
      const count = attentionItems.length;
      els.pendingApprovalsText.textContent = hasChanged
        ? String(count) + " proje komutu (.vergil.yaml) onay veya yeniden onay bekliyor."
        : String(count) + " proje komutu (.vergil.yaml) onay bekliyor.";
      els.pendingApprovalsStrip.classList.remove("hidden");
    } else {
      els.pendingApprovalsText.textContent = "";
      els.pendingApprovalsStrip.classList.add("hidden");
    }

    // 2. Settings tab section: Proje Komut Onayları (.vergil.yaml)
    els.cmdApprovalsCount.textContent = String(list.length);
    els.cmdApprovalsList.replaceChildren();

    if (list.length === 0) {
      els.cmdApprovalsEmpty.classList.remove("hidden");
      els.cmdApprovalsList.classList.add("hidden");
      return;
    }

    els.cmdApprovalsEmpty.classList.add("hidden");
    els.cmdApprovalsList.classList.remove("hidden");

    list.forEach(function (item) {
      const slug = String(item && item.slug ? item.slug : "").trim();
      const name = String(item && item.name ? item.name : "").trim() || slug;
      const status = String(item && item.status ? item.status : "pending").trim();
      const cmdPreview = String(
        item && item.command_preview ? item.command_preview : ""
      );
      const cwd = String(item && item.cwd ? item.cwd : ".").trim() || ".";
      const sha256 = String(item && item.sha256 ? item.sha256 : "").trim();
      const shaShort =
        String(item && item.sha256_short ? item.sha256_short : "").trim() ||
        sha256.slice(0, 12);

      const li = document.createElement("li");
      li.className = "flat-row approval-row";

      const info = document.createElement("div");
      info.className = "approval-info";

      const head = document.createElement("div");
      head.className = "approval-head";

      const projEl = document.createElement("span");
      projEl.className = "approval-project";
      projEl.textContent = name;
      if (slug && slug !== name) {
        projEl.title = slug;
      }

      const badgeEl = document.createElement("span");
      if (status === "approved") {
        badgeEl.className = "approval-badge is-green";
        badgeEl.textContent = "Onaylı";
      } else if (status === "changed") {
        badgeEl.className = "approval-badge is-amber";
        badgeEl.textContent = "Değişti";
      } else {
        badgeEl.className = "approval-badge is-amber";
        badgeEl.textContent = "Onay Bekliyor";
      }

      head.appendChild(projEl);
      head.appendChild(badgeEl);

      const cmdEl = document.createElement("code");
      cmdEl.className = "approval-cmd mono";
      cmdEl.textContent = cmdPreview;

      const metaEl = document.createElement("div");
      metaEl.className = "approval-meta";

      const shaWrap = document.createElement("span");
      shaWrap.textContent = "SHA-256: ";
      const shaCode = document.createElement("code");
      shaCode.className = "approval-meta-code mono";
      shaCode.textContent = shaShort || "—";
      if (sha256) {
        shaCode.title = sha256;
      }
      shaWrap.appendChild(shaCode);
      metaEl.appendChild(shaWrap);

      if (cwd && cwd !== ".") {
        const cwdWrap = document.createElement("span");
        cwdWrap.textContent = "Dizin: ";
        const cwdCode = document.createElement("code");
        cwdCode.className = "approval-meta-code mono";
        cwdCode.textContent = cwd;
        cwdWrap.appendChild(cwdCode);
        metaEl.appendChild(cwdWrap);
      }

      info.appendChild(head);
      info.appendChild(cmdEl);
      info.appendChild(metaEl);

      const actions = document.createElement("div");
      actions.className = "approval-actions";

      const isApproving = state.approvingSlugs.has(slug);
      const isRevoking = state.revokingSlugs.has(slug);
      const rowBusy = isApproving || isRevoking;

      if (status === "pending" || status === "changed") {
        const approveBtn = document.createElement("button");
        approveBtn.type = "button";
        approveBtn.className = "btn btn-amber btn-sm";
        approveBtn.disabled = rowBusy || !slug || !sha256;
        approveBtn.textContent = isApproving ? "Onaylanıyor…" : "Onayla";
        approveBtn.addEventListener("click", function () {
          handleApproveProjectCommand(slug, sha256, name);
        });
        actions.appendChild(approveBtn);
      }

      if (status === "approved" || status === "changed") {
        const revokeBtn = document.createElement("button");
        revokeBtn.type = "button";
        revokeBtn.className = "btn btn-ghost btn-sm";
        revokeBtn.disabled = rowBusy || !slug;
        revokeBtn.textContent = isRevoking ? "Kaldırılıyor…" : "Onayı Kaldır";
        revokeBtn.addEventListener("click", function () {
          handleRevokeProjectCommand(slug, name);
        });
        actions.appendChild(revokeBtn);
      }

      li.appendChild(info);
      li.appendChild(actions);
      els.cmdApprovalsList.appendChild(li);
    });
  }

  async function refreshCommandApprovals(silent) {
    if (state.busy.commandApprovals) return;
    state.busy.commandApprovals = true;
    els.btnCmdApprovalsRefresh.disabled = true;

    try {
      const items = await invokeIpc("list_project_command_approvals");
      state.commandApprovals = Array.isArray(items) ? items : [];
      renderCommandApprovals();
    } catch (err) {
      if (!silent) {
        showToast(formatError(err), "error");
      }
    } finally {
      state.busy.commandApprovals = false;
      els.btnCmdApprovalsRefresh.disabled = false;
    }
  }

  async function handleApproveProjectCommand(slug, expectedSha256, projectName) {
    if (!slug || !expectedSha256 || state.approvingSlugs.has(slug)) return;
    state.approvingSlugs.add(slug);
    renderCommandApprovals();

    try {
      await invokeIpc("approve_project_command", {
        slug: slug,
        expectedSha256: expectedSha256,
      });
      await Promise.all([refreshCommandApprovals(true), refreshP2pStatus(true)]);
      showToast(
        "'" + projectName + "' projesinin .vergil.yaml komutu onaylandı.",
        "success"
      );
    } catch (err) {
      showToast(formatError(err), "error");
      await refreshCommandApprovals(true);
    } finally {
      state.approvingSlugs.delete(slug);
      renderCommandApprovals();
    }
  }

  async function handleRevokeProjectCommand(slug, projectName) {
    if (!slug || state.revokingSlugs.has(slug)) return;
    state.revokingSlugs.add(slug);
    renderCommandApprovals();

    try {
      await invokeIpc("revoke_project_command", { slug: slug });
      await Promise.all([refreshCommandApprovals(true), refreshP2pStatus(true)]);
      showToast(
        "'" + projectName + "' projesinin komut onayı kaldırıldı.",
        "success"
      );
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.revokingSlugs.delete(slug);
      renderCommandApprovals();
    }
  }

  function renderDeepseekLedgerPaths() {
    const paths = state.deepseekLedgerPaths;
    els.deepseekLedgerList.replaceChildren();

    if (paths.length === 0) {
      els.deepseekLedgerEmpty.classList.remove("hidden");
      els.deepseekLedgerList.classList.add("hidden");
      return;
    }

    els.deepseekLedgerEmpty.classList.add("hidden");
    els.deepseekLedgerList.classList.remove("hidden");

    paths.forEach(function (entryPath, index) {
      const li = document.createElement("li");
      li.className = "flat-row";

      const span = document.createElement("span");
      span.className = "folder-path mono";
      span.textContent = entryPath;

      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "btn-row-danger";
      removeBtn.textContent = "Kaldır";
      removeBtn.addEventListener("click", function () {
        state.deepseekLedgerPaths.splice(index, 1);
        renderDeepseekLedgerPaths();
      });

      li.appendChild(span);
      li.appendChild(removeBtn);
      els.deepseekLedgerList.appendChild(li);
    });
  }

  function handleAddDeepseekLedgerPath(options) {
    const silent = Boolean(options && options.silent);
    const raw = els.deepseekLedgerInput.value.trim();
    if (!raw) {
      if (!silent) {
        els.deepseekLedgerInput.focus();
      }
      return;
    }

    const normalizedCandidate = normalizePathForCompare(raw);
    const isDuplicate = state.deepseekLedgerPaths.some(function (existing) {
      return normalizePathForCompare(existing) === normalizedCandidate;
    });

    if (isDuplicate) {
      if (!silent) {
        showToast("Bu kayıt yolu zaten listede mevcut.", "amber");
        els.deepseekLedgerInput.focus();
        els.deepseekLedgerInput.select();
      }
      return;
    }

    state.deepseekLedgerPaths.push(raw);
    els.deepseekLedgerInput.value = "";
    renderDeepseekLedgerPaths();
    if (!silent) {
      els.deepseekLedgerInput.focus();
    }
  }

  function populateSettingsForm(app) {
    if (!app || !app.config) return;
    const cfg = app.config;

    els.cfgAutostart.checked = Boolean(app.autostart_enabled);
    els.cfgAllowRemoteLogs.checked =
      typeof cfg.allow_remote_logs === "boolean" ? cfg.allow_remote_logs : true;
    els.cfgAllowRemoteStart.checked = Boolean(cfg.allow_remote_start);
    els.cfgAllowRemoteStop.checked = Boolean(cfg.allow_remote_stop);

    els.cfgDeepseekEnv.value = cfg.deepseek_api_key_env || "DEEPSEEK_API_KEY";
    els.cfgWarnBalance.value =
      typeof cfg.warn_balance_usd === "number" ? String(cfg.warn_balance_usd) : "1.5";
    els.cfgDangerBalance.value =
      typeof cfg.danger_balance_usd === "number" ? String(cfg.danger_balance_usd) : "0.5";

    state.deepseekLedgerPaths = Array.isArray(cfg.deepseek_usage_ledger_paths)
      ? cfg.deepseek_usage_ledger_paths.slice()
      : [];
    els.deepseekLedgerInput.value = "";
    renderDeepseekLedgerPaths();

    state.watchRoots = Array.isArray(cfg.watch_roots)
      ? cfg.watch_roots.slice()
      : [];
    renderAllWatchRoots();

    els.configPathValue.textContent = app.config_path || "—";
  }

  function buildSaveInputFromForm(overrides) {
    const watchRoots =
      overrides && Array.isArray(overrides.watch_roots)
        ? overrides.watch_roots
            .map(function (r) {
              return String(r).trim();
            })
            .filter(Boolean)
        : state.watchRoots
            .map(function (r) {
              return String(r).trim();
            })
            .filter(Boolean);

    const warnRaw = els.cfgWarnBalance.value.trim();
    const dangerRaw = els.cfgDangerBalance.value.trim();
    const warnBalance = warnRaw === "" ? NaN : Number(warnRaw);
    const dangerBalance = dangerRaw === "" ? NaN : Number(dangerRaw);

    return {
      allow_remote_logs: Boolean(els.cfgAllowRemoteLogs.checked),
      allow_remote_stop: Boolean(els.cfgAllowRemoteStop.checked),
      allow_remote_start: Boolean(els.cfgAllowRemoteStart.checked),
      watch_roots: watchRoots,
      deepseek_api_key_env: els.cfgDeepseekEnv.value.trim() || "DEEPSEEK_API_KEY",
      deepseek_usage_ledger_paths: state.deepseekLedgerPaths
        .map(function (p) {
          return String(p).trim();
        })
        .filter(Boolean),
      warn_balance_usd: warnBalance,
      danger_balance_usd: dangerBalance,
      autostart_enabled: Boolean(els.cfgAutostart.checked),
    };
  }

  function validateSaveInput(input) {
    if (!Number.isFinite(input.warn_balance_usd) || input.warn_balance_usd < 0) {
      return "Uyarı bakiye eşiği 0 veya daha büyük geçerli bir sayı olmalıdır.";
    }
    if (!Number.isFinite(input.danger_balance_usd) || input.danger_balance_usd < 0) {
      return "Kritik bakiye eşiği 0 veya daha büyük geçerli bir sayı olmalıdır.";
    }
    if (input.danger_balance_usd > input.warn_balance_usd) {
      return "Kritik bakiye eşiği uyarı eşiğinden büyük olamaz.";
    }
    return null;
  }

  async function saveSettingsPayload(input, options) {
    if (state.busy.save) return;
    const fromSettingsTab = Boolean(options && options.fromSettingsTab);
    const successMessage =
      (options && options.successMessage) ||
      "Ayarlar kaydedildi ve P2P durumu güncellendi.";

    const validationError = validateSaveInput(input);
    if (validationError) {
      if (fromSettingsTab) {
        setSettingsFeedback(validationError, "error");
      }
      showToast(validationError, "error");
      return;
    }

    state.busy.save = true;
    els.btnSaveSettings.disabled = true;
    els.btnSaveSettings.textContent = "Kaydediliyor…";
    renderAllWatchRoots();
    if (fromSettingsTab) {
      setSettingsFeedback("", null);
    }

    try {
      const updatedState = await invokeIpc("save_settings", { input: input });
      state.appState = updatedState;
      state.statsLoaded = false;
      populateSettingsForm(updatedState);
      await Promise.all([
        refreshP2pStatus(true),
        refreshCommandApprovals(true),
        refreshWatchRootSummaries({ silent: true }),
      ]);
      renderRailStatus();

      if (fromSettingsTab) {
        setSettingsFeedback(successMessage, "success");
      }
      showToast(successMessage, "success");
    } catch (err) {
      const msg = formatError(err);
      if (fromSettingsTab) {
        setSettingsFeedback(msg, "error");
      } else if (state.appState && state.appState.config) {
        state.watchRoots = Array.isArray(state.appState.config.watch_roots)
          ? state.appState.config.watch_roots.slice()
          : [];
      }
      showToast(msg, "error");
    } finally {
      state.busy.save = false;
      els.btnSaveSettings.disabled = false;
      els.btnSaveSettings.textContent = "Ayarları Kaydet";
      renderAllWatchRoots();
    }
  }

  async function refreshAppState() {
    const appState = await invokeIpc("get_app_state");
    state.appState = appState;
    renderRailStatus();
    populateSettingsForm(appState);
  }

  async function refreshP2pStatus(silent) {
    if (state.busy.p2pStatus) return;
    state.busy.p2pStatus = true;
    els.btnP2pRefresh.disabled = true;
    renderP2pStatus();

    try {
      const status = await invokeIpc("get_p2p_status");
      state.p2pStatus = status;
      renderRailStatus();
      renderP2pStatus();
    } catch (err) {
      if (!silent) {
        showToast(formatError(err), "error");
      }
    } finally {
      state.busy.p2pStatus = false;
      els.btnP2pRefresh.disabled = false;
      renderP2pStatus();
    }
  }

  function formatGeneratedAt(rawIso) {
    if (typeof rawIso !== "string") {
      return "";
    }
    const trimmed = rawIso.trim();
    if (!trimmed) {
      return "";
    }
    const parsed = new Date(trimmed);
    if (Number.isNaN(parsed.getTime())) {
      return trimmed;
    }
    try {
      return new Intl.DateTimeFormat("tr-TR", {
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        second: "2-digit",
      }).format(parsed);
    } catch (_) {
      return trimmed;
    }
  }

  function renderStatsRangeButtons() {
    els.statsRangeButtons.forEach(function (btn) {
      const btnRange = btn.getAttribute("data-stats-range");
      const active = btnRange === state.statsRange;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-pressed", String(active));
    });
  }

  function renderStatsStatus() {
    if (state.busy.stats) {
      els.statsStatusPill.className = "inline-status is-amber";
      els.statsStatusText.textContent = "Yükleniyor…";
      return;
    }
    if (state.statsError) {
      els.statsStatusPill.className = "inline-status is-red";
      els.statsStatusText.textContent = "Yükleme Hatası";
      return;
    }
    if (state.statsData) {
      els.statsStatusPill.className = "inline-status is-green";
      els.statsStatusText.textContent = "Güncel";
      return;
    }
    els.statsStatusPill.className = "inline-status is-muted";
    els.statsStatusText.textContent = "Hazır";
  }

  function createStatsPanelElement(card) {
    const article = document.createElement("article");
    article.className = "stats-panel";
    if (card && typeof card.id === "string" && card.id.trim()) {
      article.setAttribute("data-card-id", card.id.trim());
    }

    const head = document.createElement("div");
    head.className = "stats-panel-head";

    const title = document.createElement("h2");
    title.className = "stats-panel-title";
    title.textContent =
      card && typeof card.title === "string" && card.title.trim()
        ? card.title.trim()
        : "İstatistik";
    head.appendChild(title);

    const tags = document.createElement("div");
    tags.className = "stats-tags";

    if (
      card &&
      card.badge !== null &&
      card.badge !== undefined &&
      String(card.badge).trim() !== ""
    ) {
      const badgeEl = document.createElement("span");
      badgeEl.className = "stats-tag mono";
      badgeEl.textContent = String(card.badge).trim();
      tags.appendChild(badgeEl);
    }

    if (card && Boolean(card.stale)) {
      const staleEl = document.createElement("span");
      staleEl.className = "stats-tag stats-tag-stale";
      staleEl.textContent = "Eski Veri";
      tags.appendChild(staleEl);
    }

    if (tags.childNodes.length > 0) {
      head.appendChild(tags);
    }

    article.appendChild(head);

    const rows = card && Array.isArray(card.rows) ? card.rows : [];
    if (rows.length === 0) {
      const emptyMsg = document.createElement("p");
      emptyMsg.className = "empty-line";
      emptyMsg.textContent = "Gösterilecek satır yok.";
      article.appendChild(emptyMsg);
    } else {
      const list = document.createElement("dl");
      list.className = "stats-rows";

      rows.forEach(function (row) {
        const rowEl = document.createElement("div");
        rowEl.className =
          row && Boolean(row.emphasis) ? "stats-row is-emphasis" : "stats-row";

        const labelEl = document.createElement("dt");
        labelEl.className = "stats-row-label";
        labelEl.textContent =
          row && row.label !== null && row.label !== undefined
            ? String(row.label)
            : "—";

        const valueEl = document.createElement("dd");
        valueEl.className = "stats-row-value mono";
        valueEl.textContent =
          row && row.value !== null && row.value !== undefined
            ? String(row.value)
            : "—";

        rowEl.appendChild(labelEl);
        rowEl.appendChild(valueEl);
        list.appendChild(rowEl);
      });

      article.appendChild(list);
    }

    return article;
  }

  function renderStats() {
    renderStatsRangeButtons();
    renderStatsStatus();

    if (state.statsError) {
      els.statsErrorText.textContent = state.statsError;
      els.statsErrorBanner.classList.remove("hidden");
    } else {
      els.statsErrorText.textContent = "";
      els.statsErrorBanner.classList.add("hidden");
    }

    els.statsCardsGrid.replaceChildren();

    if (!state.statsData) {
      if (state.busy.stats) {
        els.statsEmptyLine.textContent = "İstatistikler yükleniyor…";
        els.statsEmptyLine.classList.remove("hidden");
      } else if (state.statsError) {
        els.statsEmptyLine.classList.add("hidden");
      } else {
        els.statsEmptyLine.textContent = "İstatistik verisi bulunamadı.";
        els.statsEmptyLine.classList.remove("hidden");
      }

      els.statsNoteText.textContent = "";
      els.statsNoteText.classList.add("hidden");
      els.statsGeneratedAt.textContent = "";
      els.statsGeneratedAt.removeAttribute("datetime");
      els.statsGeneratedAt.removeAttribute("title");
      els.statsUpdatedRow.classList.add("hidden");
      els.statsFooter.classList.add("hidden");
      return;
    }

    const cards = Array.isArray(state.statsData.cards) ? state.statsData.cards : [];
    if (cards.length === 0) {
      els.statsEmptyLine.textContent = "İstatistik verisi bulunamadı.";
      els.statsEmptyLine.classList.remove("hidden");
    } else {
      els.statsEmptyLine.classList.add("hidden");
      cards.forEach(function (card) {
        els.statsCardsGrid.appendChild(createStatsPanelElement(card));
      });
    }

    const note =
      typeof state.statsData.note === "string" ? state.statsData.note.trim() : "";
    if (note) {
      els.statsNoteText.textContent = note;
      els.statsNoteText.classList.remove("hidden");
    } else {
      els.statsNoteText.textContent = "";
      els.statsNoteText.classList.add("hidden");
    }

    const rawGeneratedAt =
      typeof state.statsData.generated_at === "string"
        ? state.statsData.generated_at.trim()
        : "";
    if (rawGeneratedAt) {
      els.statsGeneratedAt.textContent = formatGeneratedAt(rawGeneratedAt);
      els.statsGeneratedAt.setAttribute("datetime", rawGeneratedAt);
      els.statsGeneratedAt.title = rawGeneratedAt;
      els.statsUpdatedRow.classList.remove("hidden");
    } else {
      els.statsGeneratedAt.textContent = "";
      els.statsGeneratedAt.removeAttribute("datetime");
      els.statsGeneratedAt.removeAttribute("title");
      els.statsUpdatedRow.classList.add("hidden");
    }

    els.statsFooter.classList.toggle("hidden", !(note || rawGeneratedAt));
  }

  async function refreshStats(requestedRange) {
    const targetRange = VALID_STATS_RANGES.has(requestedRange)
      ? requestedRange
      : state.statsRange;
    state.statsRange = targetRange;

    const reqId = ++state.statsRequestId;
    state.busy.stats = true;
    state.statsError = null;
    renderStats();

    try {
      const response = await invokeIpc("get_stats", { range: targetRange });
      if (reqId !== state.statsRequestId) {
        return;
      }
      state.statsData = response || {
        generated_at: "",
        range: targetRange,
        note: "",
        cards: [],
      };
      state.statsError = null;
      state.statsLoaded = true;
    } catch (err) {
      if (reqId !== state.statsRequestId) {
        return;
      }
      state.statsData = null;
      state.statsError = formatError(err);
    } finally {
      if (reqId === state.statsRequestId) {
        state.busy.stats = false;
        renderStats();
      }
    }
  }

  function formatProjectState(rawState) {
    const code = String(rawState || "IDLE").trim().toUpperCase();
    switch (code) {
      case "RUNNING":
        return { label: "Çalışıyor", tone: "is-green" };
      case "ACTIVE":
        return { label: "Aktif", tone: "is-green" };
      case "QUOTA_WAIT":
        return { label: "Kota Bekliyor", tone: "is-amber" };
      case "STOPPING":
        return { label: "Durduruluyor", tone: "is-amber" };
      case "BLOCKED":
        return { label: "Engelli", tone: "is-red" };
      default:
        return { label: "Boşta", tone: "is-muted" };
    }
  }

  function formatProgressRatio(item) {
    if (
      item &&
      item.progress &&
      typeof item.progress.total === "number" &&
      item.progress.total > 0
    ) {
      return String(item.progress.done || 0) + "/" + String(item.progress.total);
    }
    if (
      item &&
      typeof item.bmad_total === "number" &&
      item.bmad_total > 0
    ) {
      return String(item.bmad_done || 0) + "/" + String(item.bmad_total);
    }
    return "";
  }

  function isProjectsPollingEligible() {
    return (
      state.activeTab === "projects" &&
      document.visibilityState === "visible" &&
      !document.hidden
    );
  }

  function stopProjectsPolling() {
    if (state.projectsPollTimer) {
      clearInterval(state.projectsPollTimer);
      state.projectsPollTimer = null;
    }
    renderProjectsLiveIndicator();
  }

  function syncProjectsPolling() {
    if (!isProjectsPollingEligible()) {
      stopProjectsPolling();
      return;
    }
    if (!state.projectsPollTimer) {
      state.projectsPollTimer = setInterval(function () {
        if (!isProjectsPollingEligible()) {
          stopProjectsPolling();
          return;
        }
        if (state.busy.projectsPoll || state.busy.projectAction) {
          return;
        }
        refreshProjectsView({ forceOverview: false, silent: true });
      }, PROJECTS_POLL_INTERVAL_MS);
    }
    renderProjectsLiveIndicator();
  }

  function renderProjectsLiveIndicator() {
    if (!els.projectsLiveIndicator) return;
    if (state.busy.projectsPoll) {
      els.projectsLiveIndicator.className = "projects-live-tag is-busy";
      els.projectsLiveIndicator.textContent = "Güncelleniyor…";
      return;
    }
    if (state.projectsPollTimer && isProjectsPollingEligible()) {
      els.projectsLiveIndicator.className = "projects-live-tag is-live";
      els.projectsLiveIndicator.textContent = "Canlı (4 sn)";
      return;
    }
    els.projectsLiveIndicator.className = "projects-live-tag";
    els.projectsLiveIndicator.textContent = "Beklemede";
  }

  function renderProjectsList() {
    const list = Array.isArray(state.projects) ? state.projects : [];
    els.projectsCount.textContent = String(list.length);
    els.projectsList.replaceChildren();

    if (state.projectsError) {
      els.projectsErrorText.textContent = state.projectsError;
      els.projectsErrorBanner.classList.remove("hidden");
    } else {
      els.projectsErrorText.textContent = "";
      els.projectsErrorBanner.classList.add("hidden");
    }

    if (list.length === 0) {
      els.projectsEmpty.classList.toggle("hidden", !state.projectsLoaded && !state.projectsError);
      els.projectsList.classList.add("hidden");
      return;
    }

    els.projectsEmpty.classList.add("hidden");
    els.projectsList.classList.remove("hidden");

    list.forEach(function (proj) {
      const slug = String(proj && proj.slug ? proj.slug : "").trim();
      const name = String(proj && proj.name ? proj.name : "").trim() || slug;
      const stateInfo = formatProjectState(proj && proj.state);
      const isSelected = slug === state.selectedProjectSlug;

      const li = document.createElement("li");
      li.className = "project-list-item";

      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = isSelected ? "project-row-btn is-selected" : "project-row-btn";
      btn.setAttribute("aria-pressed", String(isSelected));
      btn.addEventListener("click", function () {
        selectProject(slug);
      });

      const topRow = document.createElement("div");
      topRow.className = "project-row-top";

      const titleWrap = document.createElement("span");
      titleWrap.className = "project-row-title-wrap";

      const dot = document.createElement("span");
      dot.className = "status-dot " + stateInfo.tone;
      dot.setAttribute("aria-hidden", "true");

      const nameEl = document.createElement("span");
      nameEl.className = "project-row-name";
      nameEl.textContent = name;
      nameEl.title = name;

      titleWrap.appendChild(dot);
      titleWrap.appendChild(nameEl);

      const stateEl = document.createElement("span");
      stateEl.className = "project-row-state " + stateInfo.tone;
      stateEl.textContent = stateInfo.label;

      topRow.appendChild(titleWrap);
      topRow.appendChild(stateEl);

      const subRow = document.createElement("div");
      subRow.className = "project-row-sub";

      const summaryParts = [];
      const agentLabel =
        (proj && proj.detected_agent) ||
        (proj && proj.agent_adapter) ||
        (proj && proj.tier) ||
        "";
      if (String(agentLabel).trim()) {
        summaryParts.push(String(agentLabel).trim());
      }
      if (proj && typeof proj.branch === "string" && proj.branch.trim()) {
        summaryParts.push(proj.branch.trim());
      }

      const summaryEl = document.createElement("span");
      summaryEl.className = "project-row-summary mono";
      summaryEl.textContent = summaryParts.join(" • ") || "yerel";
      subRow.appendChild(summaryEl);

      const progressText = formatProgressRatio(proj);
      if (progressText) {
        const progEl = document.createElement("span");
        progEl.className = "project-row-progress mono";
        progEl.textContent = progressText;
        subRow.appendChild(progEl);
      }

      btn.appendChild(topRow);
      btn.appendChild(subRow);
      li.appendChild(btn);
      els.projectsList.appendChild(li);
    });
  }

  function renderProjectConsoleTabs() {
    const isLog = state.projectConsoleTab !== "live-events";
    els.btnConsoleTabLog.classList.toggle("is-active", isLog);
    els.btnConsoleTabLog.setAttribute("aria-selected", String(isLog));
    els.btnConsoleTabEvents.classList.toggle("is-active", !isLog);
    els.btnConsoleTabEvents.setAttribute("aria-selected", String(!isLog));

    els.projectRunnerLogView.classList.toggle("hidden", !isLog);
    els.projectLiveEventsView.classList.toggle("hidden", isLog);

    const dto = state.selectedProjectDetail;
    if (!dto) {
      els.projectConsoleMeta.textContent = "";
      return;
    }

    if (isLog) {
      const logPath =
        typeof dto.runner_log_path === "string" ? dto.runner_log_path.trim() : "";
      const updated =
        typeof dto.runner_log_updated_at === "string"
          ? formatGeneratedAt(dto.runner_log_updated_at)
          : "";
      if (logPath && updated) {
        els.projectConsoleMeta.textContent = logPath + " • " + updated;
      } else if (logPath) {
        els.projectConsoleMeta.textContent = logPath;
      } else {
        els.projectConsoleMeta.textContent = "vergil-runner.log yok";
      }
    } else {
      const count =
        dto.detail && Array.isArray(dto.detail.live_events)
          ? dto.detail.live_events.length
          : 0;
      els.projectConsoleMeta.textContent = String(count) + " olay";
    }
  }

  function renderProjectDetail() {
    const dto = state.selectedProjectDetail;
    const slug = state.selectedProjectSlug;

    if (!slug || !dto || !dto.detail) {
      els.projectDetailEmpty.classList.remove("hidden");
      els.projectDetailSurface.classList.add("hidden");
      return;
    }

    const detail = dto.detail;
    els.projectDetailEmpty.classList.add("hidden");
    els.projectDetailSurface.classList.remove("hidden");

    // 1. Header
    els.projectDetailName.textContent = detail.name || detail.slug;
    const stateInfo = formatProjectState(detail.state);
    els.projectDetailStateBadge.className = "project-state-badge " + stateInfo.tone;
    els.projectDetailStateText.textContent = stateInfo.label;
    els.btnProjectDetailRefresh.disabled =
      state.busy.projectsPoll || state.busy.projectAction;

    // 2. Meta items (adapter/agent, live PID, git branch + dirty, active story)
    els.projectDetailMeta.replaceChildren();
    const metaItems = [];
    const agentName =
      (detail.detected_agent && String(detail.detected_agent).trim()) ||
      (detail.agent_adapter && String(detail.agent_adapter).trim()) ||
      (detail.tier && String(detail.tier).trim());
    if (agentName) {
      metaItems.push({ label: "Ajan", value: agentName, mono: false });
    }
    if (detail.runner && detail.runner.pid_alive && detail.runner.pid) {
      metaItems.push({
        label: "PID",
        value: String(detail.runner.pid),
        mono: true,
      });
    }
    if (detail.git && detail.git.branch) {
      const dirty = Number(detail.git.dirty_count) || 0;
      const gitVal =
        dirty > 0
          ? detail.git.branch + " (+" + String(dirty) + " değişiklik)"
          : detail.git.branch + " (temiz)";
      metaItems.push({ label: "Dal", value: gitVal, mono: true });
    }
    if (detail.runner && detail.runner.active_story) {
      metaItems.push({
        label: "Görev",
        value: String(detail.runner.active_story),
        mono: true,
      });
    }

    metaItems.forEach(function (entry) {
      const wrap = document.createElement("span");
      wrap.className = "project-meta-item";

      const lbl = document.createElement("span");
      lbl.className = "project-meta-label";
      lbl.textContent = entry.label + ":";

      const val = document.createElement("span");
      val.className = entry.mono ? "project-meta-val mono" : "project-meta-val";
      val.textContent = entry.value;

      wrap.appendChild(lbl);
      wrap.appendChild(val);
      els.projectDetailMeta.appendChild(wrap);
    });

    // 3. Pending / Changed .vergil.yaml approval notice
    const approvalStatus =
      typeof dto.approval_status === "string" ? dto.approval_status.trim() : "";
    if (approvalStatus === "pending" || approvalStatus === "changed") {
      els.projectApprovalText.textContent =
        approvalStatus === "changed"
          ? ".vergil.yaml başlatma komutu değişti; yerel veya uzaktan başlatmak için yeniden onaylayın."
          : ".vergil.yaml başlatma komutu onay bekliyor.";
      els.projectApprovalStrip.classList.remove("hidden");
    } else {
      els.projectApprovalText.textContent = "";
      els.projectApprovalStrip.classList.add("hidden");
    }

    // 4. Control bar
    const actionBusy = state.busy.projectAction;
    const canStart = Boolean(detail.can_start);
    const canSoftStop = Boolean(detail.can_soft_stop);
    const canCancelSoftStop = Boolean(detail.can_cancel_soft_stop);
    const canHardStop = Boolean(detail.can_hard_stop);

    els.btnProjStart.classList.toggle("hidden", !canStart);
    els.btnProjStart.disabled = actionBusy || !canStart;

    els.btnProjSoftStop.classList.toggle("hidden", !canSoftStop);
    els.btnProjSoftStop.disabled = actionBusy || !canSoftStop;

    els.btnProjCancelStop.classList.toggle("hidden", !canCancelSoftStop);
    els.btnProjCancelStop.disabled = actionBusy || !canCancelSoftStop;

    els.btnProjHardStop.classList.toggle("hidden", !canHardStop);
    els.btnProjHardStop.disabled = actionBusy || !canHardStop;

    const anyAction = canStart || canSoftStop || canCancelSoftStop || canHardStop;
    if (!anyAction) {
      els.projectControlHint.classList.remove("hidden");
      if (approvalStatus === "pending" || approvalStatus === "changed") {
        els.projectControlHint.textContent =
          "Başlatmak için yukarıdan komut onayını tamamlayın.";
      } else if (!dto.has_configured_runner) {
        els.projectControlHint.textContent =
          "Bu proje için yapılandırılmış bir başlatıcı yok.";
      } else if (
        detail.runner &&
        detail.runner.stop_md_exists &&
        !detail.runner.stop_md_remote
      ) {
        els.projectControlHint.textContent =
          "Manuel STOP.md dosyası başlatmayı engelliyor.";
      } else {
        els.projectControlHint.textContent = "Şu an kullanılabilir aksiyon yok.";
      }
    } else {
      els.projectControlHint.classList.add("hidden");
      els.projectControlHint.textContent = "";
    }

    // Inline force-stop confirmation bar
    if (!canHardStop || state.forceConfirmSlug !== detail.slug) {
      state.forceConfirmSlug = null;
      els.projectForceConfirm.classList.add("hidden");
    } else {
      const pidSuffix =
        detail.runner && detail.runner.pid
          ? " (PID " + String(detail.runner.pid) + ")"
          : "";
      els.projectForceConfirmText.textContent =
        "'" +
        detail.slug +
        "' sürecini" +
        pidSuffix +
        " anında sonlandırmak istediğinizden emin misiniz?";
      els.btnProjForceConfirm.disabled = actionBusy;
      els.btnProjForceCancel.disabled = actionBusy;
      els.projectForceConfirm.classList.remove("hidden");
    }

    // 5. Agent metrics (max 4) & progress bar
    const progress = detail.progress;
    const hasProgress =
      progress && typeof progress.total === "number" && progress.total > 0;
    if (hasProgress) {
      const done = Math.max(0, Number(progress.done) || 0);
      const total = Math.max(1, Number(progress.total) || 1);
      const pct = Math.min(100, Math.round((done / total) * 100));
      els.projectProgressLabel.textContent =
        (progress.label && String(progress.label).trim()) || "İlerleme";
      els.projectProgressRatio.textContent =
        String(done) + "/" + String(total) + " (" + String(pct) + "%)";
      els.projectProgressFill.style.width = String(pct) + "%";
      els.projectProgressRow.classList.remove("hidden");
    } else {
      els.projectProgressRow.classList.add("hidden");
      els.projectProgressFill.style.width = "0%";
    }

    const metrics = Array.isArray(detail.agent_metrics)
      ? detail.agent_metrics.slice(0, 4)
      : [];
    els.projectMetricsList.replaceChildren();
    if (metrics.length > 0) {
      metrics.forEach(function (metric) {
        const item = document.createElement("div");
        item.className = "project-metric-item";

        const dt = document.createElement("dt");
        dt.className = "project-metric-label";
        dt.textContent =
          metric && metric.label ? String(metric.label) : "Metrik";

        const dd = document.createElement("dd");
        const tone =
          metric && typeof metric.tone === "string" ? metric.tone.trim() : "";
        const toneClass =
          tone === "ok" ||
          tone === "warn" ||
          tone === "danger" ||
          tone === "accent" ||
          tone === "muted"
            ? " tone-" + tone
            : "";
        dd.className = "project-metric-value mono" + toneClass;
        dd.textContent =
          metric && metric.value !== undefined && metric.value !== null
            ? String(metric.value)
            : "—";

        item.appendChild(dt);
        item.appendChild(dd);
        els.projectMetricsList.appendChild(item);
      });
      els.projectMetricsList.classList.remove("hidden");
    } else {
      els.projectMetricsList.classList.add("hidden");
    }

    els.projectMetricsBlock.classList.toggle(
      "hidden",
      !hasProgress && metrics.length === 0
    );

    // 6. Console: Runner Logu + Canlı Olaylar
    const logLines = Array.isArray(dto.runner_log_lines)
      ? dto.runner_log_lines
      : [];
    if (logLines.length > 0) {
      els.projectRunnerLogEmpty.classList.add("hidden");
      els.projectRunnerLogPre.classList.remove("hidden");
      els.projectRunnerLogPre.textContent = logLines.join("\n");
    } else {
      els.projectRunnerLogPre.textContent = "";
      els.projectRunnerLogPre.classList.add("hidden");
      els.projectRunnerLogEmpty.textContent = dto.runner_log_path
        ? "Runner log dosyası boş."
        : "Runner log dosyası bulunamadı.";
      els.projectRunnerLogEmpty.classList.remove("hidden");
    }

    const events = Array.isArray(detail.live_events) ? detail.live_events : [];
    els.projectLiveEventsList.replaceChildren();
    if (events.length > 0) {
      els.projectLiveEventsEmpty.classList.add("hidden");
      els.projectLiveEventsList.classList.remove("hidden");
      events.forEach(function (ev) {
        const li = document.createElement("li");
        li.className = "console-event-row mono";

        const timeEl = document.createElement("span");
        timeEl.className = "console-event-time";
        timeEl.textContent = ev && ev.time ? String(ev.time) : "--:--";

        const kindRaw = ev && ev.kind ? String(ev.kind).trim() : "event";
        const kindEl = document.createElement("span");
        const kindCls =
          kindRaw === "error"
            ? " is-error"
            : kindRaw === "tool"
              ? " is-tool"
              : "";
        kindEl.className = "console-event-kind" + kindCls;
        kindEl.textContent = "[" + kindRaw + "]";

        const textEl = document.createElement("span");
        textEl.className = "console-event-text";
        textEl.textContent = ev && ev.text ? String(ev.text) : "";

        li.appendChild(timeEl);
        li.appendChild(kindEl);
        li.appendChild(textEl);
        els.projectLiveEventsList.appendChild(li);
      });
    } else {
      els.projectLiveEventsList.classList.add("hidden");
      els.projectLiveEventsEmpty.classList.remove("hidden");
    }

    renderProjectConsoleTabs();
  }

  function renderProjectsView() {
    renderProjectsLiveIndicator();
    renderProjectsList();
    renderProjectDetail();
  }

  async function selectProject(slug) {
    if (!slug || slug === state.selectedProjectSlug) return;
    state.selectedProjectSlug = slug;
    state.forceConfirmSlug = null;
    state.selectedProjectDetail = null;
    renderProjectsView();
    await fetchSelectedProjectDetail(slug, false);
  }

  async function fetchSelectedProjectDetail(slug, silent) {
    if (!slug) {
      state.selectedProjectDetail = null;
      renderProjectDetail();
      return;
    }
    const reqId = ++state.projectDetailReqId;
    try {
      const dto = await invokeIpc("get_project_detail_local", { slug: slug });
      if (
        reqId !== state.projectDetailReqId ||
        slug !== state.selectedProjectSlug
      ) {
        return;
      }
      state.selectedProjectDetail = dto;
      renderProjectDetail();
    } catch (err) {
      if (reqId !== state.projectDetailReqId) {
        return;
      }
      if (!silent) {
        showToast(formatError(err), "error");
      }
    }
  }

  async function refreshProjectsView(options) {
    const opts = options || {};
    const forceOverview = Boolean(opts.forceOverview);
    const silent = Boolean(opts.silent);
    const reqId = ++state.projectsOverviewReqId;

    state.busy.projectsPoll = true;
    renderProjectsLiveIndicator();

    try {
      const overview = await invokeIpc("get_projects_overview", {
        forceRefresh: forceOverview,
      });
      if (reqId !== state.projectsOverviewReqId) {
        return;
      }
      const nextProjects =
        overview && Array.isArray(overview.projects) ? overview.projects : [];
      state.projects = nextProjects;
      state.projectsLoaded = true;
      state.projectsError = null;

      // Preserve current selection if still present; otherwise auto-select first project.
      const stillExists = nextProjects.some(function (p) {
        return p && p.slug === state.selectedProjectSlug;
      });
      if (!stillExists) {
        state.selectedProjectSlug =
          nextProjects.length > 0 && nextProjects[0].slug
            ? nextProjects[0].slug
            : null;
        state.selectedProjectDetail = null;
        state.forceConfirmSlug = null;
      }

      renderProjectsList();

      if (state.selectedProjectSlug) {
        await fetchSelectedProjectDetail(state.selectedProjectSlug, silent);
      } else {
        renderProjectDetail();
      }
    } catch (err) {
      if (reqId !== state.projectsOverviewReqId) {
        return;
      }
      const msg = formatError(err);
      state.projectsError = msg;
      renderProjectsList();
      if (!silent) {
        showToast(msg, "error");
      }
    } finally {
      if (reqId === state.projectsOverviewReqId) {
        state.busy.projectsPoll = false;
        renderProjectsView();
      }
    }
  }

  async function handleStartProjectLocal() {
    const slug = state.selectedProjectSlug;
    if (!slug || state.busy.projectAction) return;
    state.busy.projectAction = true;
    state.forceConfirmSlug = null;
    renderProjectDetail();

    try {
      const resp = await invokeIpc("start_project_local", { slug: slug });
      showToast(
        "'" + slug + "' başlatıldı (PID " + String(resp && resp.pid ? resp.pid : "?") + ").",
        "success"
      );
      await refreshProjectsView({ forceOverview: true, silent: true });
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.projectAction = false;
      renderProjectDetail();
    }
  }

  async function handleStopProjectLocal(mode, confirmSlug) {
    const slug = state.selectedProjectSlug;
    if (!slug || state.busy.projectAction) return;
    state.busy.projectAction = true;
    renderProjectDetail();

    try {
      const resp = await invokeIpc("stop_project_local", {
        slug: slug,
        mode: mode,
        confirmSlug: confirmSlug || null,
      });
      state.forceConfirmSlug = null;
      const msg =
        mode === "graceful"
          ? "'" + slug + "' için nazik durdurma istendi."
          : mode === "cancel_graceful"
            ? "'" + slug + "' nazik durdurma iptal edildi."
            : "'" + slug + "' süreci anında sonlandırıldı.";
      showToast(resp && resp.detail ? msg : msg, "success");
      await refreshProjectsView({ forceOverview: true, silent: true });
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.projectAction = false;
      renderProjectDetail();
    }
  }

  async function refreshAll(isInitial) {
    if (state.busy.refreshAll) return;
    state.busy.refreshAll = true;
    els.btnRefreshAll.disabled = true;
    els.btnRefreshLabel.textContent = "…";

    try {
      const tasks = [
        refreshAppState(),
        refreshP2pStatus(true),
        refreshCommandApprovals(true),
        refreshWatchRootSummaries({ silent: true }),
      ];
      if (!isInitial && state.activeTab === "projects") {
        tasks.push(refreshProjectsView({ forceOverview: true, silent: false }));
      }
      if (!isInitial && state.activeTab === "stats") {
        tasks.push(refreshStats(state.statsRange));
      }
      await Promise.all(tasks);

      if (isInitial) {
        switchTab("setup");
      }
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.refreshAll = false;
      els.btnRefreshAll.disabled = false;
      els.btnRefreshLabel.textContent = "Yenile";
    }
  }

  async function handleOpenLogFile() {
    els.btnOpenLog.disabled = true;
    try {
      await invokeIpc("open_log_file");
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      els.btnOpenLog.disabled = false;
    }
  }

  function bindElements() {
    els.serverStatusRow = document.getElementById("server-status-row");
    els.serverStatusText = document.getElementById("server-status-text");
    els.btnOpenLog = document.getElementById("btn-open-log");
    els.btnRefreshAll = document.getElementById("btn-refresh-all");
    els.btnRefreshLabel = document.getElementById("btn-refresh-label");

    els.serverErrorBanner = document.getElementById("server-error-banner");
    els.serverErrorText = document.getElementById("server-error-text");
    els.toastBanner = document.getElementById("toast-banner");
    els.toastText = document.getElementById("toast-text");
    els.btnToastClose = document.getElementById("btn-toast-close");

    els.tabBtnSetup = document.getElementById("tab-btn-setup");
    els.tabBtnProjects = document.getElementById("tab-btn-projects");
    els.tabBtnStats = document.getElementById("tab-btn-stats");
    els.tabBtnSettings = document.getElementById("tab-btn-settings");
    els.panelSetup = document.getElementById("panel-setup");
    els.panelProjects = document.getElementById("panel-projects");
    els.panelStats = document.getElementById("panel-stats");
    els.panelSettings = document.getElementById("panel-settings");

    // Projeler
    els.projectsCount = document.getElementById("projects-count");
    els.projectsLiveIndicator = document.getElementById("projects-live-indicator");
    els.projectsErrorBanner = document.getElementById("projects-error-banner");
    els.projectsErrorText = document.getElementById("projects-error-text");
    els.projectsEmpty = document.getElementById("projects-empty");
    els.btnProjectsGoSetup = document.getElementById("btn-projects-go-setup");
    els.projectsList = document.getElementById("projects-list");

    els.projectDetailEmpty = document.getElementById("project-detail-empty");
    els.projectDetailSurface = document.getElementById("project-detail-surface");
    els.projectDetailName = document.getElementById("project-detail-name");
    els.projectDetailStateBadge = document.getElementById("project-detail-state-badge");
    els.projectDetailStateText = document.getElementById("project-detail-state-text");
    els.btnProjectDetailRefresh = document.getElementById("btn-project-detail-refresh");
    els.projectDetailMeta = document.getElementById("project-detail-meta");

    els.projectApprovalStrip = document.getElementById("project-approval-strip");
    els.projectApprovalText = document.getElementById("project-approval-text");
    els.btnProjectGoApprove = document.getElementById("btn-project-go-approve");

    els.btnProjStart = document.getElementById("btn-proj-start");
    els.btnProjSoftStop = document.getElementById("btn-proj-soft-stop");
    els.btnProjCancelStop = document.getElementById("btn-proj-cancel-stop");
    els.btnProjHardStop = document.getElementById("btn-proj-hard-stop");
    els.projectControlHint = document.getElementById("project-control-hint");

    els.projectForceConfirm = document.getElementById("project-force-confirm");
    els.projectForceConfirmText = document.getElementById("project-force-confirm-text");
    els.btnProjForceCancel = document.getElementById("btn-proj-force-cancel");
    els.btnProjForceConfirm = document.getElementById("btn-proj-force-confirm");

    els.projectMetricsBlock = document.getElementById("project-metrics-block");
    els.projectProgressRow = document.getElementById("project-progress-row");
    els.projectProgressLabel = document.getElementById("project-progress-label");
    els.projectProgressRatio = document.getElementById("project-progress-ratio");
    els.projectProgressFill = document.getElementById("project-progress-fill");
    els.projectMetricsList = document.getElementById("project-metrics-list");

    els.btnConsoleTabLog = document.getElementById("btn-console-tab-log");
    els.btnConsoleTabEvents = document.getElementById("btn-console-tab-events");
    els.projectConsoleMeta = document.getElementById("project-console-meta");
    els.projectRunnerLogView = document.getElementById("project-runner-log-view");
    els.projectRunnerLogEmpty = document.getElementById("project-runner-log-empty");
    els.projectRunnerLogPre = document.getElementById("project-runner-log-pre");
    els.projectLiveEventsView = document.getElementById("project-live-events-view");
    els.projectLiveEventsEmpty = document.getElementById("project-live-events-empty");
    els.projectLiveEventsList = document.getElementById("project-live-events-list");

    // Bağlantı & QR
    els.pendingApprovalsStrip = document.getElementById("pending-approvals-strip");
    els.pendingApprovalsText = document.getElementById("pending-approvals-text");
    els.btnReviewPendingApprovals = document.getElementById(
      "btn-review-pending-approvals"
    );
    els.quickRootsCount = document.getElementById("quick-roots-count");
    els.quickRootsEmpty = document.getElementById("quick-roots-empty");
    els.quickRootsList = document.getElementById("quick-roots-list");
    els.btnPickFolderMain = document.getElementById("btn-pick-folder-main");
    els.copyAgentPromptButtons = Array.from(
      document.querySelectorAll("[data-copy-agent-prompt]")
    );

    els.p2pPeersCount = document.getElementById("p2p-peers-count");
    els.p2pPeersEmpty = document.getElementById("p2p-peers-empty");
    els.p2pPeersList = document.getElementById("p2p-peers-list");
    els.btnP2pRefresh = document.getElementById("btn-p2p-refresh");

    els.p2pNodeId = document.getElementById("p2p-node-id");
    els.btnCopyNodeId = document.getElementById("btn-copy-node-id");
    els.p2pRelayStatus = document.getElementById("p2p-relay-status");
    els.btnIssueP2pQr = document.getElementById("btn-issue-p2p-qr");
    els.p2pQrActiveView = document.getElementById("p2p-qr-active-view");
    els.p2pQrSvgHost = document.getElementById("p2p-qr-svg-host");
    els.p2pQrCountdownValue = document.getElementById("p2p-qr-countdown-value");
    els.p2pQrProgressBar = document.getElementById("p2p-qr-progress-bar");
    els.p2pQrExpiredView = document.getElementById("p2p-qr-expired-view");

    // Projeler
    els.btnProjectsGoSetup.addEventListener("click", function () {
      switchTab("setup");
    });
    els.btnProjectDetailRefresh.addEventListener("click", function () {
      refreshProjectsView({ forceOverview: true, silent: false });
    });
    els.btnProjectGoApprove.addEventListener("click", function () {
      switchTab("settings");
      if (els.settingsApprovalsSection) {
        els.settingsApprovalsSection.scrollIntoView({
          behavior: "smooth",
          block: "start",
        });
      }
    });
    els.btnProjStart.addEventListener("click", handleStartProjectLocal);
    els.btnProjSoftStop.addEventListener("click", function () {
      handleStopProjectLocal("graceful", null);
    });
    els.btnProjCancelStop.addEventListener("click", function () {
      handleStopProjectLocal("cancel_graceful", null);
    });
    els.btnProjHardStop.addEventListener("click", function () {
      if (!state.selectedProjectSlug) return;
      state.forceConfirmSlug = state.selectedProjectSlug;
      renderProjectDetail();
    });
    els.btnProjForceCancel.addEventListener("click", function () {
      state.forceConfirmSlug = null;
      renderProjectDetail();
    });
    els.btnProjForceConfirm.addEventListener("click", function () {
      if (!state.selectedProjectSlug) return;
      handleStopProjectLocal("force", state.selectedProjectSlug);
    });
    els.btnConsoleTabLog.addEventListener("click", function () {
      state.projectConsoleTab = "runner-log";
      renderProjectConsoleTabs();
    });
    els.btnConsoleTabEvents.addEventListener("click", function () {
      state.projectConsoleTab = "live-events";
      renderProjectConsoleTabs();
    });

    // Zero idle background polling: pause immediately when window hides/blurs to hidden
    document.addEventListener("visibilitychange", function () {
      if (isProjectsPollingEligible()) {
        refreshProjectsView({ forceOverview: false, silent: true });
        syncProjectsPolling();
      } else {
        stopProjectsPolling();
      }
    });
    window.addEventListener("blur", function () {
      if (document.visibilityState !== "visible" || document.hidden) {
        stopProjectsPolling();
      }
    });
    window.addEventListener("pagehide", stopProjectsPolling);
    window.addEventListener("focus", function () {
      if (isProjectsPollingEligible()) {
        syncProjectsPolling();
      }
    });

    // İstatistikler
    els.statsRangeButtons = Array.from(
      document.querySelectorAll("[data-stats-range]")
    );
    els.statsStatusPill = document.getElementById("stats-status-pill");
    els.statsStatusText = document.getElementById("stats-status-text");
    els.statsErrorBanner = document.getElementById("stats-error-banner");
    els.statsErrorText = document.getElementById("stats-error-text");
    els.statsEmptyLine = document.getElementById("stats-empty-line");
    els.statsCardsGrid = document.getElementById("stats-cards-grid");
    els.statsFooter = document.getElementById("stats-footer");
    els.statsNoteText = document.getElementById("stats-note-text");
    els.statsUpdatedRow = document.getElementById("stats-updated-row");
    els.statsGeneratedAt = document.getElementById("stats-generated-at");

    // Ayarlar
    els.settingsForm = document.getElementById("settings-form");
    els.cfgAllowRemoteLogs = document.getElementById("cfg-allow-remote-logs");
    els.cfgAllowRemoteStart = document.getElementById("cfg-allow-remote-start");
    els.cfgAllowRemoteStop = document.getElementById("cfg-allow-remote-stop");
    els.cfgAutostart = document.getElementById("cfg-autostart");

    els.settingsRootsCount = document.getElementById("settings-roots-count");
    els.settingsRootsEmpty = document.getElementById("settings-roots-empty");
    els.settingsRootsList = document.getElementById("settings-roots-list");
    els.btnPickFolderSettings = document.getElementById("btn-pick-folder-settings");

    els.settingsApprovalsSection = document.getElementById(
      "settings-approvals-section"
    );
    els.cmdApprovalsCount = document.getElementById("cmd-approvals-count");
    els.cmdApprovalsEmpty = document.getElementById("cmd-approvals-empty");
    els.cmdApprovalsList = document.getElementById("cmd-approvals-list");
    els.btnCmdApprovalsRefresh = document.getElementById(
      "btn-cmd-approvals-refresh"
    );

    els.cfgDeepseekEnv = document.getElementById("cfg-deepseek-env");
    els.cfgWarnBalance = document.getElementById("cfg-warn-balance");
    els.cfgDangerBalance = document.getElementById("cfg-danger-balance");
    els.deepseekLedgerEmpty = document.getElementById("deepseek-ledger-empty");
    els.deepseekLedgerList = document.getElementById("deepseek-ledger-list");
    els.deepseekLedgerInput = document.getElementById("cfg-deepseek-ledger-input");
    els.btnAddDeepseekLedger = document.getElementById("btn-add-deepseek-ledger");

    els.settingsFeedback = document.getElementById("settings-feedback");
    els.btnResetSettings = document.getElementById("btn-reset-settings");
    els.btnSaveSettings = document.getElementById("btn-save-settings");
    els.configPathValue = document.getElementById("config-path-value");
  }

  function bindEvents() {
    els.btnOpenLog.addEventListener("click", handleOpenLogFile);
    els.btnRefreshAll.addEventListener("click", function () {
      refreshAll(false);
    });
    els.btnToastClose.addEventListener("click", hideToast);

    // Rail Navigation + Keyboard Arrows (Vertical & Horizontal)
    els.tabBtnSetup.addEventListener("click", function () {
      switchTab("setup");
    });
    els.tabBtnProjects.addEventListener("click", function () {
      switchTab("projects");
    });
    els.tabBtnStats.addEventListener("click", function () {
      switchTab("stats");
    });
    els.tabBtnSettings.addEventListener("click", function () {
      switchTab("settings");
    });
    const tabEntries = [
      { name: "setup", btn: els.tabBtnSetup },
      { name: "projects", btn: els.tabBtnProjects },
      { name: "stats", btn: els.tabBtnStats },
      { name: "settings", btn: els.tabBtnSettings },
    ];
    tabEntries.forEach(function (entry, index) {
      entry.btn.addEventListener("keydown", function (event) {
        if (
          event.key === "ArrowDown" ||
          event.key === "ArrowRight" ||
          event.key === "ArrowUp" ||
          event.key === "ArrowLeft"
        ) {
          event.preventDefault();
          const delta =
            event.key === "ArrowDown" || event.key === "ArrowRight" ? 1 : -1;
          const nextIndex = (index + delta + tabEntries.length) % tabEntries.length;
          const nextEntry = tabEntries[nextIndex];
          switchTab(nextEntry.name);
          nextEntry.btn.focus();
        }
      });
    });

    // Bağlantı & QR
    els.btnReviewPendingApprovals.addEventListener("click", function () {
      switchTab("settings");
      if (els.settingsApprovalsSection) {
        els.settingsApprovalsSection.scrollIntoView({
          behavior: "smooth",
          block: "start",
        });
      }
    });
    els.btnPickFolderMain.addEventListener("click", function () {
      handlePickWatchFolder(true);
    });
    els.btnP2pRefresh.addEventListener("click", function () {
      refreshP2pStatus(false);
    });
    els.btnCopyNodeId.addEventListener("click", handleCopyNodeId);
    els.btnIssueP2pQr.addEventListener("click", handleIssueP2pQr);
    els.copyAgentPromptButtons.forEach(function (btn) {
      btn.addEventListener("click", function () {
        handleCopyAgentSetupPrompt(btn);
      });
    });

    // Projeler
    els.btnProjectsGoSetup.addEventListener("click", function () {
      switchTab("setup");
    });
    els.btnProjectDetailRefresh.addEventListener("click", function () {
      refreshProjectsView({ forceOverview: true, silent: false });
    });
    els.btnProjectGoApprove.addEventListener("click", function () {
      switchTab("settings");
      if (els.settingsApprovalsSection) {
        els.settingsApprovalsSection.scrollIntoView({
          behavior: "smooth",
          block: "start",
        });
      }
    });
    els.btnProjStart.addEventListener("click", handleStartProjectLocal);
    els.btnProjSoftStop.addEventListener("click", function () {
      handleStopProjectLocal("graceful", null);
    });
    els.btnProjCancelStop.addEventListener("click", function () {
      handleStopProjectLocal("cancel_graceful", null);
    });
    els.btnProjHardStop.addEventListener("click", function () {
      if (!state.selectedProjectSlug) return;
      state.forceConfirmSlug = state.selectedProjectSlug;
      renderProjectDetail();
    });
    els.btnProjForceCancel.addEventListener("click", function () {
      state.forceConfirmSlug = null;
      renderProjectDetail();
    });
    els.btnProjForceConfirm.addEventListener("click", function () {
      if (!state.selectedProjectSlug) return;
      handleStopProjectLocal("force", state.selectedProjectSlug);
    });
    els.btnConsoleTabLog.addEventListener("click", function () {
      state.projectConsoleTab = "runner-log";
      renderProjectConsoleTabs();
    });
    els.btnConsoleTabEvents.addEventListener("click", function () {
      state.projectConsoleTab = "live-events";
      renderProjectConsoleTabs();
    });

    // Zero idle background polling: pause immediately when window hides/blurs to hidden
    document.addEventListener("visibilitychange", function () {
      if (isProjectsPollingEligible()) {
        refreshProjectsView({ forceOverview: false, silent: true });
        syncProjectsPolling();
      } else {
        stopProjectsPolling();
      }
    });
    window.addEventListener("blur", function () {
      if (document.visibilityState !== "visible" || document.hidden) {
        stopProjectsPolling();
      }
    });
    window.addEventListener("pagehide", stopProjectsPolling);
    window.addEventListener("focus", function () {
      if (isProjectsPollingEligible()) {
        syncProjectsPolling();
      }
    });

    // İstatistikler
    els.statsRangeButtons.forEach(function (btn) {
      btn.addEventListener("click", function () {
        const range = btn.getAttribute("data-stats-range");
        if (VALID_STATS_RANGES.has(range)) {
          refreshStats(range);
        }
      });
    });

    // Ayarlar
    els.btnCmdApprovalsRefresh.addEventListener("click", function () {
      refreshCommandApprovals(false);
    });
    els.btnPickFolderSettings.addEventListener("click", function () {
      handlePickWatchFolder(false);
    });
    els.btnAddDeepseekLedger.addEventListener("click", function () {
      handleAddDeepseekLedgerPath();
    });
    els.deepseekLedgerInput.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        handleAddDeepseekLedgerPath();
      }
    });

    els.btnResetSettings.addEventListener("click", function () {
      if (state.appState) {
        populateSettingsForm(state.appState);
        setSettingsFeedback("", null);
        refreshWatchRootSummaries({ silent: true });
        showToast("Kaydedilmemiş değişiklikler geri alındı.", "info");
      }
    });

    els.settingsForm.addEventListener("submit", function (event) {
      event.preventDefault();
      if (els.deepseekLedgerInput.value.trim()) {
        handleAddDeepseekLedgerPath({ silent: true });
      }
      const input = buildSaveInputFromForm();
      saveSettingsPayload(input, {
        fromSettingsTab: true,
        successMessage: "Ayarlar kaydedildi ve P2P yapılandırması yenilendi.",
      });
    });
  }

  function init() {
    bindElements();
    bindEvents();

    if (!getInvoke()) {
      showToast(
        "Tauri IPC köprüsü bulunamadı. Bu arayüz Vergil masaüstü uygulaması içinde çalışmak üzere tasarlanmıştır.",
        "amber"
      );
      return;
    }

    refreshAll(true);
  }

  document.addEventListener("DOMContentLoaded", init);
})();
