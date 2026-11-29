# Linux + 1Panel 生产部署指南（ESP32 Photo 管理平台）

本文档描述如何将 **ESP32 Photo 管理平台**（`esp32-photo` Rust 服务端）以单二进制方式部署到 Linux 服务器，并通过 1Panel 面板的 OpenResty 托管 HTTPS 反向代理。

> 安全提示：请将示例中的 `frame.example.org`、`/opt/esp32-photo`、`espphoto` 替换为你的实际域名、目录与系统用户。切勿把真实域名、IP、Token 或 `.pem` 私钥写入版本库。

---

## 1. 准备运行环境与中文字体

在 Linux 服务器（如 Debian / Ubuntu）安装中文字体供 800×480 画面渲染使用：

```sh
sudo apt-get update
sudo apt-get install -y fonts-noto-cjk ca-certificates
```

确认字体文件存在（服务端默认自动查找以下路径，也可通过环境变量 `ESP_PHOTO_FONT` 显式指定）：
- `/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc`
- `/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc`

---

## 2. 编译 Release 二进制

在构建机（同架构 Linux 或交叉编译环境）执行：

```sh
cd server
cargo build --release
```

产物为单个可执行文件 `server/target/release/esp32-photo-server`（静态资源与管理端 Web 页面已编译内嵌，无需额外拷贝前端目录）。

将二进制部署到目标目录，并创建独立运行用户与数据目录：

```sh
sudo useradd --system --home /opt/esp32-photo --shell /usr/sbin/nologin espphoto
sudo mkdir -p /opt/esp32-photo/bin /opt/esp32-photo/data
sudo cp esp32-photo-server /opt/esp32-photo/bin/
sudo chown -R espphoto:espphoto /opt/esp32-photo
sudo chmod 700 /opt/esp32-photo/data
```

---

## 3. 配置 systemd 守护进程

创建 `/etc/systemd/system/esp32-photo.service`：

```ini
[Unit]
Description=ESP32 Photo Frame Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=espphoto
Group=espphoto
WorkingDirectory=/opt/esp32-photo
Environment=RUST_LOG=info
# 可选：自定义 Web 管理平台标题（默认：ESP32 Photo 管理平台）
# Environment=ESP_PHOTO_PLATFORM_NAME=我的相框管理平台
# 若使用自定义字体路径可取消下行注释：
# Environment=ESP_PHOTO_FONT=/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc
# 可选：启用七牛云私有存储桶（不配置则默认使用本地存储；严禁将真实 AK/SK 提交进仓库）
# Environment=QINIU_ACCESS_KEY=<your-qiniu-ak>
# Environment=QINIU_SECRET_KEY=<your-qiniu-sk>
# Environment=QINIU_BUCKET=<your-private-bucket>
# Environment=QINIU_DOMAIN=https://img.example.org
# Environment=QINIU_REGION=z0
# Environment=QINIU_KEY_PREFIX=esp32-photo/
# Environment=QINIU_LINK_TTL_SECS=600
# Environment=QINIU_DELETE_ON_REMOVE=true
ExecStart=/opt/esp32-photo/bin/esp32-photo-server serve \
  --host 127.0.0.1 \
  --port 8765 \
  --data-dir /opt/esp32-photo/data
Restart=on-failure
RestartSec=3
UMask=0077
NoNewPrivileges=true

[Install]
WantedBy=multi-user.target
```

启动并查看首次生成的密钥：

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now esp32-photo
sudo systemctl status esp32-photo

# 查看 Web 管理台登录凭证（妥善保存，勿泄露）
sudo cat /opt/esp32-photo/data/admin-token.txt

# 导出编译固件所需的服务器内置公钥头文件（可复制进固件工程）
sudo -u espphoto /opt/esp32-photo/bin/esp32-photo-server \
  export-server-key --data-dir /opt/esp32-photo/data
```

---

## 4. 在 1Panel 中配置 OpenResty 反向代理与 HTTPS

1. 登录 1Panel -> **网站** -> **创建网站** -> 选择 **反向代理**。
2. 主域名填写你的域名（例如 `frame.example.org`），代理目标填写 `http://127.0.0.1:8765`。
3. 启用 **HTTPS**（在 1Panel 申请并开启 Let's Encrypt 自动续签；注意 ESP32 固件端内置 Mozilla 根证书束，确保证书链完整）。
4. 打开该站点的 **配置文件（Nginx/OpenResty 配置）**，检查或补充以下设置：
   - 允许手机上传高清原图：`client_max_body_size 25m;`
   - 关闭代理缓冲、延长读取超时（保障慢速 Wi-Fi 下 OTA 固件流式下载不超时）并保留真实头信息：

```nginx
location / {
    proxy_pass http://127.0.0.1:8765;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    client_max_body_size 25m;
    proxy_buffering off;
    proxy_read_timeout 600s;
}
```

> **安全建议**：OpenResty / 1Panel 防火墙可仅对 `/api/v1/device/` 放行设备高频访问，对 `/` 与 `/api/v1/admin/` 可额外叠加 1Panel 访问限制或仅允许家庭/VPN 网段访问。

---

## 5. 备份与私钥管理规范

需要完整备份 `/opt/esp32-photo/data/` 目录（建议先 `systemctl stop esp32-photo` 再打包备份）：
- `server-sign.pem`：一旦丢失或轮换，所有已烧录旧公钥的固件均无法通过验签，必须重新编译烧录固件或通过 USB 恢复。
- `calendar.sqlite3`：包含已登记设备公钥、远程覆写配置版本、相册索引、待办与纪念日。
- `photos/` 与 `thumbs/`：已上传的原图与缩略图文件。
- `firmwares/`：已上传并签名的远程 OTA 固件镜像。
- `admin-token.txt`：服务端管理台令牌。
