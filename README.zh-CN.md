# TJXY

<p align="center">
  <img src="admin/public/brand/tjxy-mark.webp" alt="TJXY" width="128">
</p>

<p align="center">
  面向本地与云端媒体库的自托管 Jellyfin 兼容媒体目录服务。
</p>

<p align="center">
  <a href="README.md">English</a> | <strong>简体中文</strong>
</p>

TJXY 将影视或音乐条目与实际提供文件内容的存储位置分离。同一部电影、
剧集或歌曲可以保持稳定的媒体库身份，同时拥有来自本地磁盘、Google Drive
或 OneDrive 的一个或多个可播放来源。

项目包含浏览器媒体客户端、管理员控制台、Rust HTTP 服务端和终端诊断工具。
推荐安装方式是拉取已经发布的 Docker 镜像。本地构建、源码构建和 Linux
发行包仍可供维护者使用。

> [!IMPORTANT]
> TJXY 仍在持续开发中，尚未实现完整的 Jellyfin API。在依赖特定 Jellyfin
> 客户端或接口之前，请先查看 [API 兼容性矩阵](docs/api-parity.md)。

## 功能

- **统一媒体目录与存储**：将媒体条目与物理文件、副本、字幕和存储位置分开建模。
  支持受根目录限制的本地磁盘（配置的本地路径在重新挂载后仍是绑定依据；Unix
  设备号和 inode 变化只作为重新挂载信号，已有根命名空间保持稳定）、Google
  Drive、共享云端硬盘和 OneDrive Personal，云端凭据不会暴露给浏览器；支持服务端
  目录浏览、保留存储根身份的路径编辑以及 STRM 目标引用。
- **元数据处理与 Emby 导入**：从文件名、本地 NFO 和图片（包含单集缩略图和剧集目录
  中的季海报）发现电影、剧集、单集及音乐，并可选使用 TMDb（携带年份的标题搜索含
  放宽搜索在内只接受相差不超过一年的候选；无匹配时保留命名元数据）、MusicBrainz
  和 TheAudioDB 补充信息。支持本地元数据存储统计与孤立文件清理、详情页跳转 TMDb /
  IMDb / TVDB，以及管理员通过加密凭据进行的 Emby API 导入（支持 dry-run、暂停/恢复与发布）。
- **直接播放、多线路路由与外部播放器**：签发会话级播放票据、按范围传输媒体、选择
  字幕和文件来源、复制临时直链或拉起外部播放器（PotPlayer、VLC、IINA、Infuse、
  nPlayer），并保存站内播放状态、收藏与观看进度，同时推送 `UserDataChanged` 更新。
  支持多流地址延迟测速与自动故障切换，兼容浏览器、桌面端、移动端及受支持的
  Jellyfin 客户端。
- **个人 BT 网盘与媒体库种子下载**：集成 Transmission 或 qBittorrent，既支持管理员
  向媒体库下载种子（支持路径映射并在完成后自动入库扫描），也支持彼此隔离的个人
  **网盘**空间，提供全局去重存储、虚拟文件链接、边下边播、配额控制、实时 SSE 进度、
  延迟清理以及 400 天流量统计。
- **IPTV 直播与回看**：在桌面端和移动端外壳的 `/app/iptv` 中提供央视、卫视和数字频道
  列表，在本地设备上直接解析频道流，支持 XMLTV 节目单（EPG）、滚动窗口 HLS 直播以及
  节目回看（回看失败自动降级到直播）。
- **发现、排行榜、AI 助手与公告**：提供 TMDb 高分电影/剧集榜（可直达站内条目）与
  本站昨日播放排行；可选连接 OpenAI 兼容服务作为 AI 助手，基于当前用户可见的媒体库
  和观看记录回答问题，支持模型发现、推理强度设置、每日全站/单用户 Token 上限、并发与
  速率准入控制及用量统计；管理员可发布带版本号和已读回执的普通与弹窗 Markdown 公告。
- **Web 应用、主题与品牌定制**：同一服务提供响应式媒体客户端 `/app/` 和管理控制台
  `/admin/`。前台内置 **经典（Classic）** 和 **影院（Cinema）** 两套主题，支持站点标题、
  副标题、Logo、图标定制以及中英文双语界面。
- **用户、通行密钥（Passkey）与访问控制**：Argon2id 密码（至少 8 个字符）、默认 30 天
  /“记住我”180 天的服务端会话、用户名优先的 WebAuthn Passkey 登录、扫码授权登录
  （`/app/profile/authorize`）、设备与会话撤销、仅限交互式管理员会话管理的 API Key、
  按账户与 IP 的登录限流以及结构化审计日志。
- **客户端分发与仓库同步**：支持管理员手动上传或配置私有 GitHub / GitHub Enterprise
  仓库自动同步 Windows（`.exe`、`.msi`）、macOS（`.dmg`、`.zip`）、Linux（`.appimage`、
  `.deb`、`.rpm`）、Android（`.apk`）和未签名 iOS（`.ipa`）安装包；支持原生客户端应用内
  更新与浏览器首页下载卡片（含未签名 iOS `.ipa` 的浏览器侧载流程）。
