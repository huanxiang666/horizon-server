# Horizon 控制面板

`horizon-panel` 是 `horizon-server` 的独立 HTTPS 仪表盘，和服务器一起打包、独立运行。

## 启动

```bash
./horizon-panel --dir /path/to/server --bind 0.0.0.0:8443
```

默认监听 `0.0.0.0:8443`，首次启动在服务器目录生成 `.horizon-panel/`：

- `panel-cert.der` / `panel-key.der`：自签 HTTPS 证书和私钥
- `auth.json`：管理员账户，首次运行是 `admin` / `admin`，首次登录强制修改密码

浏览器访问 `https://<服务器IP>:8443`，首次需要信任自签证书；也可以在面板登录页下载 `panel-cert.pem`。

## 功能

- 仪表盘：运行状态、TPS/MSPT、玩家、内存、CPU、崩溃次数、日志
- 服务器控制：启动 / 停止 / 重启（调用 `horizon-server`）
- 文件管理：浏览服务器目录，在线编辑文本文件，路径限制在服务器目录内
- 配置文件：直接编辑 `server.toml`
- 服务器设置：崩溃自动重启、内存上限、CPU 上限
- 日志：查看最新日志
- HTTPS 自签证书、Argon2 密码哈希、首次登录强制改密、会话 Cookie、CSRF 头

## 资源上限

内存/CPU 上限写入 `server.toml`：

```toml
[engine]
memory_limit_mb = 1024      # 0 = 不限制
cpu_limit_percent = 50      # 0 = 不限制；100 = 单核 100%
```

Linux 下由 `horizon-server` 通过 cgroup v2 对引擎生效，保存后需要重启服务器。非 Linux 平台会保留设置但不强制。

## 重置管理员密码

```bash
./horizon-panel --dir /path/to/server --reset-password
```

会恢复为 `admin` / `admin`，并要求下次登录修改。
