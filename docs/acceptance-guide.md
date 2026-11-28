# 统一验收指南（Phase 1 ~ Phase 3）

本文档提供从零启动到真机联调的完整验收路径。执行一键脚本即可验证全部离线软件链路，随后可按需进行本地 Web 台联调、Linux/1Panel 上线与 ESP32-S3-PhotoPainter Rev2.0 真机烧录验收。

---

## 1. 一键自动化验收（本机 Mac/Linux）

在仓库根目录执行：

```sh
bash scripts/verify_all.sh
```

该脚本依次验证：
1. **Rust 服务端编译检查**：`cargo check --all-targets`（零警告、零错误）。
2. **Rust 全量单元 + 端到端集成测试**：覆盖 P-256 双向验签、`EPF1` 加密信封防篡改/防错误密钥、6 色 `palette4-v1` (192,054 B) 编解码、多时区夜间免打扰/充电/低电休眠计算、Open-Meteo 单城多日预报、相册不重复轮播与裁剪焦点、以及多机端到端同步（`200` 下发 -> `204` 去重 -> Nonce 重放 `401` 拦截 -> 吊销 `403` 拦截 -> 遥测历史记录）。
3. **离线渲染样张**：在 `output/` 生成 `sample-calendar.png` 与 `sample-photo.png`（800×480）。
4. **固件核心组件 C++17 宿主测试 + 跨语言互操作实测**：
   - 使用 `-Wall -Wextra -Werror` 编译与服务端同源协议组件 `firmware/components/frame_proto`；
   - 由 Rust 服务端动态生成临时密钥与 `EPF1` 画面/配置信封，交给 C++17 验证签名、ECDH+HKDF+AES-GCM 解密、PBKDF2 共享码校验与 180° 显存解码；
   - 由 C++17 动态生成设备私钥签署请求，反向交给 Rust 验证通过。
5. **仓库安全与敏感信息扫描**（排除 SoftAP 默认网关 `192.168.4.1` 后确认无静态私钥/私网 IP 泄漏）。

---

## 2. 本地 Web 管理控制台验收

1. 启动本地服务端（首次运行会在 `data/` 生成 `admin-token.txt` 与 `server-sign.pem`）：
   ```sh
   cd server
   cargo run --offline \
     --config 'source.crates-io.replace-with="rsproxy-sparse"' \
     --config 'source.rsproxy-sparse.registry="sparse+https://rsproxy.cn/index/"' \
     -- serve --host 127.0.0.1 --port 8765 --data-dir ../data
   ```
2. 浏览器访问 `http://127.0.0.1:8765/`，读取 `data/admin-token.txt` 登录。
3. 核对页面功能：
   - **服务器公钥弹窗**：可查看 65 字节 hex 及完整 `server_public_key.h`。
   - **注册相框**：支持直接输入或粘贴设备端导出的配对 JSON（`device_id`、`sign_pubkey_hex`、`kx_pubkey_hex`）。
   - **单机远程覆写**：独立设置天气城市名（支持纯城市名自动地理编码，无需手填经纬度）、预报天数（1~5）、订阅相册、显示模式、休眠时刻表、免打扰时段、SHTC3 校准偏移、远程重置本机共享码以及权限锁定开关；保存后 `config_revision` 递增。
   - **相册管理与裁剪焦点**：可新建相册、上传图片、切换构图焦点（偏上人像 / 居中 / 偏下）、点击「下发相框」后刷新 800×480 预览图实时生效。
   - **遥测看板**：设备连接同步后展示电量 % 曲线与 SHTC3 室内温湿度变化曲线及同步日志。
   - **固件远程升级 (OTA)**：支持上传 ESP-IDF 编译生成的 `esp32_photo_frame.bin`（自动校验 `0xE9` 镜像魔数与 3 MB 槽位上限并生成 P-256 签名），支持按单机在设备配置中指定目标版本或一键推送至全部设备。

---

## 3. Linux + 1Panel 部署验收

支持两种部署方式（二选一）：
- **方式 A（推荐，直接单二进制 + systemd）**：见 [deployment-1panel.md](deployment-1panel.md)。
- **方式 B（Docker 容器 + 1Panel 反向代理）**：
  ```sh
  docker build -t esp32-photo-server:latest ./server
  docker run -d --name esp32-photo \
    --restart unless-stopped \
    -p 127.0.0.1:8765:8765 \
    -v /opt/esp32-photo/data:/data \
    esp32-photo-server:latest
  ```
  1Panel 网站配置反向代理至 `http://127.0.0.1:8765`，开启 Let's Encrypt HTTPS 并配置 `client_max_body_size 25m;`、`proxy_buffering off;` 与 `proxy_read_timeout 180s;`（保障 OTA 固件流式下载不超时）。确认公网 `https://你的域名/healthz` 返回 `{"status":"ok","server_time":...}`。

---

## 4. ESP32-S3-PhotoPainter Rev2.0 固件编译与真机验收

### 4.1 注入服务器公钥并编译固件

将生产环境 `/opt/esp32-photo/data` 中的 `server-sign.pem` 对应公钥导出为头文件（注意：**仅拷贝公钥头文件 `server_public_key.h`，切勿拷贝私钥 `server-sign.pem` 到固件目录**）：

```sh
# 若在本地测试，将 ../data 替换为你的服务端数据目录（或直接使用 build-docker.sh）
bash firmware/build-docker.sh ./data
```

