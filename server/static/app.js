(() => {
  const STORAGE_KEY = "esp_photo_admin_token";
  let token = sessionStorage.getItem(STORAGE_KEY) || "";
  let devices = [];
  let albums = [];
  let firmwares = [];
  let selectedDeviceId = null;

  const $ = (id) => document.getElementById(id);

  async function api(path, opts = {}) {
    const headers = Object.assign({}, opts.headers || {});
    if (token) headers["X-Admin-Token"] = token;
    const res = await fetch(path, Object.assign({}, opts, { headers }));
    if (res.status === 401) {
      logout();
      throw new Error("访问凭证无效或已过期");
    }
    if (!res.ok) {
      const txt = await res.text();
      let msg = txt;
      try { msg = JSON.parse(txt).detail || txt; } catch {}
      throw new Error(msg || `HTTP ${res.status}`);
    }
    const ct = res.headers.get("content-type") || "";
    if (ct.includes("application/json")) return res.json();
    if (ct.includes("image/")) return res.blob();
    return res.text();
  }

  function logout() {
    token = "";
    sessionStorage.removeItem(STORAGE_KEY);
    $("login-card").hidden = false;
    $("dashboard").hidden = true;
    $("auth-controls").hidden = true;
  }

  async function enterDashboard() {
    $("login-card").hidden = true;
    $("dashboard").hidden = false;
    $("auth-controls").hidden = false;
    await Promise.all([loadStorageInfo(), loadAlbums(), loadFirmwares()]);
    await Promise.all([loadDevices(), loadPhotos(), loadTasks(), loadEvents()]);
  }

  async function loadStorageInfo() {
    try {
      const info = await api("/api/v1/admin/storage");
      const badge = $("storage-badge");
      if (info.qiniu_enabled && info.qiniu) {
        badge.textContent = `七牛私有桶 · ${info.qiniu.bucket} · 链接 ${info.qiniu.link_ttl_secs}s`;
        badge.classList.add("qiniu");
      } else {
        badge.textContent = `本地存储 · 签名链接 ${info.link_ttl_secs || 600}s`;
        badge.classList.remove("qiniu");
      }
    } catch {}
  }

  async function loadAlbums() {
    albums = await api("/api/v1/admin/albums");
    const filter = $("album-filter");
    const uploadSel = $("upload-album");
    const cfgSel = $("cfg-album");
    const curFilter = filter.value;
    filter.innerHTML = '<option value="">全部相册</option>';
    uploadSel.innerHTML = "";
    cfgSel.innerHTML = "";
    for (const a of albums) {
      const label = `${a.name} (${a.id})`;
      const o1 = document.createElement("option");
      o1.value = a.id;
      o1.textContent = label;
      filter.appendChild(o1);
      uploadSel.appendChild(o1.cloneNode(true));
      cfgSel.appendChild(o1.cloneNode(true));
    }
    if (curFilter) filter.value = curFilter;
  }

  async function loadDevices() {
    devices = await api("/api/v1/admin/devices");
    $("device-count").textContent = String(devices.length);
    const grid = $("devices-grid");
    grid.innerHTML = "";
    const taskScope = $("task-scope");
    const evScope = $("ev-scope");
    taskScope.innerHTML = '<option value="">全部设备共享</option>';
    evScope.innerHTML = '<option value="">全部设备共享</option>';

    devices.forEach((d) => {
      const opt1 = document.createElement("option");
      opt1.value = d.id;
      opt1.textContent = `仅 ${d.name} (${d.id})`;
      taskScope.appendChild(opt1);
      evScope.appendChild(opt1.cloneNode(true));

      const card = document.createElement("div");
      card.className = "device-card" + (d.id === selectedDeviceId ? " active" : "");
      const tel = d.telemetry || {};
      const bat = tel.battery_pct != null ? `${tel.battery_pct}%${tel.charging ? "⚡" : ""}` : "--";
      const env = tel.indoor_temp_c != null ? `${tel.indoor_temp_c.toFixed(1)}° / ${tel.indoor_hum_pct?.toFixed(0) ?? "--"}%` : "--";
      const curFw = tel.fw_version ? `v${tel.fw_version}` : "--";
      const otaPending = d.target_fw_version && d.target_fw_version !== tel.fw_version
        ? ` → 待升 v${d.target_fw_version}`
        : "";
      card.innerHTML = `
        <h3><span>${escapeHtml(d.name)}</span><span>${d.enabled ? "在线白名单" : "已吊销"}</span></h3>
        <div class="device-meta">ID: ${escapeHtml(d.id)} · rev ${d.config_revision} · 固件: ${escapeHtml(curFw + otaPending)}</div>
        <div class="device-meta">天气: ${escapeHtml(d.weather_city_name)} (${d.forecast_days}天) · 相册: ${escapeHtml(d.album_id)}</div>
        <div class="device-meta">电量: ${bat} · 室内: ${env}</div>
        <div class="device-meta">最后同步: ${d.last_seen_at ? d.last_seen_at.slice(0, 19).replace("T", " ") : "尚未连接"}</div>
      `;
      card.addEventListener("click", () => selectDevice(d.id));
      grid.appendChild(card);
    });

    if (!selectedDeviceId && devices.length > 0) {
      selectDevice(devices[0].id);
    } else if (selectedDeviceId) {
      const still = devices.find((d) => d.id === selectedDeviceId);
      if (still) fillDeviceDetail(still);
      else $("device-detail-card").hidden = true;
    }
  }

  function selectDevice(id) {
    selectedDeviceId = id;
    const d = devices.find((x) => x.id === id);
    if (!d) return;
    fillDeviceDetail(d);
    document.querySelectorAll(".device-card").forEach((el, idx) => {
      el.classList.toggle("active", devices[idx]?.id === id);
    });
  }

  function fillDeviceDetail(d) {
    $("device-detail-card").hidden = false;
    $("detail-device-title").textContent = `${d.name} (${d.id}) · rev ${d.config_revision}`;
    $("cfg-name").value = d.name;
    $("cfg-enabled").value = String(d.enabled);
    $("cfg-mode").value = d.display_mode;
    $("cfg-album").value = d.album_id || "default";
    $("cfg-rotation").value = String(d.rotation || 0);
    $("cfg-timezone").value = d.timezone;
    $("cfg-city").value = d.weather_city_name;
    $("cfg-forecast-days").value = String(d.forecast_days);
    $("cfg-schedule").value = (d.sleep_policy?.schedule_hours || []).join(",");
    $("cfg-low-bat").value = String(d.sleep_policy?.low_battery_pct ?? 15);
    $("cfg-charge-secs").value = String(d.sleep_policy?.charging_interval_secs ?? 300);
    $("cfg-quiet-start").value = String(d.sleep_policy?.quiet_start_hour ?? 23);
    $("cfg-quiet-end").value = String(d.sleep_policy?.quiet_end_hour ?? 7);
    $("cfg-temp-offset").value = String(d.local_policy?.shtc3_temp_offset_c ?? -4.0);
    $("cfg-shared-code").value = "";
    $("cfg-target-fw").value = d.target_fw_version || "";
    $("cfg-show-indoor").checked = Boolean(d.local_policy?.show_indoor_sensor);
    $("cfg-show-battery").checked = Boolean(d.local_policy?.show_battery);
    $("cfg-allow-local-photo").checked = Boolean(d.local_policy?.allow_local_photo);
    $("cfg-lock-server").checked = Boolean(d.local_policy?.lock_server_url);

    const tel = d.telemetry;
    const fwPart = tel?.fw_version
      ? ` · 固件 v${tel.fw_version}${d.target_fw_version && d.target_fw_version !== tel.fw_version ? ` → 待升 v${d.target_fw_version}` : ""}`
      : (d.target_fw_version ? ` · 待升 v${d.target_fw_version}` : "");
    $("device-telemetry-summary").textContent = tel
      ? `电量 ${tel.battery_mv ?? "--"}mV (${tel.battery_pct ?? "--"}%) · Wi-Fi ${tel.rssi ?? "--"} dBm · SHTC3 ${tel.indoor_temp_c?.toFixed(1) ?? "--"}°C / ${tel.indoor_hum_pct?.toFixed(0) ?? "--"}%${fwPart}`
      : `暂无设备遥测上报${fwPart}`;
    refreshPreview(d.id);
    loadTelemetry(d.id);
  }

  async function loadTelemetry(deviceId) {
    try {
      const rows = await api(`/api/v1/admin/devices/${encodeURIComponent(deviceId)}/telemetry`);
      const chart = $("telemetry-chart");
      const logsEl = $("sync-logs-list");
      logsEl.innerHTML = "";
      if (!rows.length) {
        chart.innerHTML = '<div class="hint" style="padding:10px;">暂无历史遥测记录</div>';
        return;
      }
      const w = 380, h = 100, pad = 12;
      const ptsBat = [];
      const ptsTemp = [];
      rows.forEach((r, idx) => {
        const x = rows.length === 1 ? w / 2 : pad + (idx * (w - 2 * pad)) / (rows.length - 1);
        if (r.battery_pct != null) {
          const y = h - pad - (Math.max(0, Math.min(100, r.battery_pct)) / 100) * (h - 2 * pad);
          ptsBat.push(`${x.toFixed(1)},${y.toFixed(1)}`);
        }
        if (r.indoor_temp_c != null) {
          const norm = (Math.max(0, Math.min(45, r.indoor_temp_c)) / 45);
          const y = h - pad - norm * (h - 2 * pad);
          ptsTemp.push(`${x.toFixed(1)},${y.toFixed(1)}`);
        }
      });
      chart.innerHTML = `
        <svg viewBox="0 0 ${w} ${h}" xmlns="http://www.w3.org/2000/svg">
          <polyline fill="none" stroke="#1f7a42" stroke-width="2" points="${ptsBat.join(" ")}" />
          <polyline fill="none" stroke="#aa2926" stroke-width="2" points="${ptsTemp.join(" ")}" />
          <text x="8" y="14" font-size="10" fill="#1f7a42">电量%</text>
          <text x="48" y="14" font-size="10" fill="#aa2926">室温°C</text>
        </svg>
      `;
      rows.slice(-8).reverse().forEach((r) => {
        const li = document.createElement("li");
        li.textContent = `${r.created_at.slice(5, 19).replace("T", " ")} · ${r.status} · 电量 ${r.battery_pct ?? "--"}% · ${r.indoor_temp_c != null ? r.indoor_temp_c.toFixed(1) + "°" : "--"}`;
        logsEl.appendChild(li);
      });
    } catch {}
  }

  async function refreshPreview(deviceId) {
    try {
      const blob = await api(`/api/v1/admin/devices/${encodeURIComponent(deviceId)}/preview.png?t=${Date.now()}`);
      const url = URL.createObjectURL(blob);
      const img = $("device-preview-img");
      if (img.dataset.url) URL.revokeObjectURL(img.dataset.url);
      img.dataset.url = url;
      img.src = url;
    } catch (e) {
      $("cfg-status").textContent = `预览加载失败: ${e.message}`;
    }
  }

  function openSignedLinksModal(title, hint, items) {
    $("signed-links-title").textContent = title;
    $("signed-links-hint").textContent = hint;
    const list = $("signed-links-list");
    list.innerHTML = "";
    items.forEach((item) => {
      const expStr = item.expires_at
        ? new Date(item.expires_at * 1000).toLocaleString("zh-CN")
        : "--";
      const row = document.createElement("div");
      row.className = "signed-link-item";
      row.innerHTML = `
        <div class="signed-link-meta">
          <strong>${escapeHtml(item.name || item.photo_id || item.id)}</strong>
          <span>${item.storage_provider === "qiniu" ? "七牛私有" : "本地"} · 过期 ${escapeHtml(expStr)}</span>
        </div>
        <input type="text" readonly value="${escapeHtml(item.signed_url)}">
      `;
      list.appendChild(row);
    });
    $("signed-links-json").value = JSON.stringify(items, null, 2);
    $("signed-links-dialog").showModal();
  }

  async function loadPhotos() {
    const albumFilter = $("album-filter").value;
    const url = albumFilter ? `/api/v1/admin/photos?album_id=${encodeURIComponent(albumFilter)}` : "/api/v1/admin/photos";
    const photos = await api(url);
    const grid = $("photos-grid");
    grid.innerHTML = "";
    for (const p of photos) {
      const card = document.createElement("div");
      card.className = "photo-card";
      let thumbUrl = "";
      if (p.storage_provider === "qiniu" && p.signed_thumb_url) {
        thumbUrl = p.signed_thumb_url;
      } else {
        const thumbBlob = await api(`/api/v1/admin/photos/${encodeURIComponent(p.id)}/thumbnail`);
        thumbUrl = URL.createObjectURL(thumbBlob);
      }
      const focusMode = p.crop_meta?.mode || "portrait_top";
      const sourceLabel = p.storage_provider === "qiniu" ? "七牛私有" : "本地";
      card.innerHTML = `
        <img src="${escapeHtml(thumbUrl)}" alt="${escapeHtml(p.name)}">
        <div class="title" title="${escapeHtml(p.name)}">${escapeHtml(p.name)} · [${escapeHtml(p.album_id)}]</div>
        <div class="source-tag">${sourceLabel}</div>
        <div class="focus-row">
          <select class="sel-focus" aria-label="裁剪焦点">
            <option value="portrait_top" ${focusMode === "portrait_top" ? "selected" : ""}>偏上人像</option>
            <option value="center" ${focusMode === "center" ? "selected" : ""}>居中构图</option>
            <option value="bottom" ${focusMode === "bottom" ? "selected" : ""}>偏下构图</option>
          </select>
        </div>
        <div class="btn-row">
          <button class="btn-push" type="button">下发相框</button>
          <button class="quiet btn-link" type="button">临时链接</button>
          <button class="quiet btn-del" type="button">删除</button>
        </div>
      `;
      const imgEl = card.querySelector("img");
      imgEl.addEventListener("error", async () => {
        if (imgEl.dataset.fallbackTried) return;
        imgEl.dataset.fallbackTried = "1";
        try {
          const fallbackBlob = await api(`/api/v1/admin/photos/${encodeURIComponent(p.id)}/thumbnail`);
          imgEl.src = URL.createObjectURL(fallbackBlob);
        } catch {}
      });
      card.querySelector(".sel-focus").addEventListener("change", async (e) => {
        const mode = e.target.value;
        const focus_y = mode === "portrait_top" ? 0.28 : mode === "bottom" ? 0.72 : 0.5;
        await api(`/api/v1/admin/photos/${encodeURIComponent(p.id)}`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ crop_meta: { focus_x: 0.5, focus_y, mode } }),
        });
        if (selectedDeviceId) refreshPreview(selectedDeviceId);
      });
      card.querySelector(".btn-push").addEventListener("click", async () => {
        if (!selectedDeviceId) return alert("请先选择一个设备");
        await api(`/api/v1/admin/devices/${encodeURIComponent(selectedDeviceId)}/push-photo`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ photo_id: p.id }),
        });
        await loadDevices();
      });
      card.querySelector(".btn-link").addEventListener("click", async () => {
        const data = await api(`/api/v1/admin/photos/${encodeURIComponent(p.id)}/signed-url`);
        openSignedLinksModal(
          `临时签名下载链接 · ${data.name}`,
          "以下链接带有限时签名，可用于本地相册拉取原图，过期后需重新签发。",
          [data]
        );
      });
      card.querySelector(".btn-del").addEventListener("click", async () => {
        await api(`/api/v1/admin/photos/${encodeURIComponent(p.id)}`, { method: "DELETE" });
        await loadPhotos();
        if (selectedDeviceId) refreshPreview(selectedDeviceId);
      });
      grid.appendChild(card);
    }
  }

  async function loadTasks() {
    const tasks = await api("/api/v1/admin/tasks");
    const ul = $("tasks-list");
    ul.innerHTML = "";
    tasks.forEach((t) => {
      const li = document.createElement("li");
      li.innerHTML = `<span>${escapeHtml(t.title)} <small class="hint">${t.device_id ? `[${escapeHtml(t.device_id)}]` : "[全局]"}</small></span>`;
      const btn = document.createElement("button");
      btn.className = "quiet";
      btn.textContent = "完成";
      btn.addEventListener("click", async () => {
        await api(`/api/v1/admin/tasks/${t.id}`, { method: "DELETE" });
        await loadTasks();
        if (selectedDeviceId) refreshPreview(selectedDeviceId);
      });
      li.appendChild(btn);
      ul.appendChild(li);
    });
  }

  async function loadEvents() {
    const events = await api("/api/v1/admin/events");
    const ul = $("events-list");
    ul.innerHTML = "";
    events.forEach((ev) => {
      const li = document.createElement("li");
      li.innerHTML = `<span>${escapeHtml(ev.title)} · ${ev.calendar_type === "lunar" ? "农历" : "阳历"}${ev.month}月${ev.day}日 <small class="hint">${ev.device_id ? `[${escapeHtml(ev.device_id)}]` : "[全局]"}</small></span>`;
      const btn = document.createElement("button");
      btn.className = "quiet";
      btn.textContent = "删除";
      btn.addEventListener("click", async () => {
        await api(`/api/v1/admin/events/${ev.id}`, { method: "DELETE" });
        await loadEvents();
        if (selectedDeviceId) refreshPreview(selectedDeviceId);
      });
      li.appendChild(btn);
      ul.appendChild(li);
    });
  }

  async function loadFirmwares() {
    firmwares = await api("/api/v1/admin/firmwares");
    const sel = $("cfg-target-fw");
    const prevVal = sel.value;
    sel.innerHTML = '<option value="">保持当前版本（不升级）</option>';
    firmwares.forEach((fw) => {
      const opt = document.createElement("option");
      opt.value = fw.version;
      opt.textContent = `v${fw.version} (${(fw.size_bytes / 1024).toFixed(0)} KB)`;
      sel.appendChild(opt);
    });
    if (prevVal) sel.value = prevVal;

    const ul = $("firmwares-list");
    ul.innerHTML = "";
    if (!firmwares.length) {
      const empty = document.createElement("li");
      empty.innerHTML = '<span class="hint">尚未上传签名固件包（上传 ESP-IDF 编译生成的 build/esp32_photo_frame.bin）</span>';
      ul.appendChild(empty);
      return;
    }
    firmwares.forEach((fw) => {
      const li = document.createElement("li");
      const kb = (fw.size_bytes / 1024).toFixed(1);
      const shortSha = (fw.sha256_hex || "").slice(0, 12);
      const notes = fw.notes ? ` · ${escapeHtml(fw.notes)}` : "";
      li.innerHTML = `
        <div class="fw-meta">
          <span class="fw-badge">v${escapeHtml(fw.version)}</span>
          <span>${kb} KB · sha256:${escapeHtml(shortSha)}…${notes}</span>
          <small class="hint">${escapeHtml((fw.created_at || "").slice(0, 19).replace("T", " "))}</small>
        </div>
      `;
      const actions = document.createElement("div");
      actions.className = "btn-row";
      const btnRollout = document.createElement("button");
      btnRollout.type = "button";
      btnRollout.textContent = "推送给全部设备";
      btnRollout.addEventListener("click", async () => {
        if (!confirm(`确定向全部已注册相框推送固件 v${fw.version} 吗？`)) return;
        const r = await api(`/api/v1/admin/firmwares/${encodeURIComponent(fw.id)}/rollout`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({}),
        });
        $("fw-status").classList.remove("error-text");
        $("fw-status").textContent = `已将 v${fw.version} 下发至 ${r.affected_devices} 台设备（将在下次唤醒同步时自动升级）`;
        await loadDevices();
      });
      const btnDel = document.createElement("button");
      btnDel.type = "button";
      btnDel.className = "quiet";
      btnDel.textContent = "删除";
      btnDel.addEventListener("click", async () => {
        if (!confirm(`确定删除固件包 v${fw.version} 吗？`)) return;
        await api(`/api/v1/admin/firmwares/${encodeURIComponent(fw.id)}`, { method: "DELETE" });
        await loadFirmwares();
        await loadDevices();
      });
      actions.appendChild(btnRollout);
      actions.appendChild(btnDel);
      li.appendChild(actions);
      ul.appendChild(li);
    });
  }

  function escapeHtml(s) {
    return String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  }

  $("login-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    $("login-error").textContent = "";
    token = $("admin-token-input").value.trim();
    try {
      await api("/api/v1/admin/server-key");
      sessionStorage.setItem(STORAGE_KEY, token);
      await enterDashboard();
    } catch (err) {
      $("login-error").textContent = err.message;
      token = "";
    }
  });

  $("btn-logout").addEventListener("click", logout);
  $("btn-preview-refresh").addEventListener("click", () => selectedDeviceId && refreshPreview(selectedDeviceId));
  $("btn-refresh-weather").addEventListener("click", async () => {
    await api("/api/v1/admin/weather/refresh", { method: "POST" });
    if (selectedDeviceId) refreshPreview(selectedDeviceId);
  });

  $("album-filter").addEventListener("change", loadPhotos);
  $("btn-album-links").addEventListener("click", async () => {
    const selectedDev = devices.find((d) => d.id === selectedDeviceId);
    const albumId = $("album-filter").value || selectedDev?.album_id || "default";
    const data = await api(`/api/v1/admin/albums/${encodeURIComponent(albumId)}/signed-links`);
    openSignedLinksModal(
      `相册下发链接清单 · ${albumId} (${data.count} 张)`,
      "以下为服务端签发的带有效期下载链接，可直接下发给设备或本地相册批量拉取。",
      data.photos || []
    );
  });
  $("btn-copy-links").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText($("signed-links-json").value);
      $("btn-copy-links").textContent = "已复制";
      setTimeout(() => { $("btn-copy-links").textContent = "复制链接清单"; }, 1500);
    } catch {
      $("signed-links-json").select();
    }
  });
  $("btn-close-links").addEventListener("click", () => $("signed-links-dialog").close());
  $("btn-new-album").addEventListener("click", async () => {
    const id = prompt("请输入相册 ID（仅字母数字短横线，如 travel）：");
    if (!id) return;
    const name = prompt("请输入相册名称（如 旅行相册）：") || id;
    await api("/api/v1/admin/albums", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id: id.trim(), name: name.trim() }),
    });
    await loadAlbums();
  });

  $("btn-server-key").addEventListener("click", async () => {
    const info = await api("/api/v1/admin/server-key");
    $("server-c-header").value = info.c_header;
    $("server-hex-pk").value = info.public_key_hex;
    $("server-key-dialog").showModal();
  });
  $("btn-close-server-key").addEventListener("click", () => $("server-key-dialog").close());

  $("btn-open-register").addEventListener("click", () => {
    $("reg-error").textContent = "";
    $("reg-pairing-json").value = "";
    $("register-dialog").showModal();
  });
  $("btn-cancel-register").addEventListener("click", () => $("register-dialog").close());

  $("reg-pairing-json").addEventListener("input", (e) => {
    try {
      const obj = JSON.parse(e.target.value);
      if (obj.device_id) $("reg-id").value = obj.device_id;
      if (obj.sign_pubkey_hex) $("reg-sign-pk").value = obj.sign_pubkey_hex;
      if (obj.kx_pubkey_hex) $("reg-kx-pk").value = obj.kx_pubkey_hex;
      if (obj.device_id && !$("reg-name").value) $("reg-name").value = obj.device_id;
    } catch {}
  });

  $("register-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    $("reg-error").textContent = "";
    try {
      const resp = await api("/api/v1/admin/devices", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          id: $("reg-id").value.trim(),
          name: $("reg-name").value.trim(),
          sign_pubkey_hex: $("reg-sign-pk").value.trim(),
          kx_pubkey_hex: $("reg-kx-pk").value.trim(),
          weather_city_name: $("reg-city").value.trim(),
          forecast_days: parseInt($("reg-days").value, 10),
          local_shared_code: $("reg-shared-code").value.trim() || null,
        }),
      });
      $("register-dialog").close();
      if (resp.initial_local_shared_code) {
        alert(`设备注册成功！本机管理端初始家庭共享码（仅展示一次）：${resp.initial_local_shared_code}`);
      }
      selectedDeviceId = resp.device.id;
      await loadDevices();
    } catch (err) {
      $("reg-error").textContent = err.message;
    }
  });

  $("device-config-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if (!selectedDeviceId) return;
    const hours = $("cfg-schedule").value.split(",").map((s) => s.trim()).filter(Boolean);
    const current = devices.find((x) => x.id === selectedDeviceId);
    const sleepPolicy = Object.assign({}, current?.sleep_policy || {}, {
      schedule_hours: hours,
      low_battery_pct: parseInt($("cfg-low-bat").value, 10),
      charging_interval_secs: parseInt($("cfg-charge-secs").value, 10),
      quiet_start_hour: parseInt($("cfg-quiet-start").value, 10),
      quiet_end_hour: parseInt($("cfg-quiet-end").value, 10),
    });
    const statusEl = $("cfg-status");
    statusEl.classList.remove("error-text");
    statusEl.textContent = "保存中...";
    try {
      const updated = await api(`/api/v1/admin/devices/${encodeURIComponent(selectedDeviceId)}`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          name: $("cfg-name").value.trim(),
          enabled: $("cfg-enabled").value === "true",
          display_mode: $("cfg-mode").value,
          album_id: $("cfg-album").value,
          rotation: parseInt($("cfg-rotation").value, 10),
          timezone: $("cfg-timezone").value.trim(),
          weather_city_name: $("cfg-city").value.trim(),
          forecast_days: parseInt($("cfg-forecast-days").value, 10),
          sleep_policy: sleepPolicy,
          local_shared_code: $("cfg-shared-code").value.trim() || null,
          target_fw_version: $("cfg-target-fw").value,
          shtc3_temp_offset_c: parseFloat($("cfg-temp-offset").value),
          show_indoor_sensor: $("cfg-show-indoor").checked,
          show_battery: $("cfg-show-battery").checked,
          allow_local_photo: $("cfg-allow-local-photo").checked,
          lock_server_url: $("cfg-lock-server").checked,
        }),
      });
      statusEl.textContent = `已保存远程覆写配置 (rev ${updated.config_revision})`;
      await loadDevices();
    } catch (err) {
      statusEl.classList.add("error-text");
      statusEl.textContent = `保存失败: ${err.message}`;
    }
  });

  $("btn-clear-pinned-photo").addEventListener("click", async () => {
    if (!selectedDeviceId) return;
    await api(`/api/v1/admin/devices/${encodeURIComponent(selectedDeviceId)}/push-photo`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ photo_id: null }),
    });
    await loadDevices();
  });

  $("btn-delete-device").addEventListener("click", async () => {
    if (!selectedDeviceId || !confirm(`确定删除设备 ${selectedDeviceId} 吗？`)) return;
    await api(`/api/v1/admin/devices/${encodeURIComponent(selectedDeviceId)}`, { method: "DELETE" });
    selectedDeviceId = null;
    await loadDevices();
  });

  $("photo-upload-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const file = $("photo-file").files[0];
    if (!file) return;
    const fd = new FormData();
    fd.append("file", file);
    if ($("photo-name").value.trim()) fd.append("name", $("photo-name").value.trim());
    fd.append("album_id", $("upload-album").value || "default");
    $("upload-status").textContent = "上传中...";
    try {
      await api("/api/v1/admin/photos", { method: "POST", body: fd });
      $("upload-status").textContent = "上传成功";
      $("photo-upload-form").reset();
      await loadPhotos();
      if (selectedDeviceId) refreshPreview(selectedDeviceId);
    } catch (err) {
      $("upload-status").textContent = `上传失败: ${err.message}`;
    }
  });

  $("task-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    await api("/api/v1/admin/tasks", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        title: $("task-title").value.trim(),
        device_id: $("task-scope").value || null,
      }),
    });
    $("task-title").value = "";
    await loadTasks();
    if (selectedDeviceId) refreshPreview(selectedDeviceId);
  });

  $("event-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const yearRaw = $("ev-year").value.trim();
    await api("/api/v1/admin/events", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        title: $("ev-title").value.trim(),
        kind: $("ev-kind").value,
        calendar_type: $("ev-cal").value,
        year: yearRaw ? parseInt(yearRaw, 10) : null,
        month: parseInt($("ev-month").value, 10),
        day: parseInt($("ev-day").value, 10),
        yearly: $("ev-yearly").checked,
        device_id: $("ev-scope").value || null,
      }),
    });
    $("ev-title").value = "";
    await loadEvents();
    if (selectedDeviceId) refreshPreview(selectedDeviceId);
  });

  $("fw-upload-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const file = $("fw-file").files[0];
    if (!file) return;
    const ver = $("fw-version").value.trim();
    if (!ver) return;
    const fd = new FormData();
    fd.append("file", file);
    fd.append("version", ver);
    if ($("fw-notes").value.trim()) fd.append("notes", $("fw-notes").value.trim());
    if ($("fw-rollout-all").checked) fd.append("rollout_all", "1");
    const statusEl = $("fw-status");
    statusEl.classList.remove("error-text");
    statusEl.textContent = "正在上传并计算 P-256 签名...";
    try {
      const resp = await api("/api/v1/admin/firmwares", { method: "POST", body: fd });
      const rolled = resp.rolled_out_devices ? `，已推送至 ${resp.rolled_out_devices} 台设备` : "";
      statusEl.textContent = `固件 v${resp.firmware.version} 上传并签名成功${rolled}`;
      $("fw-upload-form").reset();
      await loadFirmwares();
      await loadDevices();
    } catch (err) {
      statusEl.classList.add("error-text");
      statusEl.textContent = `上传失败: ${err.message}`;
    }
  });

  if (token) {
    enterDashboard().catch(logout);
  }
})();
