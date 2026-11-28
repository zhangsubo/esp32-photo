# 博博的相框 PRO 管理平台 · esp32-photo

面向 **Waveshare ESP32-S3-PhotoPainter Rev2.0**（800×480 六色墨水屏）的自部署相框系统，包含完整的 Rust 服务端（**博博的相框 PRO 管理平台**）、内嵌 Web 控制台、独立 ESP-IDF 低功耗固件以及跨语言密码学互操作测试：

- **Rust 高性能单二进制服务端（`server/`）**：基于 `axum` + `SQLite` + `tiny-skia` + `cosmic-text` + `tyme4rs`，支持一服多机、多相册日轮播与裁剪焦点、纯城市名自动地理编码 + Open-Meteo 单城实况与多日预报缓存池、遥测趋势看板，以及 **七牛云私有存储桶 + 带有效期签名链接下发**（未配置时自动回退本地存储）。
- **双向验签 + 端到端加密（`EPF1`）**：
  - 设备使用各自独立的 P-256 私钥对上行请求签名，服务端按白名单公钥验签并用 SQLite Nonce 防重放；
  - 服务端使用主签名私钥对下行载荷签名，并通过临时 ECDH-P256 + HKDF-SHA256 + AES-256-GCM 为目标设备端到端加密下发的 `palette4-v1`（`192,054` B）画面帧与远程覆写配置；设备使用内置服务端公钥先验签、再用本机 ECDH 私钥解密。
- **独立低功耗固件（`firmware/`）**：
  - 脱离原厂小智固件独立构建，适配 Rev2.0 SPI3 墨水屏、AXP2101 PMIC、SHTC3 室内温湿度与 RTC 按键；
  - 支持单次唤醒 1-RTT 同步 + PSRAM 直刷 + 关 Wi-Fi 刷屏 + AXP2101 断外设轨 + Deep Sleep（按服务端时刻表/免打扰/充电/低电策略休眠）；
  - 内置 SoftAP 本机管理端，受家庭共享码（PBKDF2-HMAC-SHA256）保护，且权限严格低于服务端远程覆写配置。

## 目录结构

```text
esp32-photo/
├── server/                 # Rust 服务端、渲染引擎、密码学信封、内嵌 Web 台与 Dockerfile
├── firmware/               # ESP32-S3-PhotoPainter Rev2.0 独立 ESP-IDF 固件
│   ├── components/
│   │   ├── frame_proto/    # 跨端共享 C++17 协议/EPF1/palette4/配置合并/恢复状态机
│   │   ├── bsp_rev2/       # Rev2.0 EPD、AXP2101、SHTC3 与 Deep Sleep 驱动
│   │   └── portal/         # 本机 SoftAP 管理页面与共享码验证
│   ├── main/               # 固件主状态机、NVS 密钥管理与 HTTPS 客户端
│   └── host_tests/         # C++17 宿主单测 + Rust <-> C++17 跨语言加密互操作实测
├── scripts/verify_all.sh   # 一键统一验收脚本
├── docs/                   # Linux/1Panel 部署与统一验收文档
├── AGENTS.md               # Agent 项目入口与工程边界
└── CLAUDE.md               # Claude Code 适配入口
```

## 一键验收与快速启动

```sh
# 1. 运行全套验证（Rust 单测/集成测试 + 样张渲染 + C++17 单测 + Rust<->C++17 互操作实测）
bash scripts/verify_all.sh

# 2. 启动服务端（首次启动自动在 data/ 生成 admin-token.txt 与 server-sign.pem）
cd server
cargo run --offline \
  --config 'source.crates-io.replace-with="rsproxy-sparse"' \
  --config 'source.rsproxy-sparse.registry="sparse+https://rsproxy.cn/index/"' \
  -- serve --host 127.0.0.1 --port 8765 --data-dir ../data
```

更多说明：
- 统一验收流程（含固件 Docker 编译、真机烧录与低功耗/权限覆写测试）：[docs/acceptance-guide.md](docs/acceptance-guide.md)
- Linux + 1Panel 反向代理与 HTTPS 部署：[docs/deployment-1panel.md](docs/deployment-1panel.md)
