# SFTP 文件变化扫描器

一个面向 Windows 10 x64 的原生 Win32 桌面工具。程序通过 SFTP 递归扫描远程目录，将每次扫描保存为 CSV 快照，并与用户选择的历史快照比较新增、删除和修改。

## 功能

- 账号密码方式连接 SFTP，默认端口 22。
- UTF-8/GBK 远程路径编码切换，快照同时保存原始路径字节（Base64）。
- 可选择是否忽略 SSH 主机密钥；未忽略时每次连接显示 SHA-256 指纹并要求确认。
- 可选旧 SSH 兼容模式，支持仅提供 SHA-1 KEX/MAC 或 AES-CBC 的遗留服务器；默认关闭并显示安全警告。
- 递归扫描普通文件，不跟随符号链接。
- 使用“相对路径 + 文件大小 + 修改时间”判断变化。
- 扫描前可选择任意兼容历史快照作为基准。
- 不完整扫描可以放弃，也可以保存并在后续比较时使用保守状态。
- 原生 Win32 ListView 展示结果，支持状态筛选、路径搜索、勾选下载、当前结果的全选/反选和一键清空勾选。
- 每次下载创建独立时间目录并保留远程相对目录结构。
- 配置、快照和报告全部保存在程序旁的 `data` 目录。

## 数据目录

程序首次运行后创建：

```text
data/
  config.toml                 # 连接配置，密码按需求明文保存
  logs/application.log        # 连接、扫描和下载失败的完整错误链
  snapshots/<scan-id>.csv     # 不可变扫描快照
  reports/<current>_vs_<base>.csv
```

CSV 使用 UTF-8 BOM，便于 Windows Excel 直接打开。每份快照包含 `META`、`FILE` 和 `ERROR` 三类记录。

连接失败时，错误窗口会显示完整的底层原因和针对性排查建议。按 `Ctrl+C` 可以复制整个错误窗口；相同内容也会追加到程序旁的 `data/logs/application.log`。

## Windows 构建

需要：

- Windows 10/11 x64
- Rust stable MSVC 工具链
- Visual Studio Build Tools（仅构建机器需要）及“使用 C++ 的桌面开发”组件

在 PowerShell 中执行：

```powershell
rustup target add x86_64-pc-windows-msvc
./scripts/build-release.ps1
```

脚本会运行测试、执行 MSVC Release 构建，并在 `dist` 中生成便携 ZIP。项目的 `.cargo/config.toml` 已启用静态 CRT：

```text
-C target-feature=+crt-static
```

因此最终用户不需要另外安装 Visual C++ Redistributable。程序仍会使用 Windows 自带的系统 DLL。

## GitHub Actions 构建

推送代码、创建 Pull Request，或在 Actions 页面手动运行 `windows` 工作流。工作流会在官方 `windows-2022` Runner 上依次执行格式检查、测试、Clippy、MSVC Release 构建，并使用 `dumpbin.exe` 拒绝任何仍依赖动态 Visual C++/UCRT 运行库的产物。

构建成功后可在该次工作流的 Artifacts 中下载 `SftpChangeTracker-x64`，其中包含：

```text
SftpChangeTracker-x64.zip
SftpChangeTracker-x64.zip.sha256
```

ZIP 是最终用户使用的便携包；`.sha256` 用于校验下载文件完整性。

## 开发检查

```powershell
cargo test --lib
cargo clippy --all-targets -- -D warnings
cargo check --target x86_64-pc-windows-msvc
```

在非 Windows 开发机上，可单独检查 Win32 API 类型而不编译 SSH 加密后端：

```text
cargo check --target x86_64-pc-windows-msvc --no-default-features --features ui-check
```

`ui-check` 仅供编译检查，不能作为可运行版本发布。正常构建必须保留默认 `sftp` feature。

## 已知限制

- 文件内容变化但大小和修改时间都未变化时，程序不会检测到修改。
- 重命名显示为“删除旧路径 + 新增新路径”。
- 快照只保存元数据，不保存历史文件内容；已删除文件和旧版本无法下载。
- 下载的是服务器当前版本，可能与扫描时内容不同。
- 配置密码按需求明文保存，请勿将程序目录交给不可信人员。
- “兼容旧SSH弱算法”只应用于无法升级的遗留服务器。应优先启用服务器端的现代算法；使用旧算法时务必核对主机密钥指纹。

