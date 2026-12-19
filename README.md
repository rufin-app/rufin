<h1>
  <img alt="" src="resources/icons/hicolor/512x512/apps/app.rufin.rufin.png" width="40" height="40" align="absmiddle">&nbsp;Musid
</h1>
<p>
  <a href="https://github.com/emoeem/musid/releases"><img alt="Release" src="https://img.shields.io/github/v/release/emoeem/musid?label=release"></a>
  <a href="https://github.com/emoeem/musid/actions/workflows/musid-ci.yml"><img alt="Musid checks" src="https://github.com/emoeem/musid/actions/workflows/musid-ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0-or-later" src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg"></a>
</p>

**Musid** 是基于 [Rufin](https://github.com/rufin-app/rufin) 的跨平台原生音乐播放器，用 Rust、GTK 4、libadwaita 和 GStreamer
编写。它保留 Rufin 的全部功能（本地库、Jellyfin、Navidrome、Plex、Emby、WebDAV、SMB、无缝播放、歌词、设备同步、
Web 控制器、Android），并在其上加入聚合在线音源、排行榜、歌单广场和 LX Music 自定义音源。

Musid 由 [emoeem](https://github.com/emoeem) 开发和维护，与上游 Rufin 以及各音乐平台均无关联。

<p align="center">
  <a href="#在线音源">在线音源</a> · <a href="#lx-music-自定义音源">LX 音源</a> · <a href="#安装">安装</a> · <a href="#从源码构建">构建</a> · <a href="https://rufin.app/docs">Rufin 文档</a>
</p>

## 在线音源

添加一个 **Musid** 音源（设置 → 音源 → 添加 → Musid），以下平台就在同一个库里搜索和播放。每个平台可以单独开关。

| 平台 | 搜索与播放 | 每日排行榜 |
|---|---|---|
| 网易云音乐 | 支持 | 支持 |
| QQ 音乐 | 支持 | 支持 |
| 酷狗音乐 | 支持 | 支持 |
| 酷我音乐 | 支持 | 支持 |
| 咪咕音乐 | 支持 | 支持 |
| 哔哩哔哩 | 支持 | 支持 |
| YouTube Music | 支持 | |
| Apple Music、Jamendo、5sing、千千音乐、JOOX | 支持 | |

- **聚合搜索**：输入一次，所有已启用的平台同时搜索，结果去重后合并成一个列表；翻页继续往后取。
- **排行榜（Charts）**：各平台的每日榜单，可以整榜播放、全部加入队列，或保存成歌单。
- **歌单广场（Playlist Square）**：按分类浏览各平台的歌单，也可以按关键词搜索，看到喜欢的直接播放或收藏。
- **登录**：在“服务账号”里用手机 App 扫码（二维码过期会自动刷新）、微信扫码或粘贴浏览器 Cookie 登录，登录状态随时可见，也能一键退出。Cookie 保存在本机的 Musid 数据目录里。
- **分享链接**：在搜索框里粘贴歌曲、专辑或歌单的分享链接，直接解析出来。
- **跨平台补全**：某个平台的曲目解析不了时，Musid 会到其他已启用的平台找同一首歌。
- **音质**：标准、高品、无损和 Hi-Res，按你选的音质向平台请求。

各平台的接口由 [musid-dli](https://github.com/emoeem/musid-dli) 提供，平台改动接口后需要跟着更新它。能播什么取决于你的账号在
各平台的权限。YouTube Music 需要能访问 YouTube；连不上时 Musid 会自动跳过它，只用其余平台。

## LX Music 自定义音源

在 **设置 → 集成 → LX Music 音源**（LX Music Custom Sources）里导入 [LX Music](https://github.com/lyswhut/lx-music-desktop)
格式的自定义音源脚本（`.js`）：粘贴脚本 URL、选择本地文件，或者一键导入
[VoiceFox](https://github.com/emoeem/voicefox) 已配置的脚本。

- 每个脚本可以开关、调整顺序、重新加载或移除；“优先使用 LX 音源”决定是否在内置平台之前询问脚本。
- 解析播放地址和歌词时，按顺序询问已启用的脚本，哪个先给出可播放的结果就用哪个。
- 脚本运行在独立的 [Node.js](https://nodejs.org)（20 或更新版本，需自行安装并在 `PATH` 中）进程里，由 Node 的权限模型约束：
  只开放网络访问和脚本所在目录的读权限，环境变量只带 `PATH`、`HOME` 等必要的几项，也不能启动子进程。
- 单个脚本的输出有上限，刷屏或者起不来的脚本会被停用，直到你重新加载或开关它；更新脚本时如果新版本起不来，原来能用的版本会保留。

## 播放器本体

以下功能来自 Rufin，Musid 原样保留：

| 音源 | 收藏、评分与歌单 | 元数据编辑 | 其它 |
|---|---|---|---|
| 本地文件夹 | 由 Musid 保存，评分也可写入文件 | 写入文件 | 监视文件夹变化 |
| WebDAV / Nextcloud | 由 Musid 保存，评分也可写入文件 | 写入文件 | 无需挂载 |
| SMB / Samba | 由 Musid 保存，评分也可写入文件 | 写入文件 | 无需挂载，共享发现 |
| Jellyfin | 在服务器上 | 通过服务器 API | Instant Mix、库实时更新 |
| Emby | 在服务器上，评分由 Musid 保存 | 通过服务器 API | Instant Mix、库实时更新 |
| Navidrome / OpenSubsonic | 在服务器上 | 通过匹配的本地文件 | 电台、公开分享链接 |
| Plex | 在服务器上，收藏由 Musid 保存 | 通过服务器 API | 推荐、Plex Companion、Home 用户 |

- **播放**：比特完美（bit-perfect）输出、真正的无缝播放、等功率或自适应交叉淡入淡出、ReplayGain 与 EBU R128 响度
  归一化、图示与参量均衡器（支持 AutoEQ / APO 导入）、变速变调、视频播放。
- **歌词**：逐行和逐字歌词、卡拉 OK 模式、注音与罗马音、翻译、在线搜索、歌词编辑与校时，可保存为标签或 `.lrc`。
- **资料库**：首页、文件夹、流派、心情、历史、可保存的筛选、跨音源的歌单与歌单文件夹、智能歌单、下载与自动下载
  规则、标签与封面编辑、MusicBrainz 查询。
- **Rufin Connect**：在设备之间同步音源、账号、歌单、收藏、偏好和播放记录，接续播放，或把本地音乐串流到另一台设备。
- **一起听（Rooms）**：创建房间，用链接邀请朋友一起听和聊天，连接端到端加密。
- **控制器**：浏览器里的 Web 界面和 HTTP API，带令牌认证；命令行直接控制正在运行的 Musid。
- **Android**：Jetpack Compose 界面，支持平板、折叠屏、横屏和 Android Auto。
- **集成**：Last.fm、Libre.fm、ListenBrainz 听歌记录，Discord Rich Presence，系统媒体控制（MPRIS），托盘图标。

Rufin 自身的功能说明见 [Rufin 文档](https://rufin.app/docs)。

## 安装

发布包放在 [Releases](https://github.com/emoeem/musid/releases)，每个版本附带 `SHA256SUMS`，版本标签形如
`musid-vX.Y.Z`。仓库目前还没有发布版本，需要先按下面的[从源码构建](#从源码构建)自行编译。

运行 Musid 需要 GTK 4.20、libadwaita 1.9 和 GStreamer 1.26 或更新版本。

### Linux

| 发行版 | 安装包 | 安装命令 |
|---|---|---|
| Debian 13、Ubuntu 26.04 及更新 | `musid_<version>-1_amd64.deb` | `sudo apt install ./musid_<version>-1_amd64.deb` |
| Fedora 44 及更新 | `musid-<version>-1.fc44.x86_64.rpm` | `sudo dnf install ./musid-<version>-1.fc44.x86_64.rpm` |
| Arch Linux | `musid-<version>-1-x86_64.pkg.tar.zst` | `sudo pacman -U ./musid-<version>-1-x86_64.pkg.tar.zst` |
| glibc 2.43 及更新的任意发行版 | `Musid-<version>-x86_64.AppImage` | `chmod +x Musid-<version>-x86_64.AppImage && ./Musid-<version>-x86_64.AppImage` |

每个包都同时安装 `rufin` 和 `musid` 两个命令。AppImage 自带所需的库和 GStreamer 插件。

### Windows

`Musid-<version>-setup.exe`（x64）或 `Musid-<version>-arm64-setup.exe`（Windows on Arm）把 Musid 安装到
`%LOCALAPPDATA%\Programs\Rufin`，并把 `rufin` 命令加入用户的 `Path`。

### macOS

`Musid-macos-arm64.dmg` 用于 Apple 芯片，`Musid-macos-x86_64.dmg` 用于 Intel，需要 macOS 15 或更新版本。打开镜像，
把 **Musid** 拖进“应用程序”。Musid 没有经过公证，第一次启动前清除隔离属性一次：

```bash
xattr -rd com.apple.quarantine /Applications/Musid.app
```

### Android

Android 版不在发布包里，按[从源码构建](#从源码构建)自行编译（`just build apk`），需要 Android 7.0 或更新版本。

## 从源码构建

```bash
git clone --branch musid-dli https://github.com/emoeem/musid.git
cd musid
```

构建需要 Rust 1.96 或更新版本、CMake 3.25 或更新版本、Ninja、pkg-config、GTK 4.20、libadwaita 1.9 和 GStreamer 1.26；
打包和翻译检查还需要 gettext 的 `msgfmt`。

**Arch Linux：**

```bash
sudo pacman -S --needed \
  base-devel rust cargo cmake ninja just pkgconf gettext gtk4 libadwaita \
  gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
  gst-plugins-ugly gst-libav nodejs
```

**Debian：**（需要 Forky 或更新版本，Trixie 的 GTK 只有 4.18）

```bash
sudo apt install --no-install-recommends \
    rustc cargo cmake ninja-build pkgconf just gettext nodejs \
    libglib2.0-dev libgtk-4-dev libadwaita-1-dev gstreamer1.0-tools \
    gstreamer1.0-plugins-bad libgstreamer1.0-dev \
    libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev
```

**Fedora：**

```bash
sudo dnf install \
  rust cargo cmake ninja-build just pkgconf-pkg-config gettext nodejs gtk4-devel \
  libadwaita-devel gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-base gstreamer1-plugins-good \
  gstreamer1-plugins-bad-free gstreamer1-plugins-bad-free-extras \
  gstreamer1-plugins-ugly-free gstreamer1-plugin-libav
```

装好依赖后构建并运行：

```bash
just run
```

本地构建显示为 `Musid (Development)`，使用独立的 `Rufin.Devel` 应用身份，和正式版互不影响。如果想把依赖隔离在系统之外，
有 Docker 或 Podman 时可以用开发容器：`just container setup` 之后 `just build`，原生构建用 `just container disable` 切回。

测试、Nix 和容器的更多说明见 [CONTRIBUTING.md](CONTRIBUTING.md#development-environment) 和
[BUILDING.md](BUILDING.md)；与上游的同步方式见 [UPSTREAM.md](UPSTREAM.md)。

## 命令行

`rufin` 命令会交给正在运行的 Musid 执行：

```bash
rufin toggle
rufin volume +5
rufin play --album kind of blue
rufin queue --json
```

也可以不带界面运行，只提供 Web 界面和 HTTP API：

```bash
export RUFIN_API_TOKEN="your_token"
rufin --headless --listen
```

`rufin --help` 列出全部命令。

## 日志与排错

从主菜单打开“疑难解答”，开启调试日志，复现问题后保存。也可以在终端里启动：

```bash
RUST_LOG=debug rufin
```

## 相关项目

- [Rufin](https://github.com/rufin-app/rufin)：Musid 所基于的播放器
- [musid-dli](https://github.com/emoeem/musid-dli)：各音乐平台接口的实现
- [VoiceFox](https://github.com/emoeem/voicefox)：LX 音源运行方式的参考实现
- [LX Music](https://github.com/lyswhut/lx-music-desktop)：自定义音源脚本格式的来源

## 许可证

Musid 以 [GPL-3.0-or-later](LICENSE) 发布。它是 [Rufin](https://github.com/rufin-app/rufin)（GPL-3.0-or-later，
© Jakub Cabal 及其贡献者）的分支，保留了上游的全部代码和许可声明。

Musid 不托管任何音频。在线播放依赖各音乐平台的接口和你的账号，请遵守各平台的服务条款。各平台的名称和商标归其所有者。
