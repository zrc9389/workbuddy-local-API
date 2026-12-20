# WorkBuddy `V4.0.0-beta.1`

WorkBuddy `V4.0.0-beta.1` 是一套基于 **Rust 2024 / Tokio / Axum 0.8** 的单二进制推理网关与运维控制台，配合无构建依赖的原生 HTML / CSS / JavaScript 控制台界面，用于统一管理账号池、节点出口、每日定时任务、用量观测、移动配对与自检更新。

> 当前版本为 **`V4.0.0-beta.1`**（测试版，Cargo SemVer 标识为 `4.0.0-beta.1`）。

## 核心特性

- **单二进制低内存运行时**：8 个 Rust Workspace crate 编排，常驻内存约 `20 MB`（实测 Linux amd64 Release 构建）。
- **多协议推理网关**：兼容 `/v1/models`、`/v1/chat/completions`、`/v1/responses`（含 `/responses`）与 `/v1/messages`（Anthropic Messages 格式），支持流式 SSE 转发、故障自动切换与 `0–24h` 可调粘性会话。
- **内置纯 Rust 单出口代理内核（`wb-proxy-core`）**：原生支持 `VLESS / REALITY`、`Hysteria2`、`Trojan`、`Shadowsocks / SS2022`、`VMess`、`SOCKS5`、`HTTP`，遵循 Fail-Closed 单出口隔离原则（避免直连泄露真实出口 IP）。
- **账号池与 2 秒实时观测**：
  - 6 态统一语义色契约：正常/成功（绿 `s0`）、报错/超时/隔离/封号（红 `s1`）、跳过/冷却/待执行（橙 `s2`）、执行中（白 `s3`）、停用/休眠/无权限（灰 `s4`）、待回收/低额保护（蓝 `s5`）。
  - 支持账号级软/硬冷却与模型级冷却（`14003` / `11102` / `6004` / `429`）自动恢复；账号详情抽屉提供 **2 秒同步的「冷却模型与到期时间」面板**。
  - 支持单账号 JSON 导出（保留初始快照与当前状态）及勾选批量导出 ZIP。
- **每日任务错峰排程**：
  - 自动处理签到、活跃上报、猫猫旅行机（系统执行窗 `06:30–12:30`、二段回收窗 `14:00–23:15`，位于 `06:00–23:30` 保护边界内）、成长任务、夜猫子对话与访问令牌续期。
  - 支持 CST 零点自动滚动、跨号最小 45 秒间隔、失败退避重试、任务后置 `RefreshQueue` 余额校准。
- **安全控制面与移动端配对**：
  - 控制台采用 Cookie 会话 + CSRF 校验 + 乐观锁 `expected_revision`；登录防爆破支持 5 次失败触发 5 分钟 IP 锁。
  - 移动端控制通道基于 `WBS2 P-256 SPAKE2` + `TLS 1.3`（SPKI SHA-256 证书固定与热轮换）。
  - 数据通过 `SQLite WAL` 持久化，账号凭证独立落盘于 `data/auths/`。

## 目录结构

```text
workbuddy-rs/
├── Cargo.toml                  # Workspace 清单（version = 4.0.0-beta.1）
├── crates/
│   ├── wb-domain/              # 领域模型、时间工具、配置、任务与积分语义
│   ├── wb-storage/             # SQLite WAL 持久化与凭证隔离存储
│   ├── wb-proxy-core/          # 内置纯 Rust 多协议代理内核（含 LICENSE-SHOES-MIT）
│   ├── wb-egress/              # 节点订阅解析、出口绑定、Fail-Closed 护栏
│   ├── wb-upstream/            # 上游通信客户端、双栈指纹、SSE 解析与兼容脱敏
│   ├── wb-engine/              # 账号池选号、限流/冷却守卫、删除日志与刷新队列
│   ├── wb-api/                 # 推理网关、控制台 API、移动端 WBS2 API、自更新器
│   └── wb-app/                 # 单二进制入口、CLI 参数解析与后台任务编排
├── web/
│   ├── index.html              # 控制台入口
│   ├── styles/console-21.css   # 样式表（深色主题与动效）
│   └── js/
│       ├── api/bridge.js       # API/SSE 通信桥接层
│       └── console-21.js       # 控制台交互逻辑
├── deployment/linux/           # systemd 服务单元、部署/回滚脚本与配置示例
└── docs/                       # 架构设计与技术规范文档
```

