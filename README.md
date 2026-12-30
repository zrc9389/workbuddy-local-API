# WorkBuddy V4.0.2

轻量、高性能的 **Rust 2024 / Tokio / Axum 0.8** 单二进制推理网关与运维控制台，配合无构建依赖的原生深色 Web 面板，一站式管理多账号池、单出口代理、模型策略、每日任务与插件生态。

## 界面预览

| 运行概览 · 实时路由 | 账号池 · 24h 热力图 |
| :---: | :---: |
| ![运行概览](docs/assets/overview.png) | ![账号池](docs/assets/accounts.png) |

| 模型查看 · 思考档位 | 系统设置 · 策略与限额 |
| :---: | :---: |
| ![模型查看](docs/assets/models.png) | ![系统设置](docs/assets/settings.png) |

*(以上截图均来自本地脱敏演示环境)*

## V4.0.2 更新摘要

- **首帧后断流「仅降权不冷却」**：15 分钟滑动窗口内累计首帧后传输断流达到阈值（设置页可配 `1–3 次`，默认 `2 次`）自动解绑该号全部粘性会话并按设定时长降权（`5–120 分钟`，默认 `30 分钟`，到期自动恢复）；调度优先选未降权账号，全部占满时仍可兜底服务，绝不冷却账号。
- **多标签智能共存与「降权」标签**：账号池新增紫色 `降权` 标签并支持最多 3 个标签共存，按优先级取最重要前 3 个（`低额冷却 > 限流冷却 > 节点超时 > 低额保护 > 降权 > 限流 N > 强行启用 > 执行中 > 正常`）；`封号`、`令牌隔离`、`已停用`、`系统停用`、`删除挂起`、`未绑冷却` 等终态互斥不堆叠无关标签。
- **设置页交互与版本状态对齐**：新增 `断流降权` 同卡分段切换卡片（`触发次数` / `降权时长`），底部拖动条与同排滑块卡片像素级对齐；归档 `V4.0.0` 为历史归档状态。

## V4.0.1 更新摘要

- **429 业务码细分与防雪崩**：完整接入腾讯 WorkBuddy 429 业务码分类，`6020/6021/6022/11134` 上游排队不再冻结账号；支持可配置的 **`6020` 有界退避等待（`0–60s`，默认 `20s`，等待时释放出口并发许可）** 与三档模式（`先等后切` / `仅同号等待` / `直接换号`），故障切换重试放宽至 `0–8 次`，中间排队重试不虚增报错率。
- **动态发包间隔与抖动**：`EgressGuard` 同号最小间隔（默认 `250ms`）与随机抖动上限（默认 `150ms`）支持 `0–2000ms` 热更新滑块，`acquire_timeout` 自适应缩放（`15–60s`）。
- **传输层与凭据加固**：修复纯 Rust WebSocket Pong/Close 刷新隐患，脱敏错误日志幂等保留 `(code=6020)` 与传输子类别，修复令牌轮换后 `creds.save` 吞错隐患（失败重试 + 脱敏告警）。
- **新功能与界面修复**：账号详情新增「账号总计存活」与「当前凭证存活」；夜猫子对话支持随机 CN 启用模型与合法思考档位（失败自动回退 `glm-5.2`）；修复版本变更记录切换残影及设置滑块 `min=0` 显示 Bug。

## 核心亮点

- **极致轻量与低延迟**：单二进制部署，`mimalloc v3` 主动内存回收、SQLite WAL 冷热键分离与凭据写穿缓存，常规常驻内存约 **8–12 MB**；大请求走零整包 DOM 流式快路径，空闲出口节点零等待直放。
- **多协议网关与容错自愈**：兼容 `/v1/models`、`/v1/chat/completions`、`/v1/responses`（含 `/responses`）与 `/v1/messages`；支持 `0–24h` 粘性会话、并发策略切换（均衡优先 / 缓存优先）、思考兜底滑块、工具调用配对自愈、偶发传输断流同号重试与低延迟选号拉取模型目录。
- **内置纯 Rust 单出口代理内核**：原生支持 `VLESS / REALITY`、`Hysteria2`（含 `pinSHA256` 严格证书钉扎与 `mport` 竞速）、`Trojan`、`Shadowsocks / SS2022`、`VMess`、`SOCKS5`、`HTTP`，默认 Fail-Closed 单出口隔离；支持订阅周期刷新联动全量测速与带日期历史轨迹。
- **便携精美的深色控制台**：原生 HTML / CSS / JS 零构建依赖，内置访问闸门开合动效、无闪烁可折叠侧栏、8 槽实时路由舞台、24h 滚动 CST 用量与模型冷却抽屉、原位合并告警日志及移动端 TLS 1.3（`WBS2 P-256 SPAKE2`）配对。
- **安全边界与官方插件**：Cookie + CSRF + 乐观锁、可信反代登录限流、数据目录 `0600/0700` 与全链路脱敏；内置 **`plugins/dev-monitor`**（开发者监控）与 **`plugins/gdrive-backup`**（Google 云盘备份）两款零外部依赖轻量插件，且应用内自更新仅原子替换 `wb-app` 二进制，绝不覆写插件或用户数据。

