# Horizon 双平台服务器

面向 Minecraft Java Edition 26.3 的 Rust 服务端发行与原生模组扩展。  
本项目在上游 Horizon 源码基础上，补齐了 **Java 跨版本、基岩版接入、本地账号认证、Floodgate 可信身份、TPA/Home 基础命令**，并提供低配服务器默认档与离线部署资料。

## 我们的特点

| 方向 | 内容 |
| --- | --- |
| 原生 Rust 服务端 | 基于 Horizon 引擎，Minecraft Java 26.3（协议 777），默认低内存配置 |
| 统一 Java 跨版本入口 | ViaProxy 监听 `25565`，支持 Java 1.7.2～26.4；Horizon 后端只监听内部 `127.0.0.1:25566` |
| 基岩版接入 | Geyser 2.12.2-b1338 使用 NetherNet，监听 `19132`（TCP/UDP），后端连接同一 Horizon 世界 |
| Java 本地认证 | `/reg`/`/r`、`/login`/`/l`、`/captcha`，60 秒登录时限；验证码先于密码，支持直接在聊天栏输入 |
| 安全密码存储 | Argon2id 哈希，每账户独立随机盐；账号数据原子写入世界数据目录 |
| 地图验证码 | 2 位字母/数字、干扰线+噪点；连续错误 5 次换图；同一真实 IP 每个自然日只需一次，换 IP 重新验证 |
| Floodgate 免验证 | 验证 Geyser 的 AES-128-GCM 加密身份段；只有 GCM 校验通过且用户名、来源地址匹配的 Bedrock 会话才免本地密码/验证码，失败关闭 |
| 未认证保护 | 未登录先传回出生点、锁定无敌、暂存背包与飞行能力；登录成功后恢复并默认获得飞行权限 |
| 基础玩法命令 | `/tpa`、`/tpahere`、`/tpaccept`、`/tpdeny`、`/sethome`、`/home`、`/delhome`、`/homes`、`/spawn`、`/setspawn`、`/heal`、`/feed`、`/fly`、`/gm` |
| 经济与计分板 | `/money`、`/pay`、`/baltop`、管理员 `/eco`；右侧计分板显示服务器名、延迟 ms、内存、TPS、金币；`/servername` 可改名称 |
| 低配默认档 | 10 人、视距 6、模拟距离 4、`low_memory=true`，两个 Java 网关各 384 MB 堆上限 |
| 离线/可复现发行 | 提供便携 JDK、游戏资源、网关 JAR、离线部署脚本与端口/配置说明；GitHub Actions 构建 Windows/Linux 服务端包 |
| 新手友好文档 | 中文开服说明、端口表、代理架构、认证命令和离线部署步骤 |

## 架构与端口

```text
Java 26.3 / 1.7.2～26.4 客户端
        │ 25565/TCP
        ▼
   ViaProxy 3.5.0 ──► 127.0.0.1:25566 Horizon 引擎（Minecraft 26.3）
        ▲                         ▲
        │                         │
Bedrock 26.40～26.70 ──► Geyser 2.12.2 :19132（TCP/UDP）
        │
        └── Floodgate 身份段写入握手主机名，由 horizon_server_bundle 校验
```

- **对外 Java 入口**：`25565/TCP`（ViaProxy）
- **Horizon 后端**：`127.0.0.1:25566`，只供本机网关连接
- **基岩入口**：`19132/TCP+UDP`（Geyser NetherNet）
- 世界、账号和家数据统一保存在运行目录；账号文件位于 `world/horizon-mod-data/horizon_server_bundle/accounts.json`

## 认证与命令

首次进入 Java 服务器后，在 60 秒内完成：

```text
# 先查看 2 位地图验证码，直接在聊天栏输入（也可 /captcha <字符>）
/reg <密码> 或 /r <密码>    # 可再带一次确认密码
```

已注册玩家重新进入：

```text
# 同一真实 IP 当天已通过验证码时跳过地图
/login <密码> 或 /l <密码>
```

