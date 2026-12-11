# WorkBuddy 账号池网关与多端运维控制台

本地 / VPS 代理转发网关 + 自动化养号运维系统，包含 Go 服务端（含原生 JS Web 面板）与 Android 运维客户端。

## 目录结构

```
server/    Go 服务端 + Web 面板（workbuddy-local-API）
android/   Android 客户端（Kotlin + Jetpack Compose）
release/   正式 APK 与 SHA-256 校验文件
```

## 服务端

- 账号池与接口网关：多账号凭据、封号/令牌隔离、导入冷却、客户端指纹与 reasoning_effort 校验、按时间桶统计积分与模型用量。
- 代理出口控制：订阅节点刷新与账号独立代理绑定，防止账号直连。
- 全天候随机排程与维护任务：访问令牌续期、每日签到、活跃上报、猫猫旅行、成长任务、夜间对话，按天生成去同步随机时间表。
- 审计日志与双端接口：Web 面板 `/panel/` 与移动端 HTTPS/TLS 1.3 + SPKI 配对接口。

构建：

```sh
cd server
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o wb2api ./cmd/server
```

## Android

- 扫码配对、服务概览与用量曲线、账号状态、任务进度与明细、代理节点管理、日志筛选。
- 服务器地址来自配对二维码（`wbpair://v1?endpoint=...`），不写死地址；SPKI 指纹按服务器绑定，更换服务器需重新配对。

构建需要 Android SDK/JDK 与本地签名证书（`.toolchain/`，不随仓库分发）：

```sh
cd android
./gradlew assembleProdRelease
```

## 应用内更新

APK 内置更新检查读取本仓库 GitHub Releases：

- 接口：`https://api.github.com/repos/zrc9389/workbuddy-local-API/releases?per_page=20`
- 版本以 Release tag 为准（如 `v3.2.0`），并要求存在 `.apk` 资产（名称不含 `debug` / `unsigned`）。
- 发布步骤见 `RELEASE.md`。

## 安全说明

- 仓库不包含真实 `config.json`、账号凭据、状态数据、订阅与签名证书。
- `config.example.json` 为配置模板；首次部署请复制为 `/etc/workbuddy-local/config.json` 并按需修改。
- Android 本地签名证书为测试证书，正式发布请使用自有证书并通过 CI 注入。

## License

见 `LICENSE`。
