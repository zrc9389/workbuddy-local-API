# 发布流程（应用内更新）

APK 内置更新检查读取本仓库 GitHub Releases，版本以 **Release tag** 为准，并要求存在 `.apk` 资产。

## 发布 v3.2.0

1. 确认 `android/app/build.gradle.kts` 中 `versionCode = 5`、`versionName = "3.2.0"`。
2. 构建 Release APK 与 Linux 二进制：
   ```sh
   cd android && ./gradlew assembleProdRelease
   cd ../server
   CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -o ../release/wb2api-linux-amd64 ./cmd/server
   CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -o ../release/wb2api-linux-arm64 ./cmd/server
   ```
3. 校验 `release/checksums.txt`。
4. 在 GitHub 创建 Release：
   - Tag：`v3.2.0`（必须与 versionName 一致）
   - 标题：`v3.2.0`
   - 资产：`release/workbuddy-v4-3.2.0.apk`、`release/wb2api-linux-amd64`、`release/wb2api-linux-arm64`、`release/checksums.txt`
5. 验证：手机端「关于 → 检查更新」应提示 `v3.2.0`，下载校验 SHA-256 后覆盖安装。

## 注意

- 同包名、同签名才能覆盖安装；换签名需先卸载，会丢失配对数据。
- GitHub 资产的 `digest` 字段会被客户端用于下载校验。
- 服务端运行需要 `third_party/meta/bin/linux-<arch>/mihomo`；缺失时执行 `sh scripts/meta-install-linux.sh` 拉取固定版本内核。