同一真实 IP 每个自然日只需一次验证码，换 IP 后重新验证。注册成功消息会回显本次密码，并提示下次使用 `/login` 或 `/l`。密码长度 8～64 个字符。基岩玩家通过 Floodgate 身份校验后自动认证并默认飞行。

基础命令：

```text
/tpa <玩家>                 请求传送到玩家
/tpahere <玩家>             请求玩家传送到你这里
/tpaccept [玩家]            接受传送请求
/tpdeny [玩家]              拒绝传送请求
/sethome [名称]             设置家（默认 home，最多 7 个）
/home [名称]                传送回家
/delhome [名称]             删除家
/homes                      列出家
/money                      查看金币
/pay <玩家> <金额>          转账
/baltop                     金币排行榜
/spawn                      回世界出生点
/heal /feed /fly            治疗、饱食、开关飞行
# 管理员（权限等级 2+）
/setspawn                   设置世界出生点
/gm <survival|creative|adventure|spectator>
/eco set|add|take <玩家> <金额>
/eco start <金额>           设置新玩家初始金币
/servername <名称>          修改右侧计分板服务器名称
/ip [玩家]                  查看真实 IP（非本人需要权限 2）
```

## 运行与部署

仓库中的 `horizon-native-mods/horizon_server_bundle` 是原生服务端模组，提供上述认证、Floodgate 与 TPA/Home 功能。GitHub Actions 工作流 `.github/workflows/build-server.yml` 会构建 Linux/Windows 服务端产物，并把原生模组包装入 `horizon-native-mods/`。

运行前需要准备：

1. Minecraft Java Edition 26.3 的游戏资源和官方服务端 JAR（通过 `horizon-prepare` 生成 `resources/`）；
2. 便携 JDK、ViaProxy、Geyser 和对应配置（发行包/部署脚本中提供）；
3. `gateways/geyser/key.pem`：16 字节随机 Floodgate 共享密钥，权限 `0600`，Geyser 配置 `java.auth-type: floodgate`；
4. Geyser 的 `validate-bedrock-login: true` 保持开启；断网时 Bedrock Xbox 验证不可用，此时基岩新连接会被拒绝或要求本地认证，不应关闭校验降级。

```powershell
# Windows 首次联网部署（在发行包目录）
powershell -ExecutionPolicy Bypass -File .\setup-server.ps1

# 启动 / 状态 / 停止
powershell -ExecutionPolicy Bypass -File .\启动服务器.ps1
.\horizon-server --dir . status
powershell -ExecutionPolicy Bypass -File .\停止服务器.ps1
```

统一配置、端口修改、IPv6、低配档和离线包说明见 [新手开服说明.md](新手开服说明.md) 与 [任务交接.md](任务交接.md)。

## 当前边界

- 这是测试发行阶段：公网部署前请根据实际规模调整防火墙、白名单、管理面板和认证策略。
- Java 离线模式本身不验证正版账号；本项目的本地认证插件用于补齐账号门禁，但不等同于 Mojang 正版验证。
- Floodgate 可信判断只接受 AES-128-GCM 标签验证通过的 Geyser 数据；密钥缺失、格式错误或标签失败时直接拒绝。
- 当前原生模组使用聊天命令完成认证；密码对话框等客户端交互尚未纳入首个 MVP。
- 基岩版需要互联网完成 Xbox 验证；Geyser 支持范围为 Bedrock 26.40～26.70。

## 归属与许可

上游项目：[Horizon](https://github.com/horizon-rust/horizon)，Horizon 原项目采用 LGPL-3.0-or-later；保留的 MIT 部分见 `LICENSES/MIT.txt`，第三方组件声明见 `THIRD_PARTY_NOTICES.md`。

本项目不包含 Mojang 的游戏 JAR、资源文件或经反编译的游戏代码；运行所需游戏文件由使用者从自己的 Minecraft Java Edition 副本准备。Minecraft 是 Mojang Studios/Microsoft 的商标，本项目与 Mojang 或 Microsoft 无关联。
