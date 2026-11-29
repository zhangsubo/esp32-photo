# esp32-photo · ESP32 六色墨水屏电子相框管理平台

面向 **Waveshare ESP32-S3-PhotoPainter Rev2.0**（7.3" `800×480` 六色 Spectra 6 墨水屏）的自部署低功耗电子相框与日历系统，包含 **Rust 单二进制服务端（含内嵌 Web 管理控制台）** 与 **独立 ESP-IDF v5.3.2 低功耗固件**。

---

## 核心特性

- **Rust 高性能服务端（`server/`）**
  - 基于 `axum` + SQLite WAL + `tiny-skia` + `cosmic-text` + `tyme4rs`，单二进制即可运行（内置 Web 控制台与字体渲染）。
  - 支持一服多机管理、多相册日轮播与裁剪焦点、公历/农历/节气/纪念日倒计时与待办渲染。
  - **纯城市名自动地理编码** + Open-Meteo 单城实况与多日预报缓存池；支持设备上报的 `SHTC3` 室内温湿度与 `AXP2101` 电池电量展示。
  - 支持 **七牛云 Kodo 私有存储桶** + 带有效期签名链接下发与缩略图加速；未配置时自动回退本地存储。
- **零信任双向验签 + 端到端加密（`EPF1`）**
  - 设备端持有独立 NIST P-256 密钥对（签名 + 密钥协商），每条上行请求签名并由服务端做 Nonce 防重放校验。
  - 服务端下行画面帧（`palette4-v1`，`192,054` B）与远程覆写配置采用临时 `ECDH-P256 + HKDF-SHA256 + AES-256-GCM` 端到端加密，并附加服务端 `ECDSA-P256` 签名；固件仅内置服务端公钥（参见 `firmware/main/server_public_key.h.example`）。
- **Rev2.0 独立低功耗 ESP-IDF 固件（`firmware/`）**
  - 脱离原厂语音/SSE 常连框架，采用 **服务端计算休眠时长 + 单次唤醒 1-RTT 同步 + 关 Wi-Fi 刷屏 + Deep Sleep**。
  - 适配 Rev2.0 `SPI3` 六色屏、`AXP2101` PMIC、`SHTC3` 温湿度传感器与 `RTC GPIO`（`BOOT`/`KEY`）唤醒。
  - 内置 `SoftAP` 本机管理端（`192.168.4.1`，`PBKDF2-HMAC-SHA256` 家庭共享码保护），支持远程参数高权限覆写与地址锁定。
  - **签名 A/B 远程 OTA 与自动回滚**：在 Web 控制台上传新固件 `.bin` 后服务端自动使用 P-256 私钥签发清单，设备唤醒时前置验签、流式写入备用 OTA 分区并校验 SHA-256；开启 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`，新固件首次连通服务端同步后确认有效，否则由 Bootloader 自动回滚。

---

## Rev2.0 真机功耗实测基准

测试条件：断开内部锂电池，5V 电源经 `POWER-Z KM003C`（空载校零 `0.0000 A`）接入相框 USB-C（`5.20 V`），直连本地服务端同步验证：

| 工况 | 实测耗时 | 电流 / 功率（@ 5.20 V USB-C） | 备注 |
|---|---|---|---|
| **单次完整同步 + 六色全屏刷新（`HTTP 200`）** | `~34 s` | 峰值 `~95 mA` / 单次约 **`2.6 mWh`** | 启动同步 ~7s + SPI 写缓冲 ~13s + 电荷泵刷屏 ~14s（刷屏阶段已关闭 Wi-Fi） |
| **Deep Sleep 稳态底噪** | 稳态 | **`2.53 ~ 2.57 mA`** / **`13.1 ~ 13.4 mW`** | 含 USB-C 输入路径静态开销；保持 `ALDO3` 供电确保共用 I2C 不钳位，同时关闭 `ALDO4`、未接负载轨、功放 `GPIO7` 与音频芯片软件休眠 |

> 脱离 USB 接入锂电池后可省去 PMIC 的 USB-C 输入路径静态损耗，按常规 `1800~2000 mAh` 锂电池、每日刷新 4 次估算，纯电池实际续航预计可达 **2~3 个月**。

---

## 仓库目录结构

```text
esp32-photo/
├── LICENSE                       # MIT 开源协议
├── README.md                     # 项目说明
├── server/                       # Rust 服务端、渲染引擎、密码学信封、Web 控制台与 Dockerfile
│   ├── Cargo.toml
│   ├── Cargo.lock
│   ├── Dockerfile
│   ├── src/                      # api / crypto / db / events / palette / qiniu / render / schedule / weather
│   └── static/                   # 内嵌 Web 管理控制台
├── firmware/                     # ESP32-S3-PhotoPainter Rev2.0 独立 ESP-IDF v5.3.2 固件
│   ├── CMakeLists.txt
│   ├── build-docker.sh           # 自动导出服务端公钥并调用本地 idf.py 或 Docker 编译
│   ├── partitions.csv
│   ├── sdkconfig.defaults
│   ├── components/
│   │   ├── bsp_rev2/             # Rev2.0 EPD、AXP2101、SHTC3、音频低功耗与 Deep Sleep 驱动
│   │   ├── frame_proto/          # 跨端共享 C++17 协议、EPF1 解密、OTA 清单验签、palette4 解码、配置合并与屏恢复状态机
│   │   └── portal/               # SoftAP 本机管理与配网页面
│   └── main/                     # 主状态机、NVS 密钥存储、HTTPS 同步客户端及 server_public_key.h.example
├── docs/                         # 生产部署与真机验收文档
│   ├── deployment-1panel.md
│   └── acceptance-guide.md
└── scripts/verify_all.sh         # 编译、单测（若本地存在）与安全扫描脚本
```

---

## 快速开始

### 1. 启动 Rust 服务端

首次启动会在指定 `--data-dir` 目录自动生成 `admin-token.txt`（控制台登录密码）与 `server-sign.pem`（服务端 P-256 主签名私钥）：

```sh
cd server
cargo run --release -- serve --host 127.0.0.1 --port 8765 --data-dir ../data
```

控制台默认标题为 `ESP32 Photo 管理平台`，可通过 `--platform-name "我的相框"` 或环境变量 `ESP_PHOTO_PLATFORM_NAME` 自定义。

浏览器打开 `http://127.0.0.1:8765/`，输入 `data/admin-token.txt` 中的密码即可登录 Web 控制台。

