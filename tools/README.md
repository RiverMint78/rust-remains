# 从 Steam 安装目录构建

在 64 位 Windows 上安装 PowerShell 7.4 或更高版本、Rust 1.101 或更高版本的 `x86_64-pc-windows-msvc` 工具链、Visual Studio 的「使用 C++ 的桌面开发」工作负载、Windows SDK 和 CMake。以下命令都在仓库根目录运行。

## 检查原版文件

把 `D:\Steam` 换成装有《FoE Remains》的 Steam 库路径。也可以直接传入 `steamapps`、`common`、`Remains` 或 `DLC` 的路径。如果原版文件在压缩包里，请先解压，再选含有 `pfeUI.swf`、`Rooms/` 和 `Music/` 的目录。

```powershell
./tools/Build.ps1 'D:\Steam' -CheckOnly
```

首次运行时，Cargo 会编译[导入器](import/src/lib.rs)。直接使用 Steam 当前安装的版本即可，无需下载历史版本。导入器以 [Steam 构建 27780822 的文件清单](../original/manifests/steam-27780822.csv)为参考，检查原版文件和房间模板。文件内容有变化时会列出差异，缺文件或数据无法解析时会停止。`-CheckOnly` 不更新已导入的资源。

## 构建 Windows 版

完整导入需要 Java、支持 `libopus` 的 FFmpeg 和 [JPEXS Free Flash Decompiler](https://github.com/jindrapetrik/jpexs-decompiler/releases)。请确认终端能运行 `java`、`ffprobe` 和 `ffmpeg`。导入器用 `ffprobe` 读取音乐的声道数，再用 `ffmpeg` 转码。将 FFDec 的完整发行包解压到 `.tool/ffdec/`，保留 `ffdec.jar` 和同级的 `lib/` 目录。

```powershell
./tools/Build.ps1 'D:\Steam' -Zip
```

脚本会先检查输入。`rr-import` 将原版资源转换到 `.build/reference/`，`rr-pack` 再把玩法、图形、地形、音频和三种语言打成七个资源包，放入 `.build/play/`。

构建脚本用打包后的程序检查中文教程、英文营地和俄文调试存档。默认构建还会检查本地双人工厂场景。全部通过后才更新 `.build/Rust-Remains-v<版本号>/`，并保留已有的 `user/`。打开里面的 `rust-remains.exe` 就能玩。

| 选项 | 用途 |
| --- | --- |
| `-Zip` | 生成或替换 `.build/Rust-Remains.zip`，包含游戏和许可声明，排除存档和设置。 |
| `-ReuseArt` | 原版文件和房间清单都没变时，复用已导出的图形和音频。修改导出规则后，请去掉这个选项重新构建。 |
| `-FromStage` | 只改了游戏代码时，运行 `./tools/Build.ps1 -FromStage`，沿用上次导入的中间文件。 |
| `-Solo` | 只构建单机版，跳过多人模块和双人启动检查。输出目录、存档和资源包与默认构建相同。 |
| `-Optimized` | 将发布版的代码生成单元设为 1，编译时间更长。 |
| `-Verify` | 检查整个 Cargo 工作区并运行测试。默认构建还会检查纯单机配置。要一起测试原版存档，先将 `$env:FLASH_SAVE_DIR` 设为存档目录。 |

已有资源时，可用 `./tools/Build.ps1 -FromStage -Solo -Zip` 重新打包单机版。直接用 Cargo 编译客户端时，加上 `--no-default-features --features client` 即可关闭默认启用的 `coop`。

导入成功后，`.build/reference/manifest.csv` 会记录本次输入的文件大小和 SHA-256。启动检查的错误日志在 `.build/temp/`。

### 本机合作测试

默认构建的 Windows 版可以在本机模拟两名角色。每次启动只开一个窗口，默认操作房主。要从队友的视角测试，在命令末尾加 `--seat 1`。每次启动都是独立的一局。

在 `rust-remains.exe` 所在目录打开 PowerShell，运行这条命令就能进工厂。

```powershell
.\rust-remains.exe --coop-factory
```

要试战役，把下面两个路径换成普通存档的路径。一命档不能用于双人战役。

```powershell
.\rust-remains.exe --coop-host .\host.rrsav --coop-guest .\guest.rrsav --coop-export-dir .\exports
```

战役沿用房主的世界和难度，不占单人存档槽。**关闭窗口前，按 F8 导出当前角色，确认标题栏显示导出成功。** 房主导出本局进度，队友把更新后的角色带回自己的世界。新文件在 `exports/`，原档保留。工厂测试不提供存档导出。

## 只更新中文

完成一次 Windows 构建后，修改 [zh.csv](../content/lang/zh.csv) 的 `text` 列，保留 `kind`、`id` 和按键占位符。关闭游戏，再运行下面的命令。

```powershell
& .build/target/x86_64-pc-windows-msvc/release/rr-pack.exe lang zh --install
```

这条命令只更新 `.build/play/` 和本机同版本游戏目录里的中文包。如果两个目录的玩法数据不同，请重新构建游戏。已生成的 ZIP 保持原样。

## 在浏览器里试运行

先完成一次 Windows 构建。浏览器版沿用 `.build/play/` 里的玩法和语言包。[打包器](pack/src/pages.rs)会把图形、地形和音频拆成小文件，供浏览器按需加载。

请安装 Clang、LLVM 的 `llvm-ar` 和与 [Cargo.lock](../Cargo.lock) 中 `wasm-bindgen` 版本相同的 `wasm-bindgen-cli`。首次构建时，[字体脚本](web/Fonts.ps1)会下载并校验 Arimo、Noto、缝合像素字体和文泉驿点阵宋体，按游戏用字裁剪字体，并保留许可文件。

```powershell
rustup target add wasm32-unknown-unknown
./tools/web/Build.ps1
```

网页构建也支持 `./tools/web/Build.ps1 -Solo`。两次构建各自选择是否编译多人模块。

用本机静态文件服务器把 `.build/site/` 设为站点根目录，为 `.wasm` 文件返回 `application/wasm`。用支持 WebGPU 的 64 位浏览器打开本机地址。浏览器会按站点保存游戏进度，换地址或端口后会使用另一套存档。清除站点数据前，可以在游戏里导出 `.rrsav`。
