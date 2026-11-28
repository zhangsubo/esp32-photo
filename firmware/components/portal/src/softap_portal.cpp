#include "portal/softap_portal.h"
#include "frame_proto/palette4.h"

#include <atomic>
#include <cstring>
#include <vector>

#include "cJSON.h"
#include "esp_event.h"
#include "esp_http_server.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

namespace portal {
namespace {
constexpr char TAG[] = "softap_portal";

struct RuntimeState {
    PortalContext* ctx = nullptr;
    std::atomic<int64_t> last_activity_us{0};
    std::atomic<bool> sync_requested{false};
};

void touch(RuntimeState* st) {
    st->last_activity_us.store(esp_timer_get_time());
}

bool check_shared_code(httpd_req_t* req, const frame_proto::config::EffectiveConfig& cfg) {
    char code[64] = {};
    if (httpd_req_get_hdr_value_str(req, "X-Shared-Code", code, sizeof(code)) != ESP_OK) {
        return false;
    }
    if (cfg.shared_code_hash.empty()) {
        // Brand-new unprovisioned device before first cloud sync uses bootstrap PIN "000000".
        return std::strcmp(code, "000000") == 0;
    }
    return frame_proto::config::verify_shared_code(code, cfg.shared_code_hash);
}

esp_err_t send_json(httpd_req_t* req, const char* status, const std::string& json) {
    httpd_resp_set_status(req, status);
    httpd_resp_set_type(req, "application/json; charset=utf-8");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    return httpd_resp_send(req, json.c_str(), json.size());
}

const char kIndexHtml[] = R"HTML(<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>相框本机管理端</title>
<style>
body{font-family:sans-serif;max-width:560px;margin:20px auto;padding:0 14px;background:#f5f3ed;color:#1a1a1a}
.card{background:#fff;border:1px solid #ddd;border-radius:8px;padding:14px;margin-bottom:14px}
input,textarea,button{width:100%;box-sizing:border-box;padding:8px;margin:6px 0;font-size:14px}
button{background:#aa2926;color:#fff;border:none;border-radius:6px;cursor:pointer}
button.q{background:#e5e2d8;color:#222}
.err{color:#b91c1c;font-size:13px}.ok{color:#1f7a42;font-size:13px}.hint{color:#666;font-size:12px}
</style>
</head>
<body>
<h2>遥寄书 Pro · 本机管理端</h2>
<div id="login" class="card">
  <label>家庭共享码（未连接云端前默认 000000）
    <input id="code" type="password" placeholder="输入家庭共享码">
  </label>
  <button id="btn-auth" type="button">验证进入</button>
  <p id="lerr" class="err"></p>
</div>
<div id="panel" hidden>
  <div class="card">
    <h3>本机状态与配对信息</h3>
    <div id="stat" class="hint"></div>
    <label>配对 JSON（复制粘贴到服务端控制台「注册新相框」）
      <textarea id="pair" rows="4" readonly></textarea>
    </label>
  </div>
  <div class="card">
    <h3>Wi-Fi 配网</h3>
    <div id="ssids" class="hint"></div>
    <input id="ssid" placeholder="Wi-Fi 名称 (SSID)">
    <input id="pass" type="password" placeholder="Wi-Fi 密码（开放网络留空）">
    <button id="btn-wifi" type="button">保存 Wi-Fi</button>
    <button id="btn-clear" class="q" type="button">清空已存 Wi-Fi</button>
  </div>
  <div class="card">
    <h3>服务器地址</h3>
    <input id="srv" placeholder="https://frame.example.org">
    <button id="btn-srv" type="button">保存服务器地址</button>
    <p id="srv-hint" class="hint"></p>
  </div>
  <div class="card">
    <button id="btn-sync" type="button">立即退出热点并连接服务端同步</button>
    <p id="msg" class="ok"></p>
  </div>
</div>
<script>
const $=id=>document.getElementById(id);
let sc='';
async function api(p,opt={}){
  const h=Object.assign({},opt.headers||{},{'X-Shared-Code':sc});
  const r=await fetch(p,Object.assign({},opt,{headers:h}));
  const t=await r.text();
  if(!r.ok)throw new Error((JSON.parse(t).detail)||r.status);
  return JSON.parse(t);
}
$('btn-auth').onclick=async()=>{
  sc=$('code').value.trim();$('lerr').textContent='';
  try{
    const d=await api('/api/local/status');
    $('login').hidden=true;$('panel').hidden=false;
    $('stat').textContent=`电量 ${d.battery_pct}% (${d.battery_mv}mV) · 室温 ${d.indoor_temp_c.toFixed(1)}°C / ${d.indoor_hum_pct.toFixed(0)}% · 云端配置版本 rev ${d.applied_server_revision}`;
    $('pair').value=JSON.stringify({device_id:d.device_id,sign_pubkey_hex:d.sign_pubkey_hex,kx_pubkey_hex:d.kx_pubkey_hex});
    $('ssids').textContent='已保存网络: '+(d.saved_ssids.length?d.saved_ssids.join(', '):'无');
    $('srv').value=d.server_url||'';
    if(d.lock_server_url){$('srv').disabled=true;$('btn-srv').disabled=true;$('srv-hint').textContent='已由服务端远程锁定，无法在本机修改（服务端权限高于本机）。';}
  }catch(e){$('lerr').textContent='共享码错误';}
};
$('btn-wifi').onclick=async()=>{
  await api('/api/local/wifi',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({ssid:$('ssid').value.trim(),password:$('pass').value})});
  $('msg').textContent='Wi-Fi 已保存';$('btn-auth').click();
};
$('btn-clear').onclick=async()=>{await api('/api/local/wifi',{method:'DELETE'});$('btn-auth').click();};
$('btn-srv').onclick=async()=>{
  try{await api('/api/local/server',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({server_url:$('srv').value.trim()})});$('msg').textContent='服务器地址已更新';}
  catch(e){alert(e.message);}
};
$('btn-sync').onclick=async()=>{await api('/api/local/sync',{method:'POST'});$('msg').textContent='正在切回同步...';};
</script>
</body>
</html>)HTML";

esp_err_t handle_index(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    httpd_resp_set_type(req, "text/html; charset=utf-8");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    return httpd_resp_send(req, kIndexHtml, HTTPD_RESP_USE_STRLEN);
}

esp_err_t handle_status(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    cJSON* root = cJSON_CreateObject();
    cJSON_AddStringToObject(root, "device_id", st->ctx->device_id.c_str());
    cJSON_AddStringToObject(root, "sign_pubkey_hex", st->ctx->sign_pubkey_hex.c_str());
    cJSON_AddStringToObject(root, "kx_pubkey_hex", st->ctx->kx_pubkey_hex.c_str());
    cJSON_AddStringToObject(root, "server_url", st->ctx->effective_cfg.server_url.c_str());
    cJSON_AddBoolToObject(root, "lock_server_url", st->ctx->effective_cfg.lock_server_url);
    cJSON_AddBoolToObject(root, "allow_local_photo", st->ctx->effective_cfg.allow_local_photo);
    cJSON_AddNumberToObject(root, "applied_server_revision", double(st->ctx->effective_cfg.applied_server_revision));
    cJSON_AddNumberToObject(root, "battery_mv", st->ctx->battery_mv);
    cJSON_AddNumberToObject(root, "battery_pct", st->ctx->battery_pct);
    cJSON_AddBoolToObject(root, "charging", st->ctx->charging);
    cJSON_AddNumberToObject(root, "indoor_temp_c", st->ctx->indoor_temp_c);
    cJSON_AddNumberToObject(root, "indoor_hum_pct", st->ctx->indoor_hum_pct);
    cJSON* arr = cJSON_AddArrayToObject(root, "saved_ssids");
    for (const auto& s : st->ctx->saved_ssids) {
        cJSON_AddItemToArray(arr, cJSON_CreateString(s.c_str()));
    }
    char* printed = cJSON_PrintUnformatted(root);
    std::string out = printed ? printed : "{}";
    cJSON_free(printed);
    cJSON_Delete(root);
    return send_json(req, "200 OK", out);
}

std::string read_body(httpd_req_t* req, size_t max_len) {
    if (req->content_len == 0 || req->content_len > max_len) return {};
    std::string buf(req->content_len, '\0');
    size_t got = 0;
    while (got < req->content_len) {
        int r = httpd_req_recv(req, buf.data() + got, req->content_len - got);
        if (r <= 0) return {};
        got += size_t(r);
    }
    return buf;
}

esp_err_t handle_add_wifi(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    const std::string body = read_body(req, 512);
    cJSON* json = cJSON_Parse(body.c_str());
    if (!json) return send_json(req, "400 Bad Request", R"({"detail":"JSON 无效"})");
    cJSON* s = cJSON_GetObjectItemCaseSensitive(json, "ssid");
    cJSON* p = cJSON_GetObjectItemCaseSensitive(json, "password");
    std::string ssid = cJSON_IsString(s) ? s->valuestring : "";
    std::string pass = cJSON_IsString(p) ? p->valuestring : "";
    cJSON_Delete(json);
    if (ssid.empty() || !st->ctx->on_add_wifi || !st->ctx->on_add_wifi(ssid, pass)) {
        return send_json(req, "400 Bad Request", R"({"detail":"Wi-Fi 保存失败"})");
    }
    st->ctx->saved_ssids.push_back(ssid);
    return send_json(req, "200 OK", R"({"ok":true})");
}

esp_err_t handle_clear_wifi(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    if (st->ctx->on_clear_wifi) st->ctx->on_clear_wifi();
    st->ctx->saved_ssids.clear();
    return send_json(req, "200 OK", R"({"ok":true})");
}

esp_err_t handle_set_server(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    if (!frame_proto::config::can_local_edit_server_url(st->ctx->effective_cfg)) {
        return send_json(req, "403 Forbidden", R"({"detail":"服务端已锁定服务器地址，本机无权覆盖"})");
    }
    const std::string body = read_body(req, 512);
    cJSON* json = cJSON_Parse(body.c_str());
    cJSON* u = json ? cJSON_GetObjectItemCaseSensitive(json, "server_url") : nullptr;
    std::string url = cJSON_IsString(u) ? u->valuestring : "";
    if (json) cJSON_Delete(json);
    if (url.empty() || !st->ctx->on_set_server_url || !st->ctx->on_set_server_url(url)) {
        return send_json(req, "400 Bad Request", R"({"detail":"服务器地址保存失败"})");
    }
    st->ctx->effective_cfg.server_url = url;
    return send_json(req, "200 OK", R"({"ok":true})");
}

esp_err_t handle_local_frame(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    if (!frame_proto::config::can_local_upload_photo(st->ctx->effective_cfg)) {
        return send_json(req, "403 Forbidden", R"({"detail":"服务端策略已禁止本机传图"})");
    }
    if (req->content_len != frame_proto::palette4::kWireSize) {
        return send_json(req, "400 Bad Request", R"({"detail":"需上传 192054 字节 palette4-v1"})");
    }
    std::vector<uint8_t> buf(req->content_len);
    size_t got = 0;
    while (got < buf.size()) {
        int r = httpd_req_recv(req, reinterpret_cast<char*>(buf.data() + got), buf.size() - got);
        if (r <= 0) return send_json(req, "400 Bad Request", R"({"detail":"接收中断"})");
        got += size_t(r);
    }
    if (!st->ctx->on_local_frame || !st->ctx->on_local_frame(buf.data(), buf.size())) {
        return send_json(req, "400 Bad Request", R"({"detail":"画面校验或刷屏失败"})");
    }
    return send_json(req, "200 OK", R"({"ok":true})");
}

esp_err_t handle_trigger_sync(httpd_req_t* req) {
    auto* st = static_cast<RuntimeState*>(req->user_ctx);
    touch(st);
    if (!check_shared_code(req, st->ctx->effective_cfg)) {
        return send_json(req, "401 Unauthorized", R"({"detail":"共享码错误"})");
    }
    st->sync_requested.store(true);
    return send_json(req, "200 OK", R"({"ok":true})");
}

} // namespace

PortalOutcome run_softap_portal(PortalContext& ctx, uint32_t idle_timeout_ms) {
    RuntimeState st;
    st.ctx = &ctx;
    touch(&st);

    esp_netif_t* ap_netif = esp_netif_create_default_wifi_ap();
    wifi_init_config_t wcfg = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&wcfg));
    ESP_ERROR_CHECK(esp_wifi_set_storage(WIFI_STORAGE_RAM));

