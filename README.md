# WorkBuddy `V4.0.0-beta.5`

WorkBuddy `V4.0.0-beta.5` 是一套基于 **Rust 2024 / Tokio / Axum 0.8** 的单二进制推理网关与运维控制台，配合无构建依赖的原生 HTML / CSS / JavaScript 控制台界面，用于统一管理账号池、节点出口、每日定时任务、用量观测、移动配对与自检更新。

> 当前版本为 **`V4.0.0-beta.5`**（预发布测试版 · 开发中，Cargo SemVer 标识为 `4.0.0-beta.5`）。

## 核心特性

- **单二进制极低内存运行时**：8 个 Rust Workspace crate 编排，Linux 切换至 `mimalloc v3`（`purge_delay=0`），`ConversationStore` 热缓存收敛至 `4 MiB / 32 条`，实测常驻内存约 `22–28 MB`。
- **多协议推理网关与缓存优先容错**：兼容 `/v1/models`（保留 `cn:/global:` 前缀）、`/v1/chat/completions`、`/v1/responses`（含 `/responses`）与 `/v1/messages`；支持 SSE 流式转发、`0–24h` 粘性会话持久化、**偶发传输抖动同号退避 `300ms` 重试 1 次保缓存**、**可调连败冷却阈值（3–10 次滑块）**，以及上游单账号 `401/403 → 502` 防外层渠道误熔断。
- **内置纯 Rust 单出口代理内核（`wb-proxy-core`）**：原生支持 `VLESS / REALITY`、`Hysteria2`、`Trojan`、`Shadowsocks / SS2022`、`VMess`、`SOCKS5`、`HTTP`，默认 Fail-Closed 单出口隔离；TLS 根证书与配置 `OnceLock` 缓存、TCP/Hysteria2 `mport` 错峰竞速与 `AbortOnDrop` 清理、双 `204` 测速重试。
- **双域模型目录与账号池**：自动校正 `domain ↔ realm`，缺失模型提供 `24h` 宽限保留（`missing_since`）与大小写去重；支持 6 态语义色契约、模型级冷却 2 秒同步抽屉、ZIP 压缩包导入与同名覆盖。
- **每日任务错峰排程**：令牌续期/签到/活跃/猫猫旅行首窗统一前移至 `05:00 CST`，仅夜猫子限夜间窗口并去掉 `00:00` 处分割线；支持 CST 零点滚动、失败退避与任务后置余额校准。
- **高信号节流日志与控制台精修**：内置零额外内存表节流日志（覆盖同号重试、切换、失败、`503`、401 续期隔离、冷却、模型同步与任务异常），支持 `1–7 天` 留存、磁盘最低预留保护与每页 `25` 条分页；概览「实时路由」固定 8 槽同轴舞台 +「最近调用」4 行原地轻量粒子消散；系统设置新增「自动分配节点」（默认关闭，按最低延迟 1:1 绑定空闲健康节点，超量保持未绑定冷却）。
- **OpenAI 流式快路径与内存优化**：新增 `/v1/chat/completions` `>256 KB` 零整包 DOM 流式快路径，结合 `mimalloc v3` `allow_thp=0`、`minimal_purge_size=64 KiB` 与阻塞线程主动回收，显著降低多 MB 并发内存与 CPU 占用。
- **插件宿主与内置官方插件**：支持官方防伪徽章、`exclusive_group` 互斥隔离、诊断快照与日志写入权限，全量插件性能与流量统一计入概览统计；发布包内置 **`plugins/dev-monitor`**（开发者监控）与 **`plugins/gdrive-backup`**（Google 云盘备份，自建 OAuth + `drive.file` + 历史无上限保留）两款零外部依赖官方插件（含源码与 Linux amd64 预编译二进制）。
- **安全控制面与移动端配对**：控制台采用 Cookie 会话 + CSRF 校验 + 乐观锁 `expected_revision` + 登录防爆破 IP 锁；移动端支持 `WBS2 P-256 SPAKE2` + `TLS 1.3` 证书固定与热轮换；数据落盘 `SQLite WAL`，凭证独立隔离存储。

## 目录结构

