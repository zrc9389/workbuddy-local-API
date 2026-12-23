# WorkBuddy V4.0.0-beta.2 修复补丁

适用于 [v4.0.0-beta.02 发布页](https://github.com/zrc9389/workbuddy-local-API/releases/tag/v4.0.0-beta.02) 的 `WorkBuddy-V4.0.0-beta.2.zip`。该版本的 Rust 源码只在附件中提供。此目录保留一份可独立应用的补丁，合并到 `main` 后现有 Go 构建与发布内容保持不变。

## 应用与检查

在新的临时目录中操作。将 [workbuddy-v4-beta2.patch](workbuddy-v4-beta2.patch) 放在当前目录，然后执行以下命令。需要 Git、GitHub CLI、unzip 和 sha256sum。补丁只适用于上述附件，其他版本请先审查差异。

```bash
gh release download v4.0.0-beta.02 --repo zrc9389/workbuddy-local-API --pattern 'WorkBuddy-V4.0.0-beta.2.zip'
echo '8409cb472818efc86b222c16f460e080b5a35d0e74d89252767168050e2e2f72  WorkBuddy-V4.0.0-beta.2.zip' | sha256sum -c -
unzip -q WorkBuddy-V4.0.0-beta.2.zip
cd WorkBuddy-V4.0.0-beta.2
git -c core.autocrlf=false apply --stat ../workbuddy-v4-beta2.patch
git -c core.autocrlf=false apply --check --whitespace=error-all ../workbuddy-v4-beta2.patch
git -c core.autocrlf=false apply --whitespace=error-all ../workbuddy-v4-beta2.patch
```

需要查看原始 Rust 差异时，可在解压目录中先用 `git init` 和 `git -c core.autocrlf=false add -f .` 建立附件基线，再应用补丁。对新增文件执行 `git add -N .` 后用 `git diff` 查看。原附件忽略了 Cargo.lock，基线需要包含它。

## 变更范围

- **实时路由**。用请求 ID 关联各次上游尝试。活动请求单独保存在内存中，刷新、重连或广播积压后用带序号的快照恢复。首帧前取消也会释放路由。取消前端的 120 秒强制退场，保留 8 槽和 4 行最近调用。点击最近调用可查看切号链、出口等待时间、每次尝试耗时、上游状态和对外 HTTP 状态。
- **统计与调度**。概览分别统计客户端请求与上游尝试。先更新速率再推送，首个有效输出和完整耗时分别计时。切号时在锁内预留并发名额，显式与默认节点按最终代理 URI 共用队列。上游明确返回的零积分按实测值处理，估算值不参与实测路由分层。
- **协议**。补齐 Responses 消息、内容块、工具调用的事件顺序与索引，等待尾帧用量后发送唯一终态。保留不同的顶层指令和首条开发者指令。长度限制与内容过滤返回 incomplete。Chat Completions 的普通响应和流式分块均含 created。
- **中断与会话**。HTTP/1.1 和 HTTP/2 异常结束不再记为成功。非流式请求收到部分正文后中断时不自动重放。先持久化再确认可续接，区分历史缺失、读取错误与写入错误。代理内核在连接前拒绝不支持的协议。
- **构建和回归**。同步 8 个工作区模块的锁文件，加入 Rust 回归、SDK 离线回放和浏览器场景。

## 需要维护者确认的行为

- 打开已有数据库时会为 SQLite 的 kv 表增加可空 expires_at 字段与索引，旧会话按每页 32 条补齐过期信息。建议先备份并在副本上验证。旧统计保留原数字，无法追溯旧请求的完整尝试链。
- Responses 输出累计上限为 16 MiB，完整序列化快照上限为 64 MiB。热缓存按序列化大小限制为 4 MiB、最多 32 条。超限会明确失败。写入历史失败时，非流式请求返回 HTTP 507，已开始的流发送 response.failed。
- 更新前后端时需要同时替换二进制和 web 目录。旧版管理界面不会展示新增的尝试明细。

## 复核

按附件 README 准备 Rust 和原生编译依赖。下列 SDK 回放使用 OpenAI Python 2.24.0 和 HTTPX 0.28.1。浏览器用例使用 Playwright Python 1.60.0 和 Chromium，生成独立的临时数据与截图。

```bash
cargo test --workspace --locked
cargo build --release --locked -p wb-app
cargo run --locked -q -p wb-api --example responses_sdk_fixtures | python3 tools/check_responses_sdk.py
export WB_TEST_BINARY="$PWD/target/release/wb-app"
python3 tools/check_live_routing.py switch
python3 tools/check_live_routing.py nine
python3 tools/check_live_routing.py long
```

在 Ubuntu 24.04 x86-64（WSL2、ext4）完成原生 Release 构建。Rust 全套测试使用仅停用测试结束后递归目录清理的隔离副本，251 项通过，3 个上游文档示例按原标记忽略。补丁对应源码直接通过锁定测试编译及 20 项网关和协议定向测试。另通过 12 组浏览器场景、5 组 SDK 回放、Nginx HTTPS 和 systemd 重启续接检查。使用合成账号与本机模拟上游，未验证真实 WorkBuddy 账号、外部出口或长期生产负载。