    std::string ap_ssid = "ESPPhoto-";
    if (ctx.device_id.size() > 6) {
        ap_ssid += ctx.device_id.substr(ctx.device_id.size() - 6);
    } else {
        ap_ssid += ctx.device_id;
    }

    wifi_config_t ap_cfg = {};
    std::strncpy(reinterpret_cast<char*>(ap_cfg.ap.ssid), ap_ssid.c_str(), sizeof(ap_cfg.ap.ssid) - 1);
    ap_cfg.ap.ssid_len = ap_ssid.size();
    ap_cfg.ap.max_connection = 4;
    ap_cfg.ap.authmode = WIFI_AUTH_OPEN;
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_AP));
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_AP, &ap_cfg));
    ESP_ERROR_CHECK(esp_wifi_start());

    httpd_config_t hcfg = HTTPD_DEFAULT_CONFIG();
    hcfg.max_uri_handlers = 10;
    hcfg.stack_size = 8192;
    httpd_handle_t server = nullptr;
    if (httpd_start(&server, &hcfg) == ESP_OK) {
        const httpd_uri_t uris[] = {
            {"/", HTTP_GET, handle_index, &st},
            {"/api/local/status", HTTP_GET, handle_status, &st},
            {"/api/local/wifi", HTTP_POST, handle_add_wifi, &st},
            {"/api/local/wifi", HTTP_DELETE, handle_clear_wifi, &st},
            {"/api/local/server", HTTP_POST, handle_set_server, &st},
            {"/api/local/frame", HTTP_POST, handle_local_frame, &st},
            {"/api/local/sync", HTTP_POST, handle_trigger_sync, &st},
        };
        for (const auto& u : uris) {
            httpd_register_uri_handler(server, &u);
        }
    }

    ESP_LOGI(TAG, "SoftAP portal active on SSID '%s' (http://192.168.4.1/)", ap_ssid.c_str());

    const int64_t timeout_us = int64_t(idle_timeout_ms) * 1000;
    while (!st.sync_requested.load()) {
        if ((esp_timer_get_time() - st.last_activity_us.load()) > timeout_us) {
            break;
        }
        vTaskDelay(pdMS_TO_TICKS(250));
    }

    if (server) httpd_stop(server);
    esp_wifi_stop();
    esp_wifi_deinit();
    if (ap_netif) esp_netif_destroy_default_wifi(ap_netif);

    return st.sync_requested.load() ? PortalOutcome::SyncRequested : PortalOutcome::IdleTimeout;
}

} // namespace portal