若本机已安装原生 **ESP-IDF v5.3.2**（如在 macOS 上可通过原生工具链加速编译并直连 USB 烧录），也可先通过服务端导出公钥头文件，再执行 `cd firmware && idf.py build` 完成编译；若未安装原生 ESP-IDF，`build-docker.sh` 会自动解析绝对 `DATA_DIR` 路径并调用 `espressif/idf:v5.3.2` 容器镜像完成交叉编译，产物位于 `firmware/build/esp32_photo_frame.bin`（及 `bootloader.bin`、`partition-table.bin`）。

### 4.2 USB 烧录（烧录前务必备份原厂整片 Flash）

> 提示：PhotoPainter Rev2.0 外壳提供 `KEY`、`BOOT`、`PWR` 三个按键（无独立 `RST` 键）。若开发板处于 Deep Sleep 导致电脑识别不到串口，可**长按 `KEY` 约 3 秒至绿灯常亮**进入 SoftAP 保持唤醒；或**拔掉 USB 等待 3 秒后按住 `BOOT` 键再插线**进入 ROM 下载模式（下载模式烧录完成后，建议拔线断电 3 秒再重新上电以清除 `BOOT` 锁存状态）。

使用 `esptool` 备份并写入 Rev2.0（16 MB Flash）：

```sh
PORT=/dev/ttyACM0
esptool --chip esp32s3 --port "$PORT" read-flash 0 0x1000000 original-flash-backup.bin
idf.py -C firmware -p "$PORT" flash monitor
```

### 4.3 真机联调与低功耗验收项

1. **首次配对与 SoftAP 本机管理端**：
   - 首次冷启动（无 Wi-Fi 配置）自动进入热点 `ESPPhoto-xxxxxx`；手机连接后打开 `http://192.168.4.1/`，用初始共享码 `000000` 登录。
   - 复制页面里的**配对 JSON**，粘贴到服务端 Web 台「+ 注册新相框」完成白名单注册，同时设置一个自定义的正式家庭共享码。
   - 在本机页面填写家庭 Wi-Fi 与你的 HTTPS 服务器根地址 `https://frame.example.org`，点「立即退出热点并连接服务端同步」。
2. **1-RTT 加密同步与传感器闭环**：
   - 串口日志应显示：引导时钟 `/healthz` -> 签名请求 `/api/v1/device/sync` -> 拉取 `/api/v1/device/config` 验签解密应用 `server_override` -> 关闭 Wi-Fi -> 写入 PSRAM 显存并刷屏 -> 关闭 EPD 与 AXP2101 外设轨 -> 进入 Deep Sleep。
   - 打开服务端 Web 台，确认该相框显示最新电量、SHTC3 室内温湿度和 `rev 2+` 状态。
3. **权限覆盖与锁定验证**：
   - 长按开发板 `KEY`（GPIO4）约 1.5 秒唤醒进入 SoftAP，用**旧初始码 `000000`** 应被拒绝，必须使用**服务端远程重置的新共享码**才能进入。
   - 进入后尝试修改服务器地址，应返回 `403` 并提示「服务端已锁定服务器地址」。
4. **签名 A/B 远程 OTA 与回滚验证**：
   - 在已刷入 `v0.3.0+`（含启用 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y` 的 Bootloader）的设备上，在 Web 控制台「固件远程升级 (OTA)」卡片上传新版本 `esp32_photo_frame.bin` 并推送。
   - 设备下次唤醒（或短按 `KEY` 唤醒）同步后，将自动前置验证 `X-OTA-Signature`，在非 USB 电量 `≥ 25%` 条件下流式写入备用 OTA 槽位并核对 SHA-256，随后重启进入新固件；首次成功连通服务端同步后即确认有效并取消回滚，若无法联网则下次复位自动回滚至原槽位。
5. **电池低功耗实测复核**：
   - Rev2.0 硬件中 AXP2101 的 `ALDO3` 向共用 I2C 总线上的音频编解码器供电，**严禁在睡眠前关闭 `ALDO3` 或 `DCDC1`**（否则会导致 I2C 被 ESD 二极管钳位锁死）。固件已在保持 `ALDO3` 的前提下对 `ES8311`/`ES7210` 发寄存器级软件休眠、用 RTC IO 锁低 `GPIO7` 功放脚、关闭 `ALDO4`（`EPD_VCC`）与未连接电源轨（`DCDC2..5`、`BLDO1/2`、`CPUSLDO`、`DLDO1/2`）、启用轻载自动 PFM 并将 EPD 5 根信号/控制线全部拉低防止反灌。
   - **Rev2.0 实测参考基线**（断开内部锂电池，USB-C `5.20V` 侧串接功率计）：单次 `HTTP 200` 同步+全屏六色刷新总耗时约 **`34 s`**、峰值约 `95 mA`、总耗能仅 **`~2.6 mWh/次`**；Deep Sleep 稳态底噪约为 **`2.5~2.6 mA`（`~13.1~13.4 mW`）**（该数值含 USB VBUS 路径开销，实际接锂电池脱线休眠功耗更低）。若需进一步针对不同硬件批次调优，可在确认原理图后微调 `firmware/components/bsp_rev2/src/axp2101.cpp` 并配合功率计复测唤醒与二次睡眠后的 I2C 传感器连通性。