- **多数据库、缓存与运维工具**：支持 SQLite、PostgreSQL（内置托管或外部）与 MySQL；
  可选 Redis 读缓存（`auto` / `enabled` / `disabled`）；自适应并发的持久化扫描任务与
  诊断工具、健康检查（`/health/ready`）、结构化滚动日志、终端诊断界面（`tjxy-tui`）
  和持久化安装配置。

## 快速安装

推荐的最终用户安装方式是拉取已经发布的 Docker 镜像。启动脚本会创建持久化
目录、启动 Compose 服务，并等待所有服务通过健康检查。部署主机不需要
Node.js、Rust 或 `HEROUI_KEY`。

### 环境要求

- Docker Engine 和较新的 Compose v2 插件

### 使用已发布 Docker 镜像

GHCR 上会发布多架构镜像（`linux/amd64` 和 `linux/arm64`），包含各版本标签以及
指向最新构建的 `latest` 标签。请在 [GitHub Releases](https://github.com/youtonghy/TJXY/releases)
查看当前版本，并在生产环境中固定使用具体版本标签（例如 `0.0.13`）。

仓库和 GHCR 镜像包目前是私有的，首次拉取前需要先登录：

```bash
docker login ghcr.io
./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media
```

`TJXY_IMAGE=ghcr.io/youtonghy/tjxy:0.0.13` 与 `--image` 等价。更新时将镜像改为新标签并
重新执行同一命令，即可拉取新镜像并重建应用容器。

### 自动管理 PostgreSQL

上面的命令会自动创建 PostgreSQL。也可以运行交互式启动脚本，同时传入已发布镜像：

```bash
./tjxy-setup --image ghcr.io/youtonghy/tjxy:0.0.13
```

选择 **Docker 启动** 和 **自动安装并管理 PostgreSQL**，也可以直接传入参数：

```bash
./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media \
  --port 8096
```

若未指定其他路径，脚本会把配置保存在 `.tjxy/config`，把应用数据保存在
`.tjxy/data`。在 Linux 上，请使用将来负责这些目录的账号运行脚本。启动完成后
打开 `http://127.0.0.1:8096/setup/`，创建第一个管理员账号。
首次运行后，省略 `--media` 会复用 `.tjxy/media-path` 中保存的路径；只有确实需要
更改映射时才显式传入 `--media`。

PostgreSQL 密码会自动生成并保存在 `.tjxy/postgres-password`，不会打印到
终端，也不会发送到浏览器。数据库只在 Compose 内部网络中可用。停止应用后，
数据仍保存在 `tjxy-setup_tjxy-postgres` Docker volume 中。

### 使用外部数据库

选择 external 模式即可使用已有的 SQLite、PostgreSQL 或 MySQL：

```bash
./tjxy-setup \
  --runtime docker \
  --database external \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --media /path/to/media
```

在浏览器安装向导中填写数据库信息。若数据库运行在 Docker 宿主机上，应使用
`host.docker.internal`，不能使用 `localhost`。Compose 已为 Linux 添加
`host-gateway` 映射，同时兼容 Docker Desktop。

TJXY 以启动参数的方式为 PostgreSQL 会话设置 `jit=off`：任务队列认领查询的
JIT 编译耗时远高于查询本身。若在 PostgreSQL 前使用 PgBouncer 等连接池，
需要允许该参数，例如配置 `ignore_startup_parameters = options`。每个连接最多
缓存 512 条预备语句，使复杂的目录查询复用执行计划；请为每个连接预留几十 MB 的
PostgreSQL 内存。

### 存储目录与端口

| 参数 | 默认值 | 容器路径或行为 |
| --- | --- | --- |
| `--config-dir PATH` | `.tjxy/config` | `/config`，包含 `tjxy.toml` |
| `--data-dir PATH` | `.tjxy/data` | `/data`，包含资源和日志 |
| `--media PATH` | `./media` | `/media`，可供媒体库和 STRM 目标访问 |
| `--media-mode ro` | `rw` | 以只读方式挂载媒体目录 |
| `--port PORT` | `8096` | 发布 TJXY HTTP 服务端口 |
| `--image IMAGE` | 未设置时从源码构建 | 推荐使用 `ghcr.io/youtonghy/tjxy:<tag>`。仅在从当前源码构建时省略 |

默认只监听宿主机的 `127.0.0.1`。使用同一台机器上的反向代理或 SSH 隧道时，
建议保持该设置。若需要直接从局域网访问，可以显式监听所有网卡，并通过防火墙
限制端口：

```bash
TJXY_PUBLISH_HOST=0.0.0.0 ./tjxy-setup \
  --runtime docker \
  --database postgres \
  --image ghcr.io/youtonghy/tjxy:0.0.13 \
  --port 8096
```

在受信任网络以外开放 TJXY 前，请配置 TLS 反向代理。

### 运维与升级

```bash
./tjxy-setup status
./tjxy-setup logs
./tjxy-setup stop
```

`stop` 会删除容器和 Compose 网络，但不会删除宿主机挂载文件或 PostgreSQL
volume。升级发布镜像部署前，应先备份数据库和宿主机目录，再把原命令中的镜像
版本改为新版本并重新执行；脚本会先拉取镜像，然后重建 TJXY。

文件系统存储升级后会持久化 root 级路径索引状态。挂载设备号或根 inode 变化时，TJXY
仍保持服务健康，但受影响 root 下的媒体会返回带 `Retry-After: 5` 的
`503 Service Unavailable`，直到一次递归验证和标题发布完成。数据库短暂中断后，启动流程和后台维护器
会回收过期工作租约并重新排队；递归验证中的子任务等待采用逐步退避，避免无效高频重试。重建期间不要反复重启容器；
进度日志会记录 root、已扫描目录/对象数、revision 和耗时。worker 启动前会终止旧 revision
的标题发现任务，请求处理不会再递归扫描文件系统。

包含新增数据库 migration 的版本无法直接用旧版二进制回滚，因为旧二进制会拒绝包含未知
migration 的数据库。回滚必须使用识别新 schema 的兼容构建，或同时恢复升级前数据库备份与旧镜像。

除非确定要永久删除自动管理的 PostgreSQL 数据，否则不要运行
`docker compose down --volumes`。

## 核心功能说明

### 多个流地址

同一台服务可通过多个地址访问时（例如 CDN、国内线路和局域网地址），在
**系统设置 → 流地址** 中逐个添加。每项包含名称和不带路径的
`协议://主机[:端口]`，最多 10 个。已登录的 Web 和桌面客户端会测量每个地址以及
当前打开地址的 `/System/Ping` 延迟，并从最快的地址加载视频、音频、外部播放器链接
和海报。API 请求和登录会话始终留在当前打开的地址。用户可以在播放页或用户中心切换到指定线路
或恢复自动选择；客户端每次检查线路都会重新读取地址列表，修改后无需重新登录即可看到；测速结果保留一天，起播时直接使用已知最快线路并在后台重新测速；自动模式下当前线路出错、6 秒内没有画面或播放中连续缓冲 10 秒时会依次切换到下一条，最后回到打开的地址（该地址不会因超时被切走）。

每个地址都必须反向代理到本服务，且不能改写路径或查询参数。海报使用 bearer token
跨地址请求，因此用户可能打开的每个地址（包括公开访问 URL）都必须列入，跨地址请求才会
被允许；HTTPS 页面会忽略 HTTP 地址。

### 种子下载（媒体库）

管理员可以在 **运维 → 下载** 中把种子交给 Transmission 或 qBittorrent。先在
**下载器** 标签页添加下载器（Web UI 地址、用户名和密码），再点 **添加种子**，
填入磁力链接或上传 `.torrent` 文件，并选择媒体库、其中的本地文件夹和可选子目录。
TJXY 每隔几秒查询一次下载器，下载完成后自动为该媒体库文件夹排队扫描，新文件无需手动
扫描即可入库。TJXY 不会移动、重命名或删除已下载的文件，做种由下载器自行负责。

- 密码使用 `TJXY_CREDENTIAL_KEYRING` 加密保存，接口不会返回；未配置密钥环时该功能不可用。
- 只能下载到本地文件系统类型的媒体库文件夹。
- 下载器看到的媒体目录路径与 TJXY 不同时（Docker，或通过共享挂载的另一台机器），填写
  **路径映射**：TJXY 看到的路径，以及下载器看到的同一路径。
- 建议开启下载器的未完成文件后缀（Transmission 的 “Append .part”、qBittorrent 的
  “为不完整的文件添加扩展名 .!qB”），避免实时目录监控提前收录未下完的文件。
- 下载器地址可以是局域网内的 `http://` 地址，只有管理员可以配置。

### 个人 BT 网盘

每位用户可以在前台拥有一个私人 **网盘**，内容来自自己添加的种子。该空间与媒体库隔离：其中内容不会被扫描、
匹配，也不会出现在首页、搜索和排行中。

- 在 **运维 → BT 管理 → 设置** 中设置：选择下载器，并填写 TJXY 主机上已存在、且既不包含
  也不位于任何媒体库文件夹内的目录。该目录会套用下载器的路径映射。
- 管理员始终可以使用；其他用户需在用户编辑页的 **BT 下载** 或 **BT 管理 → 用户** 中开通。
  关闭后保留其已有种子。
- 网盘分为 **文件**、**下载管理**、**流量**、**空间** 四页，顶部状态条显示当前下载速度、已用空间和本月流量。
  下载速度、进度和剩余时间实时刷新（默认每秒一次），实时通道不可用时自动改为轮询。
- 每个种子总是完整下载，只保存一份，位于 `<目录>/<info-hash>/`。多个用户添加同一种子时只下载一次并共享，
  用户之间看不到彼此的网盘。
- **文件** 是链接而不是副本。新建文件夹、重命名、移动和删除只修改数据库中该用户自己的链接，
  磁盘和下载器中的实际文件不会被改名或移动。已完成的文件可按网盘中的名称直接下载（支持断点续传）。
- 删除链接后该用户的空间立即释放。磁盘上的文件只有在没有任何用户链接、且超过宽限期后才会删除
  （默认 7 天；设为 `0` 则在下一次每小时清理时删除）。宽限期内再次添加同一种子会直接恢复，无需重新下载。
  种子的所有文件都无人使用时，TJXY 让下载器移除该种子并删除数据；只有部分文件无人使用时，
  TJXY 会等种子下载完成，从下载器移除种子但保留数据（停止做种），再只删除这些文件。
  **BT 管理 → 文件** 会列出待清理内容并可立即清理；管理员“为所有人移除”仍立即生效。
- 配额：可设置默认容量配额、同时下载数和每月流量配额，并按用户单独覆盖。用户保留的每个文件按完整大小计入，
  即使与他人共享；管理员不受限制。放不下的 `.torrent` 文件会被直接拒绝；磁力链接只有在用户已达到配额时才拒绝，
  获知大小后若超出配额则自动暂停。
- 每月流量 = 该用户种子的下载量（共享种子在持有者之间平均分摊）+ 在网盘中播放或下载的数据，按 UTC 自然月统计；
  上传只展示、不计入。流量用完后拒绝新任务并暂停其正在进行的下载（共享种子只有所有持有者都超额时才暂停），
  下个月或配额调高后自动恢复；已下载的文件仍可使用。管理员手动暂停的任务不会因此被恢复。
- 用户可以重试失败或丢失的下载；暂停、继续和限速仍只有管理员能操作。
- 下载过程中即可播放。TJXY 会让下载器按顺序下载（qBittorrent，以及 Transmission 4.1 及以上），
  并且只提供已下载的部分；请求尚未下载的位置时最多等待 10 秒，然后返回 `503` 和 `Retry-After`。
  索引位于文件末尾的 MP4 通常要等末尾下载后才能开始播放，MKV 等格式能更早开始。播放为直连（不转码），
  浏览器不一定支持所有格式，桌面客户端兼容性更好。TJXY 读取文件时不跟随软链接。
- 前台会记住每位用户在每个文件中看到的位置并从该处继续；看到 95% 及以上视为已看完。
- **BT 管理**（`/admin/bt/<页签>`，可直接链接）还提供实时概览、全部下载任务（暂停、继续、限速，以及新种子的默认限速）、
  按文件的下载进度，以及每日下载、上传和按用户统计的流量（保留 400 天）。设置中可配置实时刷新间隔（1 到 5 秒）
  和清理宽限期（0 到 365 天）。它会列出没有任何种子引用的哈希文件夹并可删除；这一功能和上面的延迟清理都需要
  TJXY 对 BT 目录有写权限。
- 已在下载到媒体库的种子不能再添加到这里，因为下载器对同一种子只能有一个保存位置。

### 客户端版本与仓库同步

管理员在“客户端版本”中上传 Windows（`.exe`、`.msi`）、macOS（`.dmg`、`.zip`）、Linux
（`.appimage`、`.deb`、`.rpm`）、Android（`.apk`）和未签名的 iOS（`.ipa`）安装包（支持 `x64`、
`arm64`、`universal` 架构），并按平台和架构指定最新版本。安装包保存在 `<assets 目录>/client-releases`
（单个上限 2 GiB）。已登录的原生客户端通过 `GET /ClientUpdates/Latest` 检查更新，并通过支持断点续传的
`GET /ClientUpdates/{id}/Download` 下载。

管理员也可以在“仓库同步”中填写私有 GitHub（或 GitHub Enterprise）仓库地址和只读访问令牌，代替手动上传。
服务器从最新发布的 Release 导入安装包（跳过草稿和预发布），校验大小和 SHA-256，并在版本更高时设为最新版，
不会覆盖更新的手动上传。服务器在启动时、每 6 小时以及客户端检查更新时（最多每 10 分钟一次）检查仓库，
每个平台和架构保留最近 3 个导入版本。令牌用凭据密钥加密保存，不会发给客户端。

已登录的浏览器用户可在主页的下载卡片中下载客户端，下载链接由 `POST /ClientUpdates/{id}/DownloadLink`
签发，有效期 5 分钟。iOS 无法自行安装未签名的安装包，因此 iOS App 和主页会在浏览器中打开该链接，由用户用
AltStore、SideStore、轻松签等侧载工具签名后安装。

### IPTV 直播与回看

桌面端（Tauri）和移动端应用外壳在前台 `/app/iptv` 提供 **IPTV** 页面，涵盖央视频道、卫视频道和数字频道。
由于上游接口不返回 CORS 响应头，频道解析与播放列表拉取通过客户端外壳的网络桥接在设备本地完成，因此普通浏览器
网页中不可用。

- **节目单（EPG）**：尽力拉取 XMLTV 节目单，在频道卡片显示当前正在播放的节目，并在播放页展示完整节目表。
- **直播与回看**：支持 JCE 时移的频道优先使用滚动窗口 HLS 直播会话，失败或不支持时回退到原始流地址；支持
  回看的频道可回看历史节目，若回看失败则自动降级回直播流。

### 主题、公告、排行榜与 AI 助手

- **前台主题与品牌**：管理员可在 **系统 → 主题**（`/admin/settings/theme`）切换 `/app/` 主题，
  内置 **经典（Classic）**（`contentWidth`：`standard`/`wide`；`accent`：`teal`/`emerald`）和
  **影院（Cinema）**（`density`：`comfortable`/`compact`；`contentWidth`：`standard`/`wide`；
  `accent`：`crimson`/`gold`/`teal`），管理后台 `/admin/` 保持固定界面。详见
  [主题开发](docs/themes.md)。
- **公告管理**：管理员可在 **公告管理**（`/admin/announcements`）创建、编辑、发布、归档和删除 Markdown
  公告，支持 **普通** 与 **弹窗** 两种类型、内容版本控制及用户已读回执。
- **排行榜与外部资料链接**：`/app/rankings` 展示 TMDB 高分电影、TMDB 热门剧集（匹配到站内媒体时可直接跳转）
  以及本站昨日播放排行。条目详情页在有外部 ID 时也会展示 TMDB、IMDb 和 TVDB 的跳转链接。
- **AI 助手**：在 **系统 → AI 助手**（`/admin/settings/ai`）接入 OpenAI 兼容服务，支持模型发现、连接测试、
  按模型配置推理强度（`off`、`low`、`medium`、`high`、`xhigh`、`max`）、自定义系统提示词、每日全站/单用户
  Token 限额以及用量统计面板。`/app/ai` 对话仅读取当前登录用户可见的媒体条目与观看记录。
- **Emby 导入与本地元数据管理**：`/Admin/Imports/Emby` 支持从 Emby 导入数据（凭据经 `TJXY_CREDENTIAL_KEYRING`
  加密，支持 dry-run、任务暂停/恢复以及发布到目标媒体库和用户）。在 **系统 → 元数据**（`/admin/settings/metadata`）页面中还可查看本地元数据文件
  数量与占用空间、配置存储路径，并清理孤立或未登记的残留文件。

## 播放与 Jellyfin 兼容性

### 客户端播放模式

TJXY 实现的是 Jellyfin 的原文件 Direct Play 子集，不提供服务端转封装或转码：

- **浏览器客户端**：只声明浏览器稳定支持的 Direct Play 容器，因此不声明 MKV。
- **桌面客户端**：在桌面外壳中支持原生播放，遇到浏览器不能直接解码的容器时，会使用本地 FFmpeg 转换为完整的
  VOD HLS 清单，并保留有限时长与可拖动进度。
- **移动端**：只选择设备原生可播放的来源。
- **外部播放器**：条目详情页和播放页支持复制临时直链，或按当前操作系统调用 **PotPlayer**、**VLC**、
  **IINA**、**Infuse** 或 **nPlayer**（使用短期播放票据）。

服务端请求转码时会回退到原文件交付；TJXY 不提供服务端 HLS manifest、直播源或通用转码服务，也不会承诺客户端
能够解码不支持的容器或编解码器。

### Jellyfin Media Player 与 Jellyfin Web (`/web/`)

Jellyfin Media Player 1.11 及更新版本会加载服务端托管的 Jellyfin Web 客户端。TJXY 可以将管理员自行提供的
Jellyfin Web 发行包挂载到 `/web/`，同时保留 `/app/` 的 TJXY 应用和 `/admin/` 的管理控制台：

```bash
TJXY_ADMIN_DIST_DIR=admin/dist \
TJXY_JELLYFIN_WEB_DIST_DIR=/usr/share/jellyfin/web \
./target/release/tjxy-server
```

配置的目录中必须包含 `index.html`。Jellyfin Web 采用 GPL-2.0 协议，不会打包进 MIT 协议的 TJXY 发行包。
本地开发时若 `data/jellyfin-web` 目录存在且包含 `index.html`，TJXY 会自动挂载它；`TJXY_JELLYFIN_WEB_DIST_DIR`
会覆盖该默认路径。两者均不可用时，服务端根路径仍打开 `/app/`。当前兼容基线为 Jellyfin Web 10.11.11，更换更新
版本前需先验证兼容性。Jellyfin Media Player 内置的 MPV 播放路径可直接播放服务端返回的兼容 MKV 来源。

### Jellyfin Direct Play 协议细节

- PlaybackInfo 接受可选或空的 POST body，并忽略 Jellyfin 服务端模型绑定同样会忽略的客户端查询提示。
- 原文件接口兼容 Jellyfin 使用的小写 `/videos`、`/audio` 路径和可选容器后缀；已认证请求缺少 `MediaSourceId`
  时，会选择当前用户有权访问的第一个可播放来源。
- `stream.mp4` 之类的后缀仅用于路由兼容，不会转换文件或改变真实响应 MIME。`static` 缺失或为 `false` 时仍交付
  原文件；这些 progressive 接口会将常见转码查询参数作为兼容提示接受，但仍返回原始字节和真实 MIME。仅使用
  PlaybackTicket 的请求仍必须携带票据绑定的明确媒体来源。
- 播放状态接口接受缺失或 `null` 的 `PositionTicks`，并将 `MediaSourceId=ItemId` 解释为默认媒体来源。
  `Playing`、`Progress` 或 `Stopped` 实际更新观看记录后，服务端会向当前用户发布 `UserDataChanged`；重复事件
  保持幂等，不会产生额外 revision 或通知。

### 播放准备等待预算

播放准备拥有独立的等待预算。`TJXY_PLAYBACK_WAIT_MS` 默认为 `15000`（允许 `0` 到 `30000` 之间的整数），
覆盖单次 `GET` 或 `POST /Items/{id}/PlaybackInfo` 请求内的存储同步前置、来源索引、探测排队和探测执行。
设为 `0` 时只安排任务不等待，仍会检查当前已发布结果。`TJXY_LAZY_WAIT_MS` 继续控制常规惰性目录工作（默认
`2500`，范围 `0`–`30000`），不控制播放等待或拉长播放事件上报。

- 已有可播放版本时会立即返回，其余符合条件的探测可在后台继续。传入明确 `MediaSourceId` 时只等待该版本；
  仅传入条目 ID 表示默认选择。只对外返回已发布、已探测、可见且位置可用的本地 TJXY 流路由。
- 等待预算结束时若仍在准备，PlaybackInfo 返回 HTTP `503`、`Retry-After: 2`、`Cache-Control: no-store`
  和准备中提示；终态准备失败同样返回 `503`，附带区分后的脱敏错误且不带重试提示。
- 准备完成但没有可用来源时，PlaybackInfo 返回 `ErrorCode: NoCompatibleStream`；成功响应省略 `ErrorCode`。
- 持久化任务在请求取消或超时后仍会继续；重复请求会合流到同一活跃任务，新请求直接读取已发布结果，不会被早先的
  空结果掩盖已完成的探测。
- HTTP 等待时间不会改变后台 worker 自身的探测超时上限。客户端与反向代理超时需要大于所选等待预算，且
  `Retry-After` 不保证第三方客户端会自动重试。

## 运行配置与运维

### 认证、Passkey 与反向代理

- **会话周期**：服务端签发的认证会话默认 30 天过期；勾选“记住我”时使用 180 天服务端有效期。登出、修改凭据以及
  管理员撤销会话仍会立即使其失效。
- **密码与 Passkey**：新密码至少 8 个字符；管理员重置密码必须提供新密码（发送 `ResetPassword` 但不带 `NewPw`
  的 Jellyfin 客户端会收到 `400` 并在提示中指明 `NewPw`）。注册 Passkey 需要会话令牌和当前密码；修改或重置密码、
  禁用账户时会同时删除该用户的 Passkey。在 **系统设置** 中开启 Passkey 后，用户可使用用户名优先方式登录或通过
  二维码授权其他设备。
- **API Key**：仅允许在交互式管理员会话中查看、创建或撤销 API Key。
- **限流与审计日志**：登录尝试按规范化后的账户（15 分钟内失败 10 次）和客户端地址（每分钟失败 30 次）限流，与
  客户端自报的 `DeviceId` 无关；认证事件以结构化日志（target 为 `tjxy_server::audit`）记录且不含凭据。
- **反向代理与 Cloudflare**：部署在反向代理之后时，将 `TJXY_TRUSTED_PROXIES` 设置为代理地址或 CIDR（例如
  `127.0.0.1`），以便从 `X-Forwarded-For` 取得真实客户端地址；未设置时使用对端地址，代理后的所有客户端将共用同一
  个地址额度。部署在 Cloudflare 之后时，请让反向代理把连接地址替换为真实访客地址（例如 OpenResty 使用
  `real_ip_header CF-Connecting-IP` 并把 Cloudflare 公布的网段写入 `set_real_ip_from`）。
- **安装代理头与旧版认证**：首次安装期间，除非显式设置 `TJXY_SETUP_TRUST_PROXY=true`，否则会拒绝转发代理头；
  尽量让 `/Setup/*` 仅可通过回环地址访问。旧版查询参数 API Key 认证可通过 `TJXY_LEGACY_QUERY_TOKEN=true|false`
  开关；基于请求头的旧版认证继续由 `TJXY_LEGACY_AUTH` 单独控制。

### 扫描、存储、数据库与缓存调优

- **扫描并发**：后台扫描默认使用 `TJXY_SCAN_CONCURRENCY=auto`：按待处理数量、CPU、可用内存、数据库和前台请求延迟，
  在 1–8 个并发任务间缓慢扩容、快速缩容；正在执行的任务会完成后再收缩。小于等于 32 项的待处理队列保持单并发，
  媒体解析同时最多使用 1–4 个后台名额，另为前台保留名额。可设置 `TJXY_SCAN_CONCURRENCY=1` 回退到单并发，或设置
  `2`–`8` 作为固定目标上限（固定模式仍受负载保护，采样不可用时退回 `1`）。修改后需重启生效；SQLite 写入仍然串行。
- **定时刷新与监听**：`TJXY_MEDIA_REFRESH_INTERVAL_SECONDS` 默认 `3600`（每小时一次；`0` 禁用，最大
  `2592000`）。实时文件系统监听默认为 `TJXY_FILESYSTEM_REALTIME=true`。
  监听器合并重复路径，通常在静默 500 毫秒后提交。持续变更时，收集满 2 秒或达到 2,048 个不同路径就提交一批。
  索引重建期间漏收事件、监听溢出或处理失败时，服务会在索引就绪后安排账户校验。入队失败会自动重试，
  间隔从 1 秒逐步增加到 30 秒。
- **增量校验与 revision**：未变化的存储观察不再推进 catalog revision，目录列表未变化时保持该目录的 children
  revision 不变，对完全相同的再次观察不再产生变更事件；只有新增、修改、移动、恢复或移除的子项才会推进它们。来源
  重建的 manifest 与当前 publication 相同时会直接复用，不再重新索引和解析元数据。入队新的 `ResolveMetadata`
  revision 会删除同一条目更旧的 Pending 任务，队列维护每轮也会清理落后于当前 revision 的 Pending 任务（每轮最多
  5,000 条）。
- **路径隔离**：`TJXY_LOCAL_REFERENCE_ROOT` 可把 STRM 目标这类绝对本地引用限制在一个绝对目录内；不设置时以文件
  系统根为边界，生产环境应设置为媒体挂载目录，避免媒体库中的文件指向宿主机上的其他文件。`TJXY_MEDIA_BROWSER_ROOTS`（或 `/Admin/System/Settings` 接口中的 `MediaBrowserRoots` 字段）
  可限制管理后台目录选择器允许浏览的宿主机根目录。
- **数据库连接池与读取准入**：数据库连接池由请求处理与后台 worker 共用，默认 20 个连接、获取超时 10 秒；可通过
  `TJXY_DATABASE_MAX_CONNECTIONS`（`2`–`200`）和 `TJXY_DATABASE_ACQUIRE_TIMEOUT_SECONDS`（`1`–`300`）调整，总量应
  低于与其他应用共享的 PostgreSQL `max_connections`。PostgreSQL 会话会结束空闲超过 60 秒的事务，任务通知监听使用池外
  的独立连接。前台媒体读取只在建立上游连接时占用存储准入名额，最多等待 5 秒，超时返回带 `Retry-After` 的 `503`。
- **可选 Redis 读缓存**：通过 `TJXY_REDIS_MODE`（`auto` 默认仅本地可用、`enabled`、`disabled`）、`TJXY_REDIS_URL`
  （默认 `redis://127.0.0.1:6379`）、`TJXY_REDIS_KEY_PREFIX`（`tjxy`）、`TJXY_REDIS_CONNECT_TIMEOUT_MS`（`200`）、
  `TJXY_REDIS_HOME_TTL_SECONDS`（`300`）、`TJXY_REDIS_ITEM_TTL_SECONDS`（`1800`）和
  `TJXY_REDIS_EMPTY_TTL_SECONDS`（`3`）配置。
- **AI 准入限流**：可通过 `TJXY_AI_REQUESTS_PER_MINUTE`（默认 `10`，`1`–`1000`）、
  `TJXY_AI_MAX_CONCURRENT_STREAMS`（默认 `8`，`1`–`1000`）、
  `TJXY_AI_MAX_CONCURRENT_STREAMS_PER_USER`（默认 `2`，`1`–`100`）和 `TJXY_AI_DAILY_QUOTA`
  （默认 `100`，`1`–`100000`）覆盖默认限制。

### 任务历史保留与数据库维护

当前版本完成的工作任务默认保留 7 天。可将 `TJXY_WORK_HISTORY_RETENTION_DAYS` 设置为 `1` 至 `3650`，
或通过 `TJXY_WORK_HISTORY_RETENTION_ENABLED=false` 暂停保留。

- 新签发播放票据时，服务会顺带回收当前登录会话下最多 32 张已过期的票据。独立的每日会话维护任务还会
  分批回收已过期至少 180 天的票据，每轮最多 2,000 张。播放历史和仍被引用的登录会话会保留，不阻塞其他旧会话清理。
- 保留 worker 每次最多登记 1,000 条旧版本遗留的终态任务，并以每事务最多 100 条的短批次清理。
- 退休的 publication 会按所属任务原始完成时间重新入队，也覆盖旧版本已压缩的数据；仍有活动引用或活跃任务依赖时不会
  删除。清理过期投影不会删除媒体文件。
- PostgreSQL 和 SQLite 的任务领取索引只保留 `Pending` 与 `Running` 任务。PostgreSQL 会在迁移事务内替换索引，
  因此任务历史较大时，升级后的首次启动可能需要更长时间。历史已处理 outbox 也会由后台分批清理；storage 事件进入
  dead-letter 后保留 7 天。
- 删除记录不会立即缩小现有数据库文件。大规模清理后可在正常运行期间执行 `VACUUM (ANALYZE)`；若需要将空间归还给
  文件系统，应单独安排维护窗口执行 `VACUUM FULL`，或使用 `pg_repack` 等 PostgreSQL 在线重整工具。

## 本地安装

本地构建需要 Rust 1.88 或更高版本、Node.js 22.12 或更高版本、pnpm 10
（`corepack enable` 会使用 `admin/package.json` 固定的版本），以及已经准备好的
前端依赖。如果本地运行 TJXY、同时使用自动管理 PostgreSQL，还需要 Docker。

使用启动脚本进行本地安装：

```bash
./tjxy-setup --runtime local --database external --media /path/to/media
```

让 TJXY 在本地运行，同时通过 Docker 自动创建 PostgreSQL：

```bash
./tjxy-setup \
  --runtime local \
  --database postgres \
  --media /path/to/media \
  --postgres-port 5433
```

手动构建方式：

```bash
pnpm --dir admin run build
cargo build --release --locked -p tjxy-server --bin tjxy-server
TJXY_ADMIN_DIST_DIR=admin/dist ./target/release/tjxy-server
```

本地构建默认显示产品版本 `0.0.0`。需要手动写入构建版本时，应向前后端传入同一版本：

```bash
VITE_TJXY_VERSION=0.2.0 pnpm --dir admin run build
TJXY_BUILD_VERSION=0.2.0 cargo build --release --locked -p tjxy-server --bin tjxy-server
```

可以额外通过 `VITE_TJXY_COMMIT` 将构建提交哈希显示在管理后台的“关于”页面。
发布工作流会自动注入已经校验的发布版本与提交哈希。

打开 `http://127.0.0.1:8096/setup/` 完成安装。默认情况下，安装配置文件会
保存在当前平台的配置目录中；可以通过 `TJXY_CONFIG_FILE` 指定明确路径。

## Linux 发行包

[GitHub Releases](https://github.com/youtonghy/TJXY/releases) 为 glibc 2.35
或更高版本的系统提供 `linux-x86_64-gnu` 和 `linux-aarch64-gnu` 压缩包。
发行包已经包含 Web 资源、服务端和终端工具，因此不需要安装 Rust 或 Node.js
工具链。

```bash
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf tjxy-v0.0.13-linux-x86_64-gnu.tar.gz
cd tjxy-v0.0.13-linux-x86_64-gnu
./tjxy
```

终端工具可以启动、停止、重启和检查服务端。按 `g` 可以切换中文和英文。

## 首次启动配置

在安装配置文件创建之前，TJXY 只提供安装页面。安装向导用于配置品牌信息、
必要时的数据库连接、网络设置以及第一个管理员账号。完成安装后：

- `/app/` 提供普通用户媒体客户端；
- `/admin/` 提供管理员控制台；
- `/health/ready` 返回应用与数据库就绪状态；
- 安装页面地址会重定向到已安装的应用。

完成后的配置中保存了安装身份和数据库地址。在本地与 Docker 之间切换，或者
在自动管理与外部数据库之间切换时，不要复用同一个 `tjxy.toml`。
`tjxy-setup` 会检测这种情况，并要求使用新的 `--config-dir`，不会静默修改
已有安装。

## 从源码构建

源码构建面向维护者。需要 Node.js 22.12 或更高版本、pnpm 10、已经准备好的
`admin/node_modules` 前端依赖；编译服务端时还需要 Rust 1.88 或更高版本。
HeroUI Pro 是受许可保护的构建依赖。发布版本前，必须将 `HEROUI_KEY` 保存为
GitHub Actions repository secret。本地准备源码时也可以在 `admin/` 中安装，
但不要把密钥提交到仓库：

```bash
cd admin
HEROUI_KEY="<your-key>" pnpm dlx hpsetup@latest --auto
pnpm run build
cd ..
```

注意执行 `pnpm install` 会清空 `admin/node_modules/@heroui-pro/react/dist`，且
`hpsetup` 默认会把 `@heroui-pro/react` 升到最新版，除非像 `Release` 工作流那样先固定成
`admin/pnpm-lock.yaml` 中的版本。

`Release` workflow 只在生成 `admin/dist` 时使用 `HEROUI_KEY`。已发布镜像和
Linux 发行包已经包含构建好的前端，部署主机永远不需要这个密钥。若要从当前
源码构建 Docker 而不是拉取 GHCR 镜像，请省略 `--image` 和 `TJXY_IMAGE`：

```bash
./tjxy-setup --runtime docker --database postgres --media /path/to/media
```

`.github/workflows/release.yml` 会从 `main` 分支同时支持定时每日预发布与手动发布：

- **每日预发布（Nightly）**：每天台北时间 04:00 检查，当 `main` 自上一次自动预发布后有
  新提交时发布 `vYYYYMMDD` 标签。
- **手动发布**：进入 **Actions > Release > Run workflow**，输入语义化版本（如 `0.2.0`
  或 `v0.2.0`），或留空以立即运行每日检查。CI 会构建锁定的 `main` 提交并创建对应 tag、
  GitHub Pre-release（附带 Linux 压缩包和 `SHA256SUMS`）以及多架构 GHCR 镜像
  （`<version>` 与 `latest`）。

## 开发

服务端是基于 Axum 和 SeaORM 的 Rust 2024 workspace。前端使用 React 19、
HeroUI v3、Tailwind CSS v4 和 Vite。

```bash
# 前端
pnpm --dir admin run typecheck
pnpm --dir admin run lint
pnpm --dir admin test --run
pnpm --dir admin run build

# Rust workspace（与 CI 一致的工具链）
cargo +1.88.0 test --workspace --locked -- --test-threads=2
cargo +1.88.0 clippy --workspace --all-targets --locked -- -D warnings
cargo +1.88.0 fmt --all -- --check
```

数据库测试默认使用 SQLite。运行跨数据库测试时，可以通过
`TJXY_TEST_DATABASE_URL` 指向专用的 PostgreSQL 或 MySQL 测试实例。每个测试
都会创建独立的数据库或 schema。

通过环境变量提供安装阶段的 PostgreSQL 时，连接默认要求 TLS。可将
`TJXY_SETUP_POSTGRES_TLS` 显式设为 `disable`、`prefer` 或 `require`。内置
Compose 仅对限制在私有 Docker 网络内的 PostgreSQL 流量使用 `disable`；可从
外部访问的数据库应保留默认的 `require`。

## 文档

- [API 兼容性矩阵](docs/api-parity.md)
- [主题开发](docs/themes.md)
- [实现计划](PLAN.md)
- [English README](README.md)

## 许可证

TJXY 使用 [MIT License](LICENSE)。
