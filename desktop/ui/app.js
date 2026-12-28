"use strict";

(function () {
  const TAILSCALE_WINDOWS_URL = "https://tailscale.com/download/windows";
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

  const SAFE_PORT_MIN = 1024;
  const SAFE_PORT_MAX = 49151;

  const state = {
    activeTab: "setup",
    appState: null,
    qrState: null,
    tailscaleState: null,
    exposureResult: null,
    quickRoots: [],
    deepseekLedgerPaths: [],
    statsRange: "all",
    statsData: null,
    statsError: null,
    statsLoaded: false,
    statsRequestId: 0,
    toastTimer: null,
    regenConfirmTimer: null,
    busy: {
      refreshAll: false,
      save: false,
      regen: false,
      tailscale: false,
      serve: false,
      funnel: false,
      disable: false,
      stats: false,
    },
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

  async function handleCopyAuthToken(triggerButton) {
    const originalLabel = triggerButton ? triggerButton.textContent : "Token'ı Kopyala";
    if (triggerButton) {
      triggerButton.disabled = true;
    }
    try {
      const rawToken = await invokeIpc("reveal_auth_token");
      if (typeof rawToken !== "string" || !rawToken.trim()) {
        throw new Error("Geçerli bir erişim token'ı alınamadı.");
      }
      const copied = await copyTextToClipboard(rawToken.trim());
      if (!copied) {
        throw new Error(
          "Pano erişimi reddedildi. Lütfen uygulamaya odaklanıp tekrar deneyin."
        );
      }
      flashButtonLabel(triggerButton, "Kopyalandı", originalLabel);
      showToast("Erişim token'ı panoya kopyalandı.", "success");
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      if (triggerButton) {
        triggerButton.disabled = false;
      }
    }
  }

  async function handleCopyPublicUrl() {
    const url =
      state.qrState && state.qrState.public_url ? state.qrState.public_url.trim() : "";
    if (!url) {
      showToast("Kopyalanacak genel URL bulunamadı.", "amber");
      return;
    }
    const copied = await copyTextToClipboard(url);
    if (copied) {
      flashButtonLabel(els.btnCopyUrl, "Kopyalandı", "URL Kopyala");
      showToast("Sunucu URL'si panoya kopyalandı.", "success");
    } else {
      showToast("URL panoya kopyalanamadı.", "error");
    }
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
    imported.setAttribute("aria-label", "Vergil Telefon Eşleştirme QR Kodu");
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

    if (!isSettings) {
      resetRegenConfirmation();
    }
    if (!isSetup) {
      resetFunnelConfirmation();
    }

    if (isStats) {
      renderStats();
      if (!state.statsLoaded && !state.busy.stats) {
        refreshStats(state.statsRange);
      }
    }
  }

  function renderTopStatus() {
    const app = state.appState;
    if (!app) {
      els.serverStatusBadge.className = "badge badge-muted";
      els.serverStatusText.textContent = "Yükleniyor…";
      els.serverErrorBanner.classList.add("hidden");
      return;
    }

    const hasError = Boolean(app.server_error && app.server_error.trim());
    if (hasError) {
      els.serverStatusBadge.className = "badge badge-red";
      els.serverStatusText.textContent = "Hata";
      els.serverErrorText.textContent = app.server_error.trim();
      els.serverErrorBanner.classList.remove("hidden");
    } else {
      els.serverErrorBanner.classList.add("hidden");
      els.serverErrorText.textContent = "";

      if (!app.configured) {
        els.serverStatusBadge.className = "badge badge-amber";
        els.serverStatusText.textContent = "Kurulum Gerekli";
      } else if (app.server_running) {
        const fallbackAddr =
          app.config && app.config.host && app.config.port
            ? app.config.host + ":" + String(app.config.port)
            : "127.0.0.1:8787";
        const addr =
          app.bind_addr && app.bind_addr.trim() ? app.bind_addr.trim() : fallbackAddr;
        els.serverStatusBadge.className = "badge badge-green";
        els.serverStatusText.textContent = "Çalışıyor (" + addr + ")";
      } else {
        els.serverStatusBadge.className = "badge badge-amber";
        els.serverStatusText.textContent = "Sunucu Durduruldu";
      }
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
      els.step1StatusBadge.textContent = "Kayıtlı (" + String(roots.length) + " klasör)";
    }
  }

  function getActiveTailscaleActionUrl() {
    if (state.exposureResult && state.exposureResult.action_url) {
      return state.exposureResult.action_url;
    }
    if (state.tailscaleState && state.tailscaleState.action_url) {
      return state.tailscaleState.action_url;
    }
    return null;
  }

  function getEffectiveExposureMode(ts, expRes) {
    if (ts) {
      if (ts.exposure_mode === "serve" || ts.exposure_mode === "funnel" || ts.exposure_mode === "off") {
        if (
          ts.exposure_mode === "off" &&
          expRes &&
          expRes.ok &&
          (expRes.mode === "serve" || expRes.mode === "funnel")
        ) {
          return expRes.mode;
        }
        return ts.exposure_mode;
      }
      if (ts.funnel_active) return "funnel";
      if (ts.serve_active) return "serve";
    }
    if (expRes && expRes.ok && (expRes.mode === "serve" || expRes.mode === "funnel")) {
      return expRes.mode;
    }
    return "off";
  }

  function getDetectedExposureUrl() {
    const ts = state.tailscaleState;
    const expRes = state.exposureResult;
    if (expRes && expRes.funnel_url && expRes.funnel_url.trim()) {
      return expRes.funnel_url.trim();
    }
    if (ts) {
      if (ts.exposure_mode === "serve" && ts.serve_url && ts.serve_url.trim()) {
        return ts.serve_url.trim();
      }
      if (ts.exposure_mode === "funnel" && ts.funnel_url && ts.funnel_url.trim()) {
        return ts.funnel_url.trim();
      }
      if (ts.serve_url && ts.serve_url.trim()) {
        return ts.serve_url.trim();
      }
      if (ts.funnel_url && ts.funnel_url.trim()) {
        return ts.funnel_url.trim();
      }
    }
    return "";
  }

  function getTargetTailscalePort() {
    const statePort =
      state.appState && state.appState.config
        ? Number(state.appState.config.port)
        : NaN;
    if (
      Number.isInteger(statePort) &&
      statePort >= SAFE_PORT_MIN &&
      statePort <= SAFE_PORT_MAX
    ) {
      return statePort;
    }
    const formPort = Number(els.cfgPort.value.trim());
    if (
      Number.isInteger(formPort) &&
      formPort >= SAFE_PORT_MIN &&
      formPort <= SAFE_PORT_MAX
    ) {
      return formPort;
    }
    return 8787;
  }

  function isTailscaleActionBusy() {
    return Boolean(state.busy.serve || state.busy.funnel || state.busy.disable);
  }

  function renderTailscale() {
    const ts = state.tailscaleState;
    const expRes = state.exposureResult;

    if (!ts) {
      els.tsSummaryBadge.className = "badge badge-muted";
      els.tsSummaryBadge.textContent = state.busy.tailscale
        ? "Kontrol ediliyor…"
        : "Bilinmiyor";
      els.tsInstalled.className = "kv-value tone-muted";
      els.tsInstalled.textContent = "—";
      els.tsLoggedIn.className = "kv-value tone-muted";
      els.tsLoggedIn.textContent = "—";
      els.tsDnsUrl.textContent = "—";
      els.tsExposureStatus.className = "kv-value tone-muted";
      els.tsExposureStatus.textContent = "—";
      els.tsModeBanner.className = "exposure-mode-banner mode-off";
      els.tsModeBadge.className = "badge badge-muted";
      els.tsModeBadge.textContent = state.busy.tailscale ? "Kontrol ediliyor…" : "Kapalı";
      els.tsTargetPortPill.classList.add("hidden");
      els.tsTargetPortPill.textContent = "";
      els.tsModeDesc.textContent = "Tailscale erişim durumu kontrol ediliyor…";
      els.tsDetailText.classList.add("hidden");
      els.tsFunnelApplyBox.classList.add("hidden");
      els.btnTsDownload.classList.add("hidden");
      els.btnTsServe.classList.add("hidden");
      els.btnTsFunnel.classList.add("hidden");
      els.btnTsDisable.classList.add("hidden");
      els.btnTsDisable.disabled = true;
      els.btnTsApprove.classList.add("hidden");
      resetFunnelConfirmation();
      return;
    }

    if (ts.installed) {
      els.tsInstalled.className = "kv-value tone-green";
      els.tsInstalled.textContent = "Kurulu";
      if (ts.executable_path) {
        els.tsInstalled.title = ts.executable_path;
      }
    } else {
      els.tsInstalled.className = "kv-value tone-red";
      els.tsInstalled.textContent = "Kurulu Değil";
      els.tsInstalled.removeAttribute("title");
    }

    if (ts.logged_in) {
      els.tsLoggedIn.className = "kv-value tone-green";
      els.tsLoggedIn.textContent = ts.backend_state
        ? "Giriş Yapılmış (" + ts.backend_state + ")"
        : "Giriş Yapılmış";
    } else {
      els.tsLoggedIn.className = "kv-value tone-amber";
      els.tsLoggedIn.textContent = ts.backend_state
        ? "Giriş Gerekli (" + ts.backend_state + ")"
        : "Giriş Yapılmamış";
    }

    const mode = getEffectiveExposureMode(ts, expRes);
    const activeUrl = getDetectedExposureUrl();
    const dnsDisplay = activeUrl || ts.dns_url || ts.dns_name || "—";
    els.tsDnsUrl.textContent = dnsDisplay;

    if (mode === "serve") {
      els.tsExposureStatus.className = "kv-value tone-green";
      els.tsExposureStatus.textContent = "Özel Ağ (Serve)";
      els.tsModeBanner.className = "exposure-mode-banner mode-serve";
      els.tsModeBadge.className = "badge badge-green";
      els.tsModeBadge.textContent = "Özel Ağ Aktif";
      els.tsModeDesc.textContent =
        "Yalnızca kendi Tailscale ağınızdaki cihazlar erişebilir (önerilen).";
    } else if (mode === "funnel") {
      els.tsExposureStatus.className = "kv-value tone-amber";
      els.tsExposureStatus.textContent = "Funnel (İnternete Açık)";
      els.tsModeBanner.className = "exposure-mode-banner mode-funnel";
      els.tsModeBadge.className = "badge badge-amber";
      els.tsModeBadge.textContent = "Funnel Aktif — İnternete Açık";
      els.tsModeDesc.textContent =
        "İnternete açıktır; gizli yol öneki, Bearer token ve Stealth 404 ile korunur.";
    } else {
      els.tsExposureStatus.className = "kv-value tone-muted";
      els.tsExposureStatus.textContent = "Kapalı";
      els.tsModeBanner.className = "exposure-mode-banner mode-off";
      els.tsModeBadge.className = "badge badge-muted";
      els.tsModeBadge.textContent = "Kapalı";
      els.tsModeDesc.textContent =
        "Erişim kapalı. Telefonunuzdan güvenli bağlantı için Özel Ağ (Serve) veya Funnel başlatın.";
    }

    if (
      typeof ts.active_target_port === "number" &&
      Number.isInteger(ts.active_target_port) &&
      ts.active_target_port > 0
    ) {
      els.tsTargetPortPill.textContent =
        "Yerel Hedef: 127.0.0.1:" + String(ts.active_target_port);
      els.tsTargetPortPill.classList.remove("hidden");
    } else {
      els.tsTargetPortPill.textContent = "";
      els.tsTargetPortPill.classList.add("hidden");
    }

    // Header summary badge
    if (!ts.installed) {
      els.tsSummaryBadge.className = "badge badge-red";
      els.tsSummaryBadge.textContent = "Kurulu Değil";
    } else if (!ts.logged_in) {
      els.tsSummaryBadge.className = "badge badge-amber";
      els.tsSummaryBadge.textContent = "Giriş Gerekli";
    } else if (mode === "serve") {
      els.tsSummaryBadge.className = "badge badge-green";
      els.tsSummaryBadge.textContent = "Özel Ağ Aktif";
    } else if (mode === "funnel") {
      els.tsSummaryBadge.className = "badge badge-amber";
      els.tsSummaryBadge.textContent = "Funnel Aktif — İnternete Açık";
    } else if (expRes && expRes.needs_browser_approval) {
      els.tsSummaryBadge.className = "badge badge-amber";
      els.tsSummaryBadge.textContent = "Tarayıcı Onayı Gerekli";
    } else {
      els.tsSummaryBadge.className = "badge badge-muted";
      els.tsSummaryBadge.textContent = "Kapalı";
    }

    const detailMessage = (expRes && expRes.message) || ts.detail || "";
    if (detailMessage.trim()) {
      els.tsDetailText.textContent = detailMessage.trim();
      els.tsDetailText.classList.remove("hidden");
    } else {
      els.tsDetailText.classList.add("hidden");
      els.tsDetailText.textContent = "";
    }

    // Offer 1-click save when active Serve/Funnel URL is known and not yet saved as public_url
    const savedPublicUrl =
      state.appState && state.appState.config && state.appState.config.public_url
        ? state.appState.config.public_url.trim().replace(/\/+$/, "")
        : "";
    const normalizedExposureUrl = activeUrl.replace(/\/+$/, "");

    if (
      normalizedExposureUrl &&
      (mode === "serve" || mode === "funnel") &&
      (!state.appState ||
        !state.appState.configured ||
        savedPublicUrl !== normalizedExposureUrl)
    ) {
      const modeLabel = mode === "serve" ? "Özel Ağ (Serve)" : "Funnel";
      els.tsFunnelApplyText.textContent =
        modeLabel +
        " adresi algılandı (" +
        normalizedExposureUrl +
        "). QR kodunu güncellemek için Genel URL olarak kaydedin.";
      els.tsFunnelApplyBox.classList.remove("hidden");
    } else {
      els.tsFunnelApplyBox.classList.add("hidden");
    }

    // Action buttons
    const canManageExposure = Boolean(ts.installed && ts.logged_in);
    const anyActionBusy = isTailscaleActionBusy();

    els.btnTsDownload.classList.toggle("hidden", Boolean(ts.installed));
    els.btnTsServe.classList.toggle("hidden", !canManageExposure);
    els.btnTsFunnel.classList.toggle("hidden", !canManageExposure);
    els.btnTsDisable.classList.toggle("hidden", !canManageExposure);

    els.btnTsServe.disabled = anyActionBusy;
    els.btnTsFunnel.disabled = anyActionBusy;
    els.btnTsDisable.disabled =
      !(mode === "serve" || mode === "funnel") || anyActionBusy;

    if (!canManageExposure) {
      resetFunnelConfirmation();
    }

    const actionUrl = getActiveTailscaleActionUrl();
    els.btnTsApprove.classList.toggle("hidden", !actionUrl);
  }

  function renderPairingQr() {
    const qr = state.qrState;

    if (!qr) {
      els.qrStatusBadge.className = "badge badge-muted";
      els.qrStatusBadge.textContent = "Kontrol ediliyor";
      els.qrReadyView.classList.add("hidden");
      els.qrNotReadyView.classList.add("hidden");
      return;
    }

    if (qr.ready) {
      const svgNode = parseSafeQrSvg(qr.qr_svg);
      if (svgNode) {
        els.qrSvgHost.replaceChildren(svgNode);
        els.qrPublicUrl.textContent = qr.public_url || "—";
        els.qrTokenPreview.textContent =
          qr.token_preview ||
          (state.appState && state.appState.auth_token_preview) ||
          "Gizli";
        els.qrStatusBadge.className = "badge badge-green";
        els.qrStatusBadge.textContent = "Eşleştirmeye Hazır";
        els.qrReadyView.classList.remove("hidden");
        els.qrNotReadyView.classList.add("hidden");
        return;
      }

      els.qrSvgHost.replaceChildren();
      els.qrStatusBadge.className = "badge badge-red";
      els.qrStatusBadge.textContent = "QR Doğrulanamadı";
      els.qrNotReadyReason.textContent =
        "QR görseli güvenlik doğrulamasından geçemedi. Lütfen yenileyin.";
      els.qrReadyView.classList.add("hidden");
      els.qrNotReadyView.classList.remove("hidden");
      return;
    }

    els.qrSvgHost.replaceChildren();
    els.qrStatusBadge.className = "badge badge-amber";
    els.qrStatusBadge.textContent = "Hazır Değil";
    els.qrNotReadyReason.textContent =
      (qr.reason && qr.reason.trim()) ||
      "QR kodu oluşturmak için Genel URL ve erişim token'ı yapılandırılmalıdır.";
    els.qrReadyView.classList.add("hidden");
    els.qrNotReadyView.classList.remove("hidden");
  }

  function createRootEditorRow(initialValue) {
    const row = document.createElement("div");
    row.className = "root-editor-row";

    const input = document.createElement("input");
    input.type = "text";
    input.className = "input mono";
    input.placeholder = "Örn: C:\\Users\\adiniz\\Projects";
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
    const withoutTrailing = cleaned.length > 1 ? cleaned.replace(/\/+$/, "") : cleaned;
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

    els.cfgHost.value = cfg.host || "127.0.0.1";
    els.cfgPort.value = cfg.port !== undefined && cfg.port !== null ? String(cfg.port) : "8787";
    els.cfgPublicUrl.value = cfg.public_url || "";
    els.cfgAutostart.checked = Boolean(app.autostart_enabled);

    els.cfgStealthMode.checked =
      cfg.stealth_mode !== undefined ? Boolean(cfg.stealth_mode) : true;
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

    els.settingsTokenPreview.textContent = app.has_auth_token
      ? app.auth_token_preview || "Yapılandırılmış (Gizli)"
      : "İlk kayıtta otomatik oluşturulacak";
    els.btnSettingsCopyToken.disabled = !app.has_auth_token;

    els.configPathValue.textContent = app.config_path || "—";
  }

  function buildSaveInputFromForm(overrides) {
    const host = els.cfgHost.value.trim();
    const portRaw = els.cfgPort.value.trim();
    const port = Number(portRaw);
    const publicUrl =
      overrides && typeof overrides.public_url === "string"
        ? overrides.public_url.trim()
        : els.cfgPublicUrl.value.trim();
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
      host: host,
      port: port,
      public_url: publicUrl,
      stealth_mode: Boolean(els.cfgStealthMode.checked),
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
    if (!input.host) {
      return "Sunucu adresi (host) boş olamaz.";
    }
    if (
      !Number.isInteger(input.port) ||
      input.port < SAFE_PORT_MIN ||
      input.port > SAFE_PORT_MAX
    ) {
      return (
        "Port numarası " +
        String(SAFE_PORT_MIN) +
        " ile " +
        String(SAFE_PORT_MAX) +
        " arasında bir tam sayı olmalıdır."
      );
    }
    if (input.public_url) {
      if (/\s/.test(input.public_url)) {
        return "Genel URL boşluk içeremez.";
      }
      if (
        !input.public_url.startsWith("https://") &&
        !input.public_url.startsWith("http://")
      ) {
        return "Genel URL 'https://' veya 'http://' ile başlamalıdır.";
      }
    }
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
      "Ayarlar kaydedildi ve sunucu güncellendi.";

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
    els.btnApplyFunnelUrl.disabled = true;
    if (fromSettingsTab) {
      setSettingsFeedback("", null);
    }

    try {
      const updatedState = await invokeIpc("save_settings", { input: input });
      state.appState = updatedState;
      state.statsLoaded = false;
      renderTopStatus();
      populateSettingsForm(updatedState);
      await refreshPairingQr();
      renderTailscale();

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
      els.btnApplyFunnelUrl.disabled = false;
    }
  }

  async function refreshAppState() {
    const appState = await invokeIpc("get_app_state");
    state.appState = appState;
    renderTopStatus();
    populateSettingsForm(appState);
  }

  async function refreshPairingQr() {
    const qrState = await invokeIpc("get_pairing_qr");
    state.qrState = qrState;
    renderPairingQr();
  }

  async function refreshTailscale(silent) {
    if (state.busy.tailscale) return;
    state.busy.tailscale = true;
    els.btnTsRefresh.disabled = true;
    els.btnTsRefresh.textContent = "Kontrol…";
    renderTailscale();

    try {
      const ts = await invokeIpc("check_tailscale");
      state.tailscaleState = ts;
      if (!silent || (ts && ts.exposure_mode && ts.exposure_mode !== "off")) {
        state.exposureResult = null;
      }

      // Auto-fill public_url in form if currently empty and Serve/Funnel URL is already live
      const liveUrl =
        ts && ts.exposure_mode === "serve" && ts.serve_url
          ? ts.serve_url.trim()
          : ts && ts.exposure_mode === "funnel" && ts.funnel_url
            ? ts.funnel_url.trim()
            : "";
      if (liveUrl && !els.cfgPublicUrl.value.trim()) {
        els.cfgPublicUrl.value = liveUrl;
      }
      renderTailscale();
    } catch (err) {
      if (!silent) {
        showToast(formatError(err), "error");
      }
    } finally {
      state.busy.tailscale = false;
      els.btnTsRefresh.disabled = false;
      els.btnTsRefresh.textContent = "Durumu Yenile";
      renderTailscale();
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
      await refreshAppState();
      const tasks = [refreshPairingQr(), refreshTailscale(true)];
      if (!isInitial && state.activeTab === "stats") {
        tasks.push(refreshStats(state.statsRange));
      }
      await Promise.all(tasks);

      if (isInitial) {
        // Default tab on initial open is Kurulum & QR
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

  function openFunnelConfirmation() {
    if (isTailscaleActionBusy()) return;
    els.tsFunnelConfirmBox.classList.remove("hidden");
  }

  function resetFunnelConfirmation() {
    if (els.tsFunnelConfirmBox) {
      els.tsFunnelConfirmBox.classList.add("hidden");
    }
  }

  async function handleEnableServe() {
    if (isTailscaleActionBusy()) return;
    resetFunnelConfirmation();
    state.busy.serve = true;
    els.btnTsServe.textContent = "Başlatılıyor…";
    renderTailscale();

    try {
      const targetPort = getTargetTailscalePort();
      const result = await invokeIpc("enable_tailscale_serve", { port: targetPort });
      state.exposureResult = result;

      if (result && result.ok && result.funnel_url && result.funnel_url.trim()) {
        const cleanUrl = result.funnel_url.trim().replace(/\/+$/, "");
        els.cfgPublicUrl.value = cleanUrl;
        const input = buildSaveInputFromForm({ public_url: cleanUrl });
        await saveSettingsPayload(input, {
          fromSettingsTab: false,
          successMessage:
            "Özel Ağ (Tailscale Serve) başlatıldı, Genel URL kaydedildi ve QR kodu güncellendi.",
        });
      } else if (result && result.needs_browser_approval) {
        showToast(
          result.message ||
            "Tailscale Serve için tarayıcıda onay gerekiyor. 'Tarayıcıda Onayla' butonuna tıklayın.",
          "amber"
        );
      } else if (result && result.ok) {
        showToast(
          result.message || "Özel Ağ (Tailscale Serve) etkinleştirildi.",
          "success"
        );
        await refreshPairingQr();
      } else {
        showToast(
          (result && result.message) || "Tailscale Serve başlatılamadı.",
          "error"
        );
      }

      renderTailscale();
      await refreshTailscale(true);
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.serve = false;
      els.btnTsServe.textContent = "Özel Ağ Başlat (Önerilen)";
      renderTailscale();
    }
  }

  async function handleEnableFunnel() {
    if (isTailscaleActionBusy()) return;
    resetFunnelConfirmation();
    state.busy.funnel = true;
    els.btnTsFunnel.textContent = "Başlatılıyor…";
    renderTailscale();

    try {
      const targetPort = getTargetTailscalePort();
      const result = await invokeIpc("enable_tailscale_funnel", { port: targetPort });
      state.exposureResult = result;

      if (result && result.ok && result.funnel_url && result.funnel_url.trim()) {
        const cleanUrl = result.funnel_url.trim().replace(/\/+$/, "");
        els.cfgPublicUrl.value = cleanUrl;
        const input = buildSaveInputFromForm({ public_url: cleanUrl });
        await saveSettingsPayload(input, {
          fromSettingsTab: false,
          successMessage:
            "Tailscale Funnel başlatıldı, Genel URL kaydedildi ve QR kodu güncellendi.",
        });
      } else if (result && result.needs_browser_approval) {
        showToast(
          result.message ||
            "Tailscale Funnel için tarayıcıda onay gerekiyor. 'Tarayıcıda Onayla' butonuna tıklayın.",
          "amber"
        );
      } else if (result && result.ok) {
        showToast(result.message || "Tailscale Funnel etkinleştirildi.", "success");
        await refreshPairingQr();
      } else {
        showToast(
          (result && result.message) || "Tailscale Funnel başlatılamadı.",
          "error"
        );
      }

      renderTailscale();
      await refreshTailscale(true);
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.funnel = false;
      els.btnTsFunnel.textContent = "Funnel Başlat (İnternete Aç)";
      renderTailscale();
    }
  }

  async function handleDisableExposure() {
    if (isTailscaleActionBusy()) return;
    resetFunnelConfirmation();
    state.busy.disable = true;
    els.btnTsDisable.textContent = "Kapatılıyor…";
    renderTailscale();

    try {
      const result = await invokeIpc("disable_tailscale_exposure");
      state.exposureResult = null;
      if (result && result.ok) {
        showToast(result.message || "Tailscale erişimi kapatıldı.", "success");
      } else {
        showToast(
          (result && result.message) || "Tailscale erişimi kapatılamadı.",
          "error"
        );
      }
      await refreshTailscale(true);
    } catch (err) {
      showToast(formatError(err), "error");
    } finally {
      state.busy.disable = false;
      els.btnTsDisable.textContent = "Erişimi Kapat";
      renderTailscale();
    }
  }

  async function handleOpenExternalUrl(url) {
    if (!url) return;
    try {
      await invokeIpc("open_external_url", { url: url });
    } catch (err) {
      showToast(formatError(err), "error");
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

  function startRegenConfirmation() {
    els.regenConfirmBox.classList.remove("hidden");
    els.btnRegenStart.classList.add("hidden");
    if (state.regenConfirmTimer) {
      clearTimeout(state.regenConfirmTimer);
    }
    state.regenConfirmTimer = setTimeout(function () {
      resetRegenConfirmation();
    }, 15000);
  }

  function resetRegenConfirmation() {
    if (state.regenConfirmTimer) {
      clearTimeout(state.regenConfirmTimer);
      state.regenConfirmTimer = null;
    }
    els.regenConfirmBox.classList.add("hidden");
    els.btnRegenStart.classList.remove("hidden");
  }

  async function handleConfirmRegenToken() {
    if (state.busy.regen) return;
    state.busy.regen = true;
    els.btnRegenConfirm.disabled = true;
    els.btnRegenCancel.disabled = true;
    els.btnRegenConfirm.textContent = "Yenileniyor…";

    try {
      const updatedState = await invokeIpc("regenerate_token");
      state.appState = updatedState;
      renderTopStatus();
      populateSettingsForm(updatedState);
      await refreshPairingQr();
      resetRegenConfirmation();
      setSettingsFeedback(
        "Yeni Bearer token ve gizli URL yol öneki (/v/...) oluşturuldu; QR kodu güncellendi.",
        "success"
      );
      showToast(
        "Bearer token ve gizli URL yol öneki yenilendi; yeni QR kodunu telefonunuzdan okutun.",
        "success"
      );
    } catch (err) {
      const msg = formatError(err);
      setSettingsFeedback(msg, "error");
      showToast(msg, "error");
    } finally {
      state.busy.regen = false;
      els.btnRegenConfirm.disabled = false;
      els.btnRegenCancel.disabled = false;
      els.btnRegenConfirm.textContent = "Evet, Token ve Yolu Yenile";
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

    // Step 2
    els.tsSummaryBadge = document.getElementById("ts-summary-badge");
    els.btnTsRefresh = document.getElementById("btn-ts-refresh");
    els.tsInstalled = document.getElementById("ts-installed");
    els.tsLoggedIn = document.getElementById("ts-logged-in");
    els.tsDnsUrl = document.getElementById("ts-dns-url");
    els.tsExposureStatus = document.getElementById("ts-exposure-status");
    els.tsModeBanner = document.getElementById("ts-mode-banner");
    els.tsModeBadge = document.getElementById("ts-mode-badge");
    els.tsTargetPortPill = document.getElementById("ts-target-port-pill");
    els.tsModeDesc = document.getElementById("ts-mode-desc");
    els.tsDetailText = document.getElementById("ts-detail-text");
    els.tsFunnelConfirmBox = document.getElementById("ts-funnel-confirm-box");
    els.btnTsFunnelConfirm = document.getElementById("btn-ts-funnel-confirm");
    els.btnTsFunnelCancel = document.getElementById("btn-ts-funnel-cancel");
    els.tsFunnelApplyBox = document.getElementById("ts-funnel-apply-box");
    els.tsFunnelApplyText = document.getElementById("ts-funnel-apply-text");
    els.btnApplyFunnelUrl = document.getElementById("btn-apply-funnel-url");
    els.btnTsDownload = document.getElementById("btn-ts-download");
    els.btnTsServe = document.getElementById("btn-ts-serve");
    els.btnTsFunnel = document.getElementById("btn-ts-funnel");
    els.btnTsDisable = document.getElementById("btn-ts-disable");
    els.btnTsApprove = document.getElementById("btn-ts-approve");

    // Step 3
    els.qrStatusBadge = document.getElementById("qr-status-badge");
    els.qrReadyView = document.getElementById("qr-ready-view");
    els.qrSvgHost = document.getElementById("qr-svg-host");
    els.qrPublicUrl = document.getElementById("qr-public-url");
    els.qrTokenPreview = document.getElementById("qr-token-preview");
    els.btnCopyUrl = document.getElementById("btn-copy-url");
    els.btnCopyToken = document.getElementById("btn-copy-token");
    els.qrNotReadyView = document.getElementById("qr-not-ready-view");
    els.qrNotReadyReason = document.getElementById("qr-not-ready-reason");
    els.btnQrGotoSettings = document.getElementById("btn-qr-goto-settings");

    // Settings Form
    els.settingsForm = document.getElementById("settings-form");
    els.cfgHost = document.getElementById("cfg-host");
    els.cfgPort = document.getElementById("cfg-port");
    els.cfgPublicUrl = document.getElementById("cfg-public-url");
    els.cfgAutostart = document.getElementById("cfg-autostart");

    els.settingsRootsCard = document.getElementById("settings-roots-card");
    els.settingsRootsList = document.getElementById("settings-roots-list");
    els.btnAddRootRow = document.getElementById("btn-add-root-row");

    els.cfgStealthMode = document.getElementById("cfg-stealth-mode");
    els.cfgAllowRemoteStop = document.getElementById("cfg-allow-remote-stop");
    els.cfgAllowRemoteStart = document.getElementById("cfg-allow-remote-start");
    els.settingsTokenPreview = document.getElementById("settings-token-preview");
    els.btnSettingsCopyToken = document.getElementById("btn-settings-copy-token");
    els.btnRegenStart = document.getElementById("btn-regen-start");
    els.regenConfirmBox = document.getElementById("regen-confirm-box");
    els.btnRegenConfirm = document.getElementById("btn-regen-confirm");
    els.btnRegenCancel = document.getElementById("btn-regen-cancel");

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
        successMessage: "Proje klasörleri ve temel ayarlar kaydedildi.",
      });
    });
    els.btnGotoSettingsRoots.addEventListener("click", function () {
      switchTab("settings");
      els.settingsRootsCard.scrollIntoView({ behavior: "smooth", block: "start" });
    });

    // Step 2
    els.btnTsRefresh.addEventListener("click", function () {
      refreshTailscale(false);
    });
    els.btnTsDownload.addEventListener("click", function () {
      handleOpenExternalUrl(TAILSCALE_WINDOWS_URL);
    });
    els.btnTsServe.addEventListener("click", handleEnableServe);
    els.btnTsFunnel.addEventListener("click", openFunnelConfirmation);
    els.btnTsFunnelConfirm.addEventListener("click", handleEnableFunnel);
    els.btnTsFunnelCancel.addEventListener("click", resetFunnelConfirmation);
    els.btnTsDisable.addEventListener("click", handleDisableExposure);
    els.btnTsApprove.addEventListener("click", function () {
      const actionUrl = getActiveTailscaleActionUrl();
      if (actionUrl) {
        handleOpenExternalUrl(actionUrl);
      }
    });
    els.btnApplyFunnelUrl.addEventListener("click", function () {
      const exposureUrl = getDetectedExposureUrl().replace(/\/+$/, "");
      if (!exposureUrl) return;
      els.cfgPublicUrl.value = exposureUrl;
      const input = buildSaveInputFromForm({ public_url: exposureUrl });
      saveSettingsPayload(input, {
        fromSettingsTab: false,
        successMessage: "Genel URL kaydedildi ve QR kodu yenilendi.",
      });
    });

    // Step 3
    els.btnCopyUrl.addEventListener("click", handleCopyPublicUrl);
    els.btnCopyToken.addEventListener("click", function () {
      handleCopyAuthToken(els.btnCopyToken);
    });
    els.btnQrGotoSettings.addEventListener("click", function () {
      switchTab("settings");
      els.cfgPublicUrl.focus();
    });

    // Settings
    els.btnAddRootRow.addEventListener("click", function () {
      const newRow = createRootEditorRow("");
      els.settingsRootsList.appendChild(newRow);
      const input = newRow.querySelector("input");
      if (input) input.focus();
    });

    els.btnSettingsCopyToken.addEventListener("click", function () {
      handleCopyAuthToken(els.btnSettingsCopyToken);
    });
    els.btnRegenStart.addEventListener("click", startRegenConfirmation);
    els.btnRegenCancel.addEventListener("click", resetRegenConfirmation);
    els.btnRegenConfirm.addEventListener("click", handleConfirmRegenToken);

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
        resetRegenConfirmation();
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
        successMessage: "Ayarlar kaydedildi ve sunucu yeniden yüklendi.",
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
