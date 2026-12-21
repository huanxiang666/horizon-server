# Horizon 控制面板

`horizon-panel` 是 `horizon-server` 的独立 HTTPS 仪表盘，和服务器一起打包、独立运行。

## 启动

```bash
./horizon-panel --dir /path/to/server --bind 0.0.0.0:8443
```

默认监听 `0.0.0.0:8443`；如果 `.horizon-panel/bind` 存在则使用其中保存的地址，命令行 `--bind` 优先。登录后可在“服务器设置”修改监听端口，保存后重启面板生效。首次启动在服务器目录生成 `.horizon-panel/`：

- `panel-cert.der` / `panel-key.der`：自签 HTTPS 证书和私钥
- `auth.json`：管理员账户，首次运行是 `admin` / `admin`，首次登录强制修改密码
- `bind`：Web 界面保存的监听地址

浏览器访问 `https://<服务器IP>:8443`，首次需要信任自签证书；也可以在面板登录页或“HTTPS 证书”页下载当前证书。

## 功能

- 仪表盘：运行状态、TPS/MSPT、玩家、内存、CPU、崩溃次数、日志
- 服务器控制：启动 / 停止 / 重启（调用 `horizon-server`）
- 文件管理：浏览服务器目录；上传、下载、在线编辑、新建文件/文件夹、重命名、删除；按目录打包 ZIP 下载备份
- 编辑器：多标签页、接近全屏的编辑窗口、浅色语法高亮（TOML / YAML / JSON / Shell / JS / CSS / HTML / Markdown）、行号；单文件在线编辑上限 2 MB，上传上限 128 MB
- 配置文件：直接编辑 `server.toml`，保存后重启生效
- 服务器设置：崩溃自动重启、内存上限、CPU 上限；控制面板监听端口
- 跨版本组件：管理 `gateways/viaproxy`（ViaProxy，Java 版跨版本代理）和 `gateways/geyser`（Geyser，基岩版入口）的启动、停止、重启、日志和配置编辑
- 终端：游戏控制台 + 多个自定义终端标签页；Shell 可运行任意命令（如 `./frpc -c frpc.toml`），支持停止、重启、关闭、历史命令和常用命令预设
- 启动脚本：列出服务器目录中的 `.sh/.bash/.bat/.cmd/.ps1`，预览并打开编辑，可新建脚本
- HTTPS 证书：支持上传自己的 PEM 证书和私钥，安装后新连接立即生效；可恢复自签证书
- 账户安全：登录后随时修改管理员密码；连续 5 次登录失败锁定 10 分钟（第 5 次返回 HTTP 429 和 `Retry-After`）
- 日志：查看最新日志
- 安全：路径限制在服务器目录内、拒绝符号链接和受保护目录、Argon2 密码哈希、首次登录强制改密、会话 Cookie、CSRF 头

> 终端会以 `horizon-panel` 进程的用户身份执行命令，并工作于服务器目录。请只在可信网络中使用，或通过防火墙限制面板端口的访问来源。

## 跨版本 Java 组件

面板读取 `gateways/viaproxy` 下的 `ViaProxy-*.jar` 和 `gateways/geyser` 下的 `Geyser-Standalone*.jar`，并在各自目录启动进程；PID 写入 `viaproxy.pid` / `geyser.pid`，日志写入 `run.log`。启动前需要 Java 21+：面板优先使用 `gateways/java/bin/java`，其次使用组件目录的 `jre`，最后查找 `JAVA_HOME` 和 `PATH` 中的 `java`。ViaProxy 3.5 推荐 Java 25，但 Java 21 可以运行。

“跨版本组件”页提供启停、重启、日志查看和配置编辑；配置编辑复用大窗口代码编辑器。未安装 JAR 的组件不会出现在列表中。Geyser 的 Bedrock 端口默认是 UDP 19132，ViaProxy 的默认监听端口由 `viaproxy.yml` 决定。

## 资源上限

内存/CPU 上限写入 `server.toml`：

```toml
[engine]
memory_limit_mb = 1024      # 0 = 不限制
cpu_limit_percent = 50      # 0 = 不限制；100 = 单核 100%
```

Linux 下由 `horizon-server` 通过 cgroup v2 对引擎生效，保存后需要重启服务器。非 Linux 平台会保留设置但不强制。

## 自定义证书

在“HTTPS 证书”页填写证书和私钥 PEM，或分别上传文件后点击“安装并应用”。证书链可以包含中间证书；私钥必须是未加密的 PEM。面板把文件保存在 `.horizon-panel/panel-cert.pem` 和 `.horizon-panel/panel-key.pem`，并优先于自签证书使用。

## 重置管理员密码

```bash
./horizon-panel --dir /path/to/server --reset-password
```

会恢复为 `admin` / `admin`，并要求下次登录修改。