```text
workbuddy-rs/
├── Cargo.toml                  # Workspace 清单（version = 4.0.0-beta.5）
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
└── plugins/                    # 官方零外部依赖轻量插件（dev-monitor、gdrive-backup）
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

- **登录限流与可信反代**：默认只使用 TCP 对端地址作为登录限流键，不信任任意客户端提交的 `X-Forwarded-For` / `X-Real-IP`。经本机 Nginx 反代时，在 systemd 服务中显式配置精确代理地址，例如 `Environment=WB_TRUSTED_PROXIES=127.0.0.1,::1`；不要填写 CIDR。Nginx 必须覆盖或可信追加转发头，例如 `proxy_set_header X-Real-IP $remote_addr;` 与 `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`。未配置可信代理时，所有代理请求共享同一限流桶，可避免伪造头绕过，但共享桶可能被恶意者触发锁定。
- **HTTPS Cookie**：经 HTTPS 反代时应同时设置 `Environment=WB_COOKIE_SECURE=1`，让登录与登出 Cookie 带 `Secure` 属性；本地纯 HTTP 调试保持默认关闭即可。
- **首次初始化**：首次启动须先在本机回环地址完成管理员密码设置，再开放公网反代，避免匿名远端抢先设置初始密码。

## 主要 API 接口概览

- **健康检查**：`GET /healthz`
- **推理网关**：`GET /v1/models`、`POST /v1/chat/completions`、`POST /v1/responses`、`POST /responses`、`POST /v1/messages`
- **认证**：`GET /auth/session`、`POST /auth/login`、`POST /auth/logout`、`POST /auth/password`
- **控制台观测与设置**：
  - `GET /panel/api/overview`、`POST /panel/api/refresh`、`GET /panel/api/telemetry`
  - `POST /panel/api/accounts/import`、`DELETE /panel/api/accounts/{uid}`、`GET /panel/api/accounts/{uid}/export`、`POST /panel/api/accounts/export-zip`、`POST /panel/api/accounts/{uid}/refresh`
  - `PATCH /panel/api/meta/accounts/{uid}`、`POST /panel/api/meta/accounts/{uid}/force-enable`、`POST /panel/api/meta/accounts/{uid}/bind`
  - `POST /panel/api/login/start`、`GET /panel/api/login/poll`
  - `GET /panel/api/egress`、`POST /panel/api/egress/test`、`POST /panel/api/egress/nodes/{id}/test`
  - `POST /panel/api/egress/subscriptions`、`PATCH/DELETE /panel/api/egress/subscriptions/{id}`、`POST /panel/api/egress/subscriptions/{id}/refresh`
  - `GET /panel/api/maintenance/status`、`POST /panel/api/maintenance/run`
  - `GET /panel/api/models`、`POST /panel/api/models/refresh`、`GET/POST /panel/api/model_policy`
  - `GET /panel/api/credits/history`、`GET /panel/api/logs`
  - `GET/PATCH /panel/api/settings`、`GET/POST /panel/api/preferences`
  - `GET/PATCH /panel/api/pairing`、`POST /panel/api/pairing/code`、`POST /panel/api/pairing/tls/rotate`、`DELETE /panel/api/pairing/devices/{id}`
  - `GET /panel/api/plugins`、`POST /panel/api/plugins/rescan`、`PATCH/DELETE /panel/api/plugins/{id}`、`POST /panel/api/plugins/{id}/trust`、`GET /panel/api/plugins/{id}/ui`、`POST /panel/api/plugins/{id}/action`
  - `GET /panel/api/version`、`GET/POST /panel/api/version/check`、`POST /panel/api/version/update`
  - `GET /panel/api/routing/recent`、`GET /panel/api/events/routing`（SSE）
- **移动端 TLS 1.3 (`WBS2`)**：`/api/v2/*`（配对、状态、账号、代理、任务、用量、日志、设置与设备管理）。

## 安全提示（上传 GitHub 前必读）

请勿将以下内容提交至公开仓库：

- `data/` 目录（含 `state.db`、`password.json`、`mobile-tls/`、`auths/`）
- 真实代理订阅 URL、节点密钥、服务器公网 IP 或账号导出 JSON/ZIP

`config.json.example` 仅作配置模板，仓库 `.gitignore` 已默认忽略运行时数据库、证书、密钥、构建目录及压缩包。

## 常见问题

1. **概览页「网络速率」统计口径是什么？**
   当前仅统计**本项目进程自身的网络读写吞吐**，不再混入宿主机其他服务的流量；同时建议为 Nginx 开启 `gzip_proxied any;` 与 `application/json` 压缩以减少控制台 2 秒轮询带宽。
2. **账号池或账号出口搜索栏被 Chrome 自动填充？**
   可在「系统设置 → 常规设置 → 自动化维护」中开启「禁用搜索栏（防自动填充）」，开启后会移除并隐藏账号池与账号出口处的搜索栏（设置页本身已附带 `autocomplete="off"` 防误填属性）。
3. **忘记控制台访问密钥？**
   运行 `wb-app --reset-password --data-dir ./data` 后重启服务即可重新初始化密钥。

## 许可证

本项目基于 [MIT License](LICENSE) 开源；内嵌代理内核 `crates/wb-proxy-core` 中相关组件遵循 `crates/wb-proxy-core/LICENSE-SHOES-MIT`。
