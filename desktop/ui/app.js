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

  const state = {
    activeTab: "setup",
    appState: null,
    p2pStatus: null,
    qrRemainingSecs: 0,
    qrCountdownTimer: null,
    qrExpiredNotice: false,
    quickRoots: [],
    deepseekLedgerPaths: [],
    statsRange: "all",
    statsData: null,
    statsError: null,
    statsLoaded: false,
    statsRequestId: 0,
    toastTimer: null,
    busy: {
      refreshAll: false,
      save: false,
      p2pStatus: false,
      issueQr: false,
      stats: false,
    },
    revokingPeers: new Set(),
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
        text: "Bağlanıyor / Yerel Ağ",
        tone: "tone-amber",
        title: "Röle bağlantısı kuruluyor veya yalnızca yerel ağ aktif.",
      };
    }
    try {
      const parsed = new URL(raw);
      return {
        text: "Bağlı (" + parsed.host + ")",
        tone: "tone-green",
        title: raw,
      };
    } catch (_) {
      return { text: "Bağlı (" + raw + ")", tone: "tone-green", title: raw };
    }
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
      }, 4500);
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
          : "setup";

    const isSetup = state.activeTab === "setup";
    const isStats = state.activeTab === "stats";
    const isSettings = state.activeTab === "settings";

    els.tabBtnSetup.classList.toggle("is-active", isSetup);
    els.tabBtnSetup.setAttribute("aria-selected", String(isSetup));
    els.panelSetup.classList.toggle("hidden", !isSetup);

    els.tabBtnStats.classList.toggle("is-active", isStats);
    els.tabBtnStats.setAttribute("aria-selected", String(isStats));
    els.panelStats.classList.toggle("hidden", !isStats);

    els.tabBtnSettings.classList.toggle("is-active", isSettings);
    els.tabBtnSettings.setAttribute("aria-selected", String(isSettings));
    els.panelSettings.classList.toggle("hidden", !isSettings);

    if (isStats) {
      renderStats();
      if (!state.statsLoaded && !state.busy.stats) {
        refreshStats(state.statsRange);
      }
    }
  }

  function renderTopStatus() {
    const p2p = state.p2pStatus;
    const app = state.appState;

    if (!p2p && !app) {
      els.serverStatusBadge.className = "badge badge-muted";
      els.serverStatusText.textContent = "Yükleniyor…";
      els.serverErrorBanner.classList.add("hidden");
      return;
    }

    const running = p2p ? Boolean(p2p.running) : Boolean(app && app.p2p_running);
    const rawError =
      (p2p && p2p.server_error) || (app && app.server_error) || "";
    const trimmedError = String(rawError).trim();

    if (running) {
      els.serverStatusBadge.className = "badge badge-green";
      els.serverStatusText.textContent = "P2P Hazır";
      els.serverErrorBanner.classList.add("hidden");
      els.serverErrorText.textContent = "";
    } else if (trimmedError) {
      els.serverStatusBadge.className = "badge badge-red";
      els.serverStatusText.textContent =
        "Hata: " + summarizeError(trimmedError, 32);
      els.serverErrorText.textContent = trimmedError;
      els.serverErrorBanner.classList.remove("hidden");
    } else {
      els.serverStatusBadge.className = "badge badge-red";
      els.serverStatusText.textContent = "P2P Kapalı";
      els.serverErrorBanner.classList.add("hidden");
      els.serverErrorText.textContent = "";
    }
  }

  function renderQuickRoots() {
    const app = state.appState;
    const roots = state.quickRoots;

    els.quickRootsList.replaceChildren();
    if (roots.length === 0) {
      els.quickRootsEmpty.classList.remove("hidden");
    } else {
      els.quickRootsEmpty.classList.add("hidden");
      roots.forEach(function (path, index) {
        const li = document.createElement("li");
        li.className = "folder-chip";

        const span = document.createElement("span");
        span.className = "folder-chip-path";
        span.textContent = path;

        const removeBtn = document.createElement("button");
        removeBtn.type = "button";
        removeBtn.className = "btn btn-ghost btn-sm";
        removeBtn.textContent = "Kaldır";
        removeBtn.addEventListener("click", function () {
          state.quickRoots.splice(index, 1);
          renderQuickRoots();
          renderSettingsRootsEditor(state.quickRoots);
        });

        li.appendChild(span);
        li.appendChild(removeBtn);
        els.quickRootsList.appendChild(li);
      });
    }

    if (!app || !app.configured) {
      els.step1StatusBadge.className = "badge badge-amber";
      els.step1StatusBadge.textContent = "Kaydedilmedi";
    } else if (roots.length === 0) {
      els.step1StatusBadge.className = "badge badge-amber";
      els.step1StatusBadge.textContent = "Klasör Ekleyin";
    } else {
      els.step1StatusBadge.className = "badge badge-green";
      els.step1StatusBadge.textContent =
        "Kayıtlı (" + String(roots.length) + " klasör)";
    }
  }

  function stopQrCountdown(options) {
    const markExpired = Boolean(options && options.expired);
    if (state.qrCountdownTimer) {
      clearInterval(state.qrCountdownTimer);
      state.qrCountdownTimer = null;
    }
    state.qrRemainingSecs = 0;
    state.qrExpiredNotice = markExpired;
    els.p2pQrSvgHost.replaceChildren();
    els.p2pQrActiveView.classList.add("hidden");
    els.p2pQrCountdownBadge.classList.add("hidden");
    els.p2pQrExpiredView.classList.toggle("hidden", !markExpired);
  }

  function updateQrCountdownUi() {
    const formatted = formatCountdown(state.qrRemainingSecs);
    els.p2pQrCountdownValue.textContent = formatted;
    els.p2pQrCountdownHint.textContent =
      "Tek kullanımlık eşleştirme kodu — " +
      formatted +
      " sonra otomatik geçersiz olur.";
  }

  function startQrCountdown(svgNode, ttlSecs) {
    if (state.qrCountdownTimer) {
      clearInterval(state.qrCountdownTimer);
      state.qrCountdownTimer = null;
    }
    state.qrExpiredNotice = false;
    state.qrRemainingSecs = Math.max(1, Math.floor(Number(ttlSecs) || DEFAULT_QR_TTL_SECS));

    els.p2pQrSvgHost.replaceChildren(svgNode);
    els.p2pQrExpiredView.classList.add("hidden");
    els.p2pQrActiveView.classList.remove("hidden");
    els.p2pQrCountdownBadge.classList.remove("hidden");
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
      els.p2pStatusBadge.className = "badge badge-muted";
      els.p2pStatusText.textContent = state.busy.p2pStatus
        ? "Kontrol ediliyor…"
        : "Bilinmiyor";
      els.p2pNodeId.textContent = "—";
      els.p2pNodeId.removeAttribute("title");
      els.btnCopyNodeId.disabled = true;
      els.p2pRelayStatus.className = "kv-value tone-muted";
      els.p2pRelayStatus.textContent = "—";
      els.p2pRelayStatus.removeAttribute("title");
      els.btnIssueP2pQr.disabled = true;
      renderAuthorizedPeers([]);
      return;
    }

    const running = Boolean(p2p.running);
    const fullNodeId =
      typeof p2p.node_id === "string" ? p2p.node_id.trim() : "";

    if (running) {
      els.p2pStatusBadge.className = "badge badge-green";
      els.p2pStatusText.textContent = "P2P Hazır";
    } else if (p2p.server_error && String(p2p.server_error).trim()) {
      els.p2pStatusBadge.className = "badge badge-red";
      els.p2pStatusText.textContent = "P2P Hatası";
    } else {
      els.p2pStatusBadge.className = "badge badge-red";
      els.p2pStatusText.textContent = "P2P Kapalı";
    }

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
    els.p2pRelayStatus.className = "kv-value " + relay.tone;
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
    els.p2pPeersCountBadge.textContent = String(list.length) + " cihaz";
    els.p2pPeersCountBadge.className =
      list.length > 0 ? "badge badge-green" : "badge badge-muted";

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
      li.className = "peer-item";

      const info = document.createElement("div");
      info.className = "peer-info";

      const nameEl = document.createElement("span");
      nameEl.className = "peer-name";
      nameEl.textContent = deviceName;

      const metaEl = document.createElement("div");
      metaEl.className = "peer-meta";

      const idEl = document.createElement("code");
      idEl.className = "peer-id-code";
      idEl.textContent = shortenId(peerId);
      if (peerId) {
        idEl.title = peerId;
      }

      const seenEl = document.createElement("span");
      seenEl.textContent = "Son görülme: " + formatLastSeen(peer && peer.last_seen_unix_ms);

      metaEl.appendChild(idEl);
      metaEl.appendChild(seenEl);

      info.appendChild(nameEl);
      info.appendChild(metaEl);

      const revokeBtn = document.createElement("button");
      revokeBtn.type = "button";
      revokeBtn.className = "btn btn-danger-outline btn-sm";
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
      showToast("Node ID panoya kopyalandı.", "success");
    } else {
      showToast("Node ID panoya kopyalanamadı.", "error");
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
      showToast(
        "Tek kullanımlık eşleştirme QR kodu üretildi (2 dk geçerli).",
        "success"
      );
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.issueQr = false;
      els.btnIssueP2pQr.textContent = "Yeni Eşleştirme QR'ı Üret (2 dk)";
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
        "'" + deviceName + "' cihazının erişim yetkisi kaldırıldı.",
        "success"
      );
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.revokingPeers.delete(peerId);
      renderP2pStatus();
    }
  }

  function createRootEditorRow(initialValue) {
    const row = document.createElement("div");
    row.className = "root-editor-row";

    const input = document.createElement("input");
    input.type = "text";
    input.className = "input mono";
    input.placeholder = "Örn: C:\\Projects";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.value = initialValue || "";

    input.addEventListener("paste", function (event) {
      const text =
        event.clipboardData && typeof event.clipboardData.getData === "function"
          ? event.clipboardData.getData("text")
          : "";
      if (!text || !text.includes("\n")) {
        return;
      }
      const lines = text
        .split(/\r?\n/)
        .map(function (line) {
          return line.trim();
        })
        .filter(Boolean);
      if (lines.length <= 1) {
        return;
      }
      event.preventDefault();
      input.value = lines[0];
      let anchor = row;
      for (let i = 1; i < lines.length; i += 1) {
        const nextRow = createRootEditorRow(lines[i]);
        anchor.after(nextRow);
        anchor = nextRow;
      }
    });

    const removeBtn = document.createElement("button");
    removeBtn.type = "button";
    removeBtn.className = "btn btn-ghost btn-sm";
    removeBtn.textContent = "Sil";
    removeBtn.addEventListener("click", function () {
      row.remove();
      if (els.settingsRootsList.children.length === 0) {
        els.settingsRootsList.appendChild(createRootEditorRow(""));
      }
    });

    row.appendChild(input);
    row.appendChild(removeBtn);
    return row;
  }

  function renderSettingsRootsEditor(roots) {
    els.settingsRootsList.replaceChildren();
    const items = Array.isArray(roots) && roots.length > 0 ? roots : [""];
    items.forEach(function (rootPath) {
      els.settingsRootsList.appendChild(createRootEditorRow(rootPath));
    });
  }

  function collectSettingsRoots() {
    const inputs = els.settingsRootsList.querySelectorAll("input");
    const roots = [];
    for (let i = 0; i < inputs.length; i += 1) {
      const val = inputs[i].value.trim();
      if (val) {
        roots.push(val);
      }
    }
    return roots;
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
      li.className = "folder-chip";

      const span = document.createElement("span");
      span.className = "folder-chip-path";
      span.textContent = entryPath;

      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "btn btn-ghost btn-sm";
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
    const mods = cfg.modules || {};

    els.cfgAutostart.checked = Boolean(app.autostart_enabled);
    els.cfgAllowRemoteStop.checked = Boolean(cfg.allow_remote_stop);
    els.cfgAllowRemoteStart.checked = Boolean(cfg.allow_remote_start);

    els.modGit.checked = Boolean(mods.git);
    els.modBmad.checked = Boolean(mods.bmad);
    els.modRalph.checked = Boolean(mods.ralph);
    els.modAgyUsage.checked = Boolean(mods.agy_usage);
    els.modDeepseekBalance.checked = Boolean(mods.deepseek_balance);
    els.modAntigravityStats.checked = Boolean(mods.antigravity_stats);

    els.cfgDeepseekEnv.value = cfg.deepseek_api_key_env || "DEEPSEEK_API_KEY";
    els.cfgWarnBalance.value =
      typeof cfg.warn_balance_usd === "number" ? String(cfg.warn_balance_usd) : "1.5";
    els.cfgDangerBalance.value =
      typeof cfg.danger_balance_usd === "number" ? String(cfg.danger_balance_usd) : "0.5";

    const ledgerPaths = Array.isArray(cfg.deepseek_usage_ledger_paths)
      ? cfg.deepseek_usage_ledger_paths.slice()
      : [];
    state.deepseekLedgerPaths = ledgerPaths;
    els.deepseekLedgerInput.value = "";
    renderDeepseekLedgerPaths();

    const roots = Array.isArray(cfg.watch_roots) ? cfg.watch_roots.slice() : [];
    state.quickRoots = roots.slice();
    renderQuickRoots();
    renderSettingsRootsEditor(roots);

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
        : collectSettingsRoots();

    const warnRaw = els.cfgWarnBalance.value.trim();
    const dangerRaw = els.cfgDangerBalance.value.trim();
    const warnBalance = warnRaw === "" ? NaN : Number(warnRaw);
    const dangerBalance = dangerRaw === "" ? NaN : Number(dangerRaw);

    return {
      allow_remote_stop: Boolean(els.cfgAllowRemoteStop.checked),
      allow_remote_start: Boolean(els.cfgAllowRemoteStart.checked),
      watch_roots: watchRoots,
      modules: {
        git: Boolean(els.modGit.checked),
        bmad: Boolean(els.modBmad.checked),
        ralph: Boolean(els.modRalph.checked),
        agy_usage: Boolean(els.modAgyUsage.checked),
        deepseek_balance: Boolean(els.modDeepseekBalance.checked),
        antigravity_stats: Boolean(els.modAntigravityStats.checked),
      },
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
    els.btnQuickSave.disabled = true;
    if (fromSettingsTab) {
      setSettingsFeedback("", null);
    }

    try {
      const updatedState = await invokeIpc("save_settings", { input: input });
      state.appState = updatedState;
      state.statsLoaded = false;
      populateSettingsForm(updatedState);
      await refreshP2pStatus(true);
      renderTopStatus();

      if (fromSettingsTab) {
        setSettingsFeedback(successMessage, "success");
      }
      showToast(successMessage, "success");
    } catch (err) {
      const msg = formatError(err);
      if (fromSettingsTab) {
        setSettingsFeedback(msg, "error");
      }
      showToast(msg, "error");
    } finally {
      state.busy.save = false;
      els.btnSaveSettings.disabled = false;
      els.btnSaveSettings.textContent = "Ayarları Kaydet";
      els.btnQuickSave.disabled = false;
    }
  }

  async function refreshAppState() {
    const appState = await invokeIpc("get_app_state");
    state.appState = appState;
    renderTopStatus();
    populateSettingsForm(appState);
  }

  async function refreshP2pStatus(silent) {
    if (state.busy.p2pStatus) return;
    state.busy.p2pStatus = true;
    els.btnP2pRefresh.disabled = true;
    els.btnP2pRefresh.textContent = "Kontrol…";
    renderP2pStatus();

    try {
      const status = await invokeIpc("get_p2p_status");
      state.p2pStatus = status;
      renderTopStatus();
      renderP2pStatus();
    } catch (err) {
      if (!silent) {
        showToast(formatError(err), "error");
      }
    } finally {
      state.busy.p2pStatus = false;
      els.btnP2pRefresh.disabled = false;
      els.btnP2pRefresh.textContent = "Durumu Yenile";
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
      els.statsStatusBadge.className = "badge badge-blue";
      els.statsStatusText.textContent = "Yükleniyor…";
      return;
    }
    if (state.statsError) {
      els.statsStatusBadge.className = "badge badge-red";
      els.statsStatusText.textContent = "Yükleme Hatası";
      return;
    }
    if (state.statsData) {
      els.statsStatusBadge.className = "badge badge-green";
      els.statsStatusText.textContent = "Güncel";
      return;
    }
    els.statsStatusBadge.className = "badge badge-muted";
    els.statsStatusText.textContent = "Hazır";
  }

  function createStatsCardElement(card) {
    const article = document.createElement("article");
    article.className = "card stats-card";
    if (card && typeof card.id === "string" && card.id.trim()) {
      article.setAttribute("data-card-id", card.id.trim());
    }

    const header = document.createElement("div");
    header.className = "card-header stats-card-header";

    const title = document.createElement("h2");
    title.textContent =
      card && typeof card.title === "string" && card.title.trim()
        ? card.title.trim()
        : "İstatistik";
    header.appendChild(title);

    const badges = document.createElement("div");
    badges.className = "stats-card-badges";

    if (
      card &&
      card.badge !== null &&
      card.badge !== undefined &&
      String(card.badge).trim() !== ""
    ) {
      const badgeEl = document.createElement("span");
      badgeEl.className = "badge badge-blue";
      badgeEl.textContent = String(card.badge).trim();
      badges.appendChild(badgeEl);
    }

    if (card && Boolean(card.stale)) {
      const staleEl = document.createElement("span");
      staleEl.className = "badge badge-amber";
      staleEl.textContent = "Eski Veri";
      badges.appendChild(staleEl);
    }

    if (badges.childNodes.length > 0) {
      header.appendChild(badges);
    }

    article.appendChild(header);

    const body = document.createElement("div");
    body.className = "card-body stats-card-body";

    const rows = card && Array.isArray(card.rows) ? card.rows : [];
    if (rows.length === 0) {
      const emptyMsg = document.createElement("p");
      emptyMsg.className = "stats-card-empty";
      emptyMsg.textContent = "Gösterilecek satır yok.";
      body.appendChild(emptyMsg);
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

      body.appendChild(list);
    }

    article.appendChild(body);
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
        els.statsEmptyText.textContent = "İstatistikler yükleniyor…";
        els.statsEmptyCard.classList.remove("hidden");
      } else if (state.statsError) {
        els.statsEmptyCard.classList.add("hidden");
      } else {
        els.statsEmptyText.textContent = "İstatistik verisi bulunamadı.";
        els.statsEmptyCard.classList.remove("hidden");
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
      els.statsEmptyText.textContent = "İstatistik verisi bulunamadı.";
      els.statsEmptyCard.classList.remove("hidden");
    } else {
      els.statsEmptyCard.classList.add("hidden");
      cards.forEach(function (card) {
        els.statsCardsGrid.appendChild(createStatsCardElement(card));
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

  async function refreshAll(isInitial) {
    if (state.busy.refreshAll) return;
    state.busy.refreshAll = true;
    els.btnRefreshAll.disabled = true;
    els.btnRefreshAll.textContent = "Yenileniyor…";

    try {
      const tasks = [refreshAppState(), refreshP2pStatus(true)];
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
      els.btnRefreshAll.textContent = "Yenile";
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

  function handleQuickAddRoot() {
    const raw = els.quickRootInput.value.trim();
    if (!raw) {
      els.quickRootInput.focus();
      return;
    }
    if (!state.quickRoots.includes(raw)) {
      state.quickRoots.push(raw);
    }
    els.quickRootInput.value = "";
    renderQuickRoots();
    renderSettingsRootsEditor(state.quickRoots);
  }

  function bindElements() {
    els.serverStatusBadge = document.getElementById("server-status-badge");
    els.serverStatusText = document.getElementById("server-status-text");
    els.btnOpenLog = document.getElementById("btn-open-log");
    els.btnRefreshAll = document.getElementById("btn-refresh-all");

    els.serverErrorBanner = document.getElementById("server-error-banner");
    els.serverErrorText = document.getElementById("server-error-text");
    els.toastBanner = document.getElementById("toast-banner");
    els.toastText = document.getElementById("toast-text");
    els.btnToastClose = document.getElementById("btn-toast-close");

    els.tabBtnSetup = document.getElementById("tab-btn-setup");
    els.tabBtnStats = document.getElementById("tab-btn-stats");
    els.tabBtnSettings = document.getElementById("tab-btn-settings");
    els.panelSetup = document.getElementById("panel-setup");
    els.panelStats = document.getElementById("panel-stats");
    els.panelSettings = document.getElementById("panel-settings");

    // Stats Tab
    els.statsRangeButtons = Array.from(
      document.querySelectorAll("[data-stats-range]")
    );
    els.statsStatusBadge = document.getElementById("stats-status-badge");
    els.statsStatusText = document.getElementById("stats-status-text");
    els.statsErrorBanner = document.getElementById("stats-error-banner");
    els.statsErrorText = document.getElementById("stats-error-text");
    els.statsEmptyCard = document.getElementById("stats-empty-card");
    els.statsEmptyText = document.getElementById("stats-empty-text");
    els.statsCardsGrid = document.getElementById("stats-cards-grid");
    els.statsFooter = document.getElementById("stats-footer");
    els.statsNoteText = document.getElementById("stats-note-text");
    els.statsUpdatedRow = document.getElementById("stats-updated-row");
    els.statsGeneratedAt = document.getElementById("stats-generated-at");

    // Step 1
    els.step1StatusBadge = document.getElementById("step1-status-badge");
    els.quickRootsEmpty = document.getElementById("quick-roots-empty");
    els.quickRootsList = document.getElementById("quick-roots-list");
    els.quickRootInput = document.getElementById("quick-root-input");
    els.btnQuickAddRoot = document.getElementById("btn-quick-add-root");
    els.btnQuickSave = document.getElementById("btn-quick-save");
    els.btnGotoSettingsRoots = document.getElementById("btn-goto-settings-roots");

    // Step 2: P2P & Authorized Peers
    els.p2pStatusBadge = document.getElementById("p2p-status-badge");
    els.p2pStatusText = document.getElementById("p2p-status-text");
    els.btnP2pRefresh = document.getElementById("btn-p2p-refresh");
    els.p2pNodeId = document.getElementById("p2p-node-id");
    els.btnCopyNodeId = document.getElementById("btn-copy-node-id");
    els.p2pRelayStatus = document.getElementById("p2p-relay-status");
    els.btnIssueP2pQr = document.getElementById("btn-issue-p2p-qr");
    els.p2pQrCountdownBadge = document.getElementById("p2p-qr-countdown-badge");
    els.p2pQrCountdownValue = document.getElementById("p2p-qr-countdown-value");
    els.p2pQrActiveView = document.getElementById("p2p-qr-active-view");
    els.p2pQrSvgHost = document.getElementById("p2p-qr-svg-host");
    els.p2pQrCountdownHint = document.getElementById("p2p-qr-countdown-hint");
    els.p2pQrExpiredView = document.getElementById("p2p-qr-expired-view");
    els.p2pPeersCountBadge = document.getElementById("p2p-peers-count-badge");
    els.p2pPeersEmpty = document.getElementById("p2p-peers-empty");
    els.p2pPeersList = document.getElementById("p2p-peers-list");

    // Settings Form
    els.settingsForm = document.getElementById("settings-form");
    els.cfgAutostart = document.getElementById("cfg-autostart");

    els.settingsRootsCard = document.getElementById("settings-roots-card");
    els.settingsRootsList = document.getElementById("settings-roots-list");
    els.btnAddRootRow = document.getElementById("btn-add-root-row");

    els.cfgAllowRemoteStop = document.getElementById("cfg-allow-remote-stop");
    els.cfgAllowRemoteStart = document.getElementById("cfg-allow-remote-start");

    els.modGit = document.getElementById("mod-git");
    els.modBmad = document.getElementById("mod-bmad");
    els.modRalph = document.getElementById("mod-ralph");
    els.modAgyUsage = document.getElementById("mod-agy-usage");
    els.modDeepseekBalance = document.getElementById("mod-deepseek-balance");
    els.modAntigravityStats = document.getElementById("mod-antigravity-stats");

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

    // Tabs + keyboard navigation
    els.tabBtnSetup.addEventListener("click", function () {
      switchTab("setup");
    });
    els.tabBtnStats.addEventListener("click", function () {
      switchTab("stats");
    });
    els.tabBtnSettings.addEventListener("click", function () {
      switchTab("settings");
    });
    const tabEntries = [
      { name: "setup", btn: els.tabBtnSetup },
      { name: "stats", btn: els.tabBtnStats },
      { name: "settings", btn: els.tabBtnSettings },
    ];
    tabEntries.forEach(function (entry, index) {
      entry.btn.addEventListener("keydown", function (event) {
        if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
          event.preventDefault();
          const delta = event.key === "ArrowRight" ? 1 : -1;
          const nextIndex = (index + delta + tabEntries.length) % tabEntries.length;
          const nextEntry = tabEntries[nextIndex];
          switchTab(nextEntry.name);
          nextEntry.btn.focus();
        }
      });
    });

    // Stats range buttons
    els.statsRangeButtons.forEach(function (btn) {
      btn.addEventListener("click", function () {
        const range = btn.getAttribute("data-stats-range");
        if (VALID_STATS_RANGES.has(range)) {
          refreshStats(range);
        }
      });
    });

    // Step 1
    els.btnQuickAddRoot.addEventListener("click", handleQuickAddRoot);
    els.quickRootInput.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        handleQuickAddRoot();
      }
    });
    els.btnQuickSave.addEventListener("click", function () {
      const pending = els.quickRootInput.value.trim();
      if (pending) {
        handleQuickAddRoot();
      }
      const input = buildSaveInputFromForm({ watch_roots: state.quickRoots });
      saveSettingsPayload(input, {
        fromSettingsTab: false,
        successMessage: "Proje klasörleri kaydedildi ve P2P durumu güncellendi.",
      });
    });
    els.btnGotoSettingsRoots.addEventListener("click", function () {
      switchTab("settings");
      els.settingsRootsCard.scrollIntoView({ behavior: "smooth", block: "start" });
    });

    // Step 2: P2P
    els.btnP2pRefresh.addEventListener("click", function () {
      refreshP2pStatus(false);
    });
    els.btnCopyNodeId.addEventListener("click", handleCopyNodeId);
    els.btnIssueP2pQr.addEventListener("click", handleIssueP2pQr);

    // Settings
    els.btnAddRootRow.addEventListener("click", function () {
      const newRow = createRootEditorRow("");
      els.settingsRootsList.appendChild(newRow);
      const input = newRow.querySelector("input");
      if (input) input.focus();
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
