# Rust Remains

Rust Remains 是《FoE Remains》的非官方重制版。项目用 Rust 和 Bevy 重写了游戏，保留了[Flash 原作](https://foe.ucoz.org/main_en.html)的剧情、任务和 PipBuck 界面风格。战斗可以扩展到隔壁房间，添加了更多物理效果，修复了少量不合直觉的原版设计。

游戏支持简体中文、英语和俄语。游戏可以独立运行。GitHub Releases 提供 64 位 Windows 版。

[下载 Windows 版](https://github.com/RiverMint78/rust-remains/releases) · [在线体验](https://remains.pone.quest/) · [玩家手册（PDF）](Rust-Remains-Manual.pdf) · [反馈问题](https://github.com/RiverMint78/rust-remains/issues) · [致谢](#致谢)

**Windows 版**解压后双击 `rust-remains.exe` 即可开始游戏。请把 `data` 文件夹留在程序旁边。首次运行时，游戏会在同一目录创建 `user` 文件夹，保存进度和设置。若想用本机的 Steam 安装目录构建 Windows 版，见[构建与校验说明](tools/README.md)。

如果想让目录更整洁，可以删除游戏根目录里的 PDF 手册和 TXT 文件。转发游戏时请保留原压缩包里的许可声明和署名信息。

[网页体验版](https://remains.pone.quest)可在支持 WebGPU 的 64 位浏览器中直接游玩。游戏会按需下载资源，也可以在首页提前下载。如果想自己编译网页版，可以参考仓库里的[示例网站](web/)。

**Linux 原生客户端**可以从源码编译，在 X11 或 Wayland 下运行，游戏资源可直接沿用 Windows 版的 `data`。

## 动画补帧

对游戏内大多数动画进行了补帧，包括角色、NPC、部分敌人和炮塔。

![跑步动作对比](.github/run.gif)

## 存档互通

Rust Remains 支持载入和导出原作的 `.sav` 存档。原生 `.rrsav` 存档能保留更多物件状态，同一系列的补丁版本可以互通。一命模式不支持导出。

## 性能

**启动到主菜单**　在搭载 Ryzen 7 4800H 和 RTX 2060 的低配笔记本上，Rust Remains Windows 版约需 **1 秒**。

![启动到主菜单的中位耗时。Rust Remains 0.1.4 为 1.11 秒，Steam 原版 1.04 为 7.38 秒。](.github/benchmarks/v0.1.4/startup.svg)

**1080p 帧间隔（P95）**　解除帧率限制后，敌群与特效同屏时，约 95% 的帧间隔不超过 **2.32 毫秒**。

![1080p 下的帧间隔 P95。待机 1.76 毫秒，移动 2.07 毫秒，敌群与特效同屏 2.32 毫秒。60 FPS 下每帧约 16.67 毫秒。](.github/benchmarks/v0.1.4/frames.svg)

**换房和手环**　在工厂一层首次进入相邻房间后，往返换房 **288 次**，每次用时都不到 16.67 毫秒，相当于 60 FPS 下的一帧。图中换房取平均值，打开武器页取中位数。

![工厂首次换房 37.5 毫秒，再次换房 11.6 毫秒。PipBuck 武器页首次和再次打开均为 11.6 毫秒。](.github/benchmarks/v0.1.4/interaction.svg)

<details>
<summary>测试条件与统计方法</summary>

- **启动**　从启动程序计时到主菜单出现「继续游戏」按钮，取 10 次的中位数。Steam 原版沿用此前在同一台电脑上的实测数据，不含 Steam 客户端和启动器的耗时。
- **画面**　在教程房测待机和移动，在工厂测敌群混战。使用 Windows 隐藏窗口渲染，每组测 3 轮，每轮预热 1.5 秒、记录 6 秒。合并同一场景的逐帧记录，取第 95 百分位数（P95）。
- **换房和手环**　工厂测试用 6 张随机地图，分辨率为 1080p。每张图从工厂一层入口首次进入右侧房间后，再往返 24 趟。PipBuck 武器页在 720p 下测了 6 次首次打开和 150 次再次打开。两项都计时到渲染器提交画面。

</details>

## 引擎架构

项目用 **Bevy ECS** 管理角色、物件和机关的状态，由 **Avian 2D** 处理刚体碰撞，[Vello](src/vector/gpu.rs) 在 GPU 上绘制矢量角色。

物理模拟独立于画面帧率，以 **128 Hz** 运行，约每 **7.8 毫秒**更新一次移动、碰撞和命中判定。

玩家过门后，[房间调度器](src/play/journey/scheduler.rs)会让身后的战斗继续一段时间。刚离开的房间通常还会运行 20 秒。你在隔壁也能听见枪声和爆炸声。单人游戏算上当前房间，最多可同时模拟 **20 间房**。

## 致谢

感谢 Empalu 和《FoE Remains》原作团队、译者与音乐作者。完整名单见[制作与致谢](CREDITS.txt)。

- [@1685364758](https://github.com/1685364758) 为游戏添加了 [Linux 原生支持](https://github.com/RiverMint78/rust-remains/pull/1)，并在 CachyOS 上测试了客户端。

## 许可

本项目的原创代码采用 [Unlicense](LICENSE)。原作资源、译文和第三方软件各有许可条件，详见[第三方声明](THIRD_PARTY_NOTICES.txt)。