## 快速开始

### 从发布包运行（Linux x86_64）

```bash
unzip WorkBuddy-V4.0.2.zip -d /opt/workbuddy-v4
cd /opt/workbuddy-v4
chmod +x wb-app
./wb-app \
  --listen 127.0.0.1:7862 \
  --mobile-listen 0.0.0.0:27864 \
  --data-dir ./data \
  --web-dir ./web
```

首次访问控制台时设置管理员访问密钥（至少 6 位）。运行状态自动写入 `./data/`（含 `state.db`、`password.json`、`auths/`、`mobile-tls/`）。

### 从源码编译

需要 Rust `1.85+`（edition `2024`）及常用 C 构建工具（`cmake` / `clang` 或 `gcc` / `perl`）：

```bash
cargo test --workspace
cargo build --release -p wb-app
```

## 常用参数与部署提示

| 参数 | 说明 |
| :--- | :--- |
| `--config <PATH>` | 可选 JSON 配置文件（见 `deployment/linux/config.json.example`） |
| `--data-dir <DIR>` | 运行数据目录（默认 `./data`） |
| `--web-dir <DIR>` | 控制台静态文件目录（如 `./web`） |
| `--listen <ADDR>` | HTTP 控制面与推理网关监听地址 |
| `--mobile-listen <ADDR>` | 移动端 TLS 1.3 监听地址，填 `off` 关闭 |
| `--reset-password` | 重置管理员密钥并退出 |
| `--no-auto-upstream` | 暂停后台自动上游任务调度 |

- **Linux `systemd`**：模板位于 `deployment/linux/workbuddy-v4.service`，已配置 `WB_EXIT_ON_RESTART=1` 与 `RestartForceExitStatus=75`，确保控制台一键「更新并重启」可靠拉起新进程。
- **HTTPS 反代（Nginx）**：建议监听 `127.0.0.1` 并由 Nginx 提供 HTTPS，开启 `gzip_proxied any;`，对 `/panel/api/events/routing` 关闭 `proxy_buffering`；同时配置 `WB_TRUSTED_PROXIES=127.0.0.1,::1` 与 `WB_COOKIE_SECURE=1`。
- **升级说明**：`V4.0.1`、`V4.0.0` 及 `V4.0.0-beta.*` 用户可直接在「版本管理 → 检查更新」热更新至 `V4.0.2`；应用内自更新仅原子替换 `wb-app` 并保留 `.bak` 回滚副本，不会触碰 `data/plugins/` 或 `state.db`。

## 主要接口

- **健康检查**：`GET /healthz`
- **推理网关**：`GET /v1/models`、`POST /v1/chat/completions`、`POST /v1/responses`、`POST /responses`、`POST /v1/messages`
- **控制台与插件**：`/auth/*`、`/panel/api/*`（账号、出口/订阅、模型与禁用策略、任务、用量、日志、设置、移动端配对、插件与版本管理）、`/api/v2/*`（移动端 `WBS2`）

## 目录结构

```text
workbuddy-rs/
├── crates/             # 8 个 Rust Workspace crate（领域/存储/代理内核/出口/上游/调度/API/入口）
├── web/                # 无构建依赖的原生控制台前端
├── plugins/            # 官方轻量插件（dev-monitor、gdrive-backup）
├── deployment/linux/   # systemd 服务模板、配置示例与部署脚本
└── docs/assets/        # 脱敏界面预览截图
```

## 安全提示

切勿提交或泄露 `data/` 目录（数据库、访问密钥哈希、账号凭证、TLS 私钥）、真实代理订阅、节点密钥或服务器公网 IP。

## 许可证

本项目基于 [MIT License](LICENSE) 开源；内嵌代理内核 `crates/wb-proxy-core` 中相关组件遵循 `crates/wb-proxy-core/LICENSE-SHOES-MIT`。