### 2. 导出公钥并编译固件

> **刷机前务必先用 `esptool` 备份原厂 16 MB Flash**，具体按键进入下载模式方法见 [docs/acceptance-guide.md](docs/acceptance-guide.md)。

使用配套脚本从服务端数据目录导出 `firmware/main/server_public_key.h`（仅含公钥，不含私钥）并编译 `esp32s3` 固件：

```sh
# 若本机已安装 ESP-IDF v5.3.2 则直接本地编译；否则自动通过 espressif/idf:v5.3.2 Docker 编译
bash firmware/build-docker.sh ./data
```

编译产物位于 `firmware/build/esp32_photo_frame.bin`。

### 3. 远程固件升级 (OTA)

完成一次含回滚支持的 USB 烧录（`v0.3.0+`，已启用 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`）后，后续升级无需拆壳插线：

1. 修改固件代码并递增 `firmware/main/sync_client.h` 中的 `kFirmwareVersion`（如 `0.3.1`），执行编译生成 `firmware/build/esp32_photo_frame.bin`。
2. 登录 Web 控制台，在底部 **「固件远程升级 (OTA)」** 卡片上传 `.bin`、填写对应版本号，勾选全量推送或在单机配置下拉框指定目标版本（服务端自动校验 `0xE9` 镜像头与 3 MB 槽位上限并用 P-256 私钥签发清单）。
3. 设备下次定时唤醒（或短按 `KEY` 唤醒）时，先用内置公钥验签并流式写入备用 OTA 分区（未插 USB 且电量 `< 25%` 时自动延迟），核对字节数与 SHA-256 无误后重启；新固件首次连通服务端同步即确认有效，若异常无法联网则由 Bootloader 自动回滚至上一正常槽位。

### 4. 更多文档

- **Linux + 1Panel HTTPS 反向代理生产部署**：[docs/deployment-1panel.md](docs/deployment-1panel.md)
- **Rev2.0 烧录步骤、SoftAP 配对与低功耗验收细节**：[docs/acceptance-guide.md](docs/acceptance-guide.md)

---

## 致谢

感谢 [XiaoCuan030117/remote-album](https://github.com/XiaoCuan030117/remote-album) 项目为本项目的架构与六色墨水屏压缩渲染、恢复状态机设计提供宝贵思路。

---

## 开源协议

本项目基于 **MIT License** 开源，详见 [LICENSE](LICENSE)。