## 环境要求

- **编译环境**：Rust `1.85+`（edition `2024`）、C 编译工具链（`boring` TLS 依赖 `cmake` / `clang` 或 `gcc` / `perl` 等常见构建工具）。
- **运行环境**：Linux `x86_64` / `arm64`（推荐 Ubuntu 22.04+ / Debian 12+），如需公网访问建议前置 Nginx / Caddy 做 HTTPS 反代。

## 快速开始

### 1. 编译与测试

```bash
# 运行全量单元测试
cargo test --workspace

# 编译 Release 单二进制
cargo build --release -p wb-app
```

编译产物位于 `target/release/wb-app`。

### 2. 启动服务

```bash
./target/release/wb-app \
  --listen 127.0.0.1:7862 \
  --mobile-listen 0.0.0.0:27864 \
  --data-dir ./data \
  --web-dir ./web
```

首次访问控制台时需设置管理员访问密钥（至少 6 位）；运行数据将自动初始化在 `./data` 目录中：

- `state.db`（SQLite WAL 运行状态、日志与偏好设置）
- `password.json`（管理员密钥 PBKDF2 哈希，切勿外泄或提交）
- `mobile-tls/`（TLS 1.3 证书与私钥，切勿外泄或提交）
- `auths/`（账号独立凭证存储，切勿外泄或提交）

### 3. CLI 参数说明

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--config <PATH>` | 无 | 可选 JSON 配置文件路径（参考 `deployment/linux/config.json.example`） |
| `--data-dir <DIR>` | `./data` | 运行状态、SQLite WAL、凭证与 TLS 证书目录 |
| `--web-dir <DIR>` | 无 | 静态控制台前端目录（一般指向仓库内 `./web`） |
| `--listen <ADDR>` | 配置文件 | 主 HTTP 控制面与推理网关监听地址（如 `127.0.0.1:7862`） |
| `--mobile-listen <ADDR>` | 配置文件 | 移动端 TLS 1.3 监听地址，填 `off` 可关闭 |
| `--reset-password` | `false` | 重置 `data/password.json` 并退出（重启后重新设密） |
| `--migrate-from <DIR>` | 无 | 从旧版 Go v3.2.2 JSON 状态目录只读迁移到 SQLite WAL 并退出 |
| `--import-vps <DIR>` | 无 | 启动时从只读快照目录导入 11 类状态数据 |
| `--import-only` | `false` | 仅打印导入 JSON 报告并退出，不启动监听 |
| `--no-auto-upstream` | `false` | 暂停后台自动上游任务调度 |

### 4. Linux `systemd` 与 Nginx 反代建议

- 服务模板与回滚脚本位于 `deployment/linux/`（`workbuddy-v4.service`、`deploy-and-rollback.sh`、`healthcheck.sh`、`config.json.example`）。
- 建议主监听绑定 `127.0.0.1`，由 Nginx 提供 HTTPS 反向代理，并开启 `gzip_proxied any;` 与 `application/json` 压缩以显著降低控制台 2 秒轮询带宽（`/panel/api/events/routing` SSE 需关闭 `proxy_buffering`）。

```nginx
gzip on;
gzip_proxied any;
gzip_types text/plain text/css application/json application/javascript;

location /panel/api/events/routing {
    proxy_pass http://127.0.0.1:7862;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_buffering off;
    proxy_read_timeout 3600s;
}
```

## 主要 API 接口概览

- **健康检查**：`GET /healthz`
- **推理网关**：`GET /v1/models`、`POST /v1/chat/completions`、`POST /v1/responses`、`POST /responses`、`POST /v1/messages`
- **认证**：`GET /auth/session`、`POST /auth/login`、`POST /auth/logout`、`POST /auth/password`
- **控制台观测与设置**：
  - `GET /panel/api/overview`、`POST /panel/api/refresh`、`GET /panel/api/telemetry`
  - `GET /panel/api/accounts`、`POST /panel/api/accounts/import`、`DELETE /panel/api/accounts/{uid}`、`GET /panel/api/accounts/{uid}/export`、`POST /panel/api/accounts/export-zip`、`POST /panel/api/accounts/{uid}/refresh`
  - `PATCH /panel/api/meta/accounts/{uid}`、`POST /panel/api/meta/accounts/{uid}/force-enable`、`POST /panel/api/meta/accounts/{uid}/bind`
  - `POST /panel/api/login/start`、`GET /panel/api/login/poll`
  - `GET /panel/api/egress`、`POST /panel/api/egress/probe`、`POST /panel/api/egress/test`、`POST /panel/api/egress/nodes/import`、`POST /panel/api/egress/nodes/{id}/test`
  - `POST /panel/api/egress/subscriptions`、`PATCH/DELETE /panel/api/egress/subscriptions/{id}`、`POST /panel/api/egress/subscriptions/{id}/refresh`
  - `GET /panel/api/maintenance/status`、`POST /panel/api/maintenance/run`、`POST /panel/api/maintenance/pause`
  - `GET /panel/api/models`、`POST /panel/api/models/refresh`、`POST /panel/api/models/{id}/probe`、`GET/POST /panel/api/model_policy`
  - `GET /panel/api/credits/history`、`GET /panel/api/usage`、`GET /panel/api/logs`
  - `GET/PATCH /panel/api/settings`、`GET/POST /panel/api/preferences`
  - `GET/PATCH /panel/api/pairing`、`POST /panel/api/pairing/code`、`POST /panel/api/pairing/tls/rotate`、`DELETE /panel/api/pairing/devices/{id}`
  - `GET /panel/api/version`、`GET/POST /panel/api/version/check`、`POST /panel/api/version/update`
  - `GET /panel/api/routing/recent`、`GET /panel/api/events/routing`（SSE）
- **移动端 TLS 1.3 (`WBS2`)**：`/api/v2/*`（配对、状态、账号、代理、任务、用量、日志、设置与设备管理）。

## 安全提示（上传 GitHub 前必读）

请勿将以下内容提交至公开仓库：

- `data/` 目录（含 `state.db`、`password.json`、`mobile-tls/`、`auths/`）
- 真实代理订阅 URL、节点密钥、服务器公网 IP 或账号导出 JSON/ZIP

`config.json.example` 仅作配置模板，仓库 `.gitignore` 已默认忽略运行时数据库、证书、密钥、构建目录及压缩包。

## 常见问题

1. **概览页「上下行」数值一直在波动怎么办？**
   `sysmon` 读取宿主机 `/proc/net/dev` 统计的是**整台服务器网卡总吞吐**，如果同机运行代理服务或其他进程也会计入曲线；同时建议为 Nginx 开启 `gzip_proxied any;` 与 `application/json` 压缩以减少控制台 2s 轮询带宽。
2. **账号池或账号出口搜索栏被 Chrome 自动填充？**
   可在「系统设置 → 常规设置 → 自动化维护」中开启「禁用搜索栏（防自动填充）」，开启后会移除并隐藏账号池与账号出口处的搜索栏（设置页本身已附带 `autocomplete="off"` 防误填属性）。
3. **忘记控制台访问密钥？**
   运行 `wb-app --reset-password --data-dir ./data` 后重启服务即可重新初始化密钥。

## 许可证

本项目基于 [MIT License](LICENSE) 开源；内嵌代理内核 `crates/wb-proxy-core` 中相关组件遵循 `crates/wb-proxy-core/LICENSE-SHOES-MIT`。
