# 花式生存 · Horizon 服务端插件

面向 Minecraft Java Edition 26.3（协议 777）的 Rust 服务端原生插件，运行在 [Horizon](https://github.com/horizon-rust/horizon) 之上。  
本仓库在 Horizon 源码基础上加入「花式生存」玩法层：本地账号认证、菜单、经济、VIP、领地、箱子商店、GWork、主城保护、计分板与控制面板。

> 实现分支：`strawberry-auth`。

![花式生存服务器图标](docs/media/server-icon.png)

当前公开服：`mcbbb.top`（Java `25565`，面板 `https://mcbbb.top:8006`）  
服务器地址：`g8.work` · QQ群：`661473263` · 最大在线：100 人 · 世界出生点：`1968 -22 1859`

> 视觉主题是「甜蜜草莓」；品牌名是「花式生存」。草莓只作为配色、图标和装饰，不替代品牌。

## 当前 MOTD

```text
花式生存 · 建筑 · 冒险 · 探索 · PvP · 竞技 · 商店 · 领地
支持 1.7.2-26.4 | g8.work | QQ群 661473263
```

ViaProxy 3.5.0 实际支持 Java 1.7.2～26.4；Horizon 后端为 26.3，推荐使用 **26.3**。MOTD 第二行已缩短，只保留支持范围、地址与 QQ 群；MOTD 使用兼容全版本的 `§` 色码，图标与文档使用十六进制配色。

## 功能总览

| 模块 | 能力 |
| --- | --- |
| 账号与登录 | `/reg`、`/login`、`/captcha`、`/cp`；地图验证码；IP 自动登录；异地登录保护；失败封禁与注册限额 |
| 登录体验 | actionbar 分步提示；关键指令金色、说明文字青色、错误红色、成功绿色；验证码/登录/注册三步双语；聊天栏不再刷屏 |
| 玩家加入/退出 | 统一显示 `[+] 名字` 与 `[-] 名字`，由插件接管，英文原版提示不再刷出 |
| 菜单与界面 | `/menu`、`/helps`、`/city`；草莓风格 54 格菜单；分城选择与语言切换；登录后发放菜单钟表 |
| 基础玩法 | `/tpa`、`/tpahere`、`/tpaccept`、`/tpdeny`、家、`/spawn`、`/back`、`/rtp`、`/heal`、`/feed`、`/fly`、`/gm` |
| 经济 | 初始金币 1000；`/money`、`/bal`、`/pay`、`/baltop`、`/eco` |
| VIP | `/color`、`/prefix`、`/vtitle`；OP 可 `/vip <玩家> <天数>` 与 `/vip remove` |
| 领地 | 50×50、30 天；`/claim`、同伙、回领地、信息、删除、命名；方块/容器/爆炸/PvP/actionbar 独立开关 |
| 箱子商店 | 领地内最多 20 个；30 天有效期；`/shop`、`/qs`；续期/拆除/交易记录；SNBT 组件牌子 |
| GWork | 180 秒一轮；四档奖池 100 / 1000 / 5000 / 10000 金币；免费领取与付费抽奖；奖池物品中文名 |
| 五城与保护 | Aetheria、Port City、Cyber Meteor、Medieval Nether、BEST Arena；禁止破坏/放置/水桶/岩浆桶/鱼桶/流体蔓延/爆炸/踩踏农田；主城与港口禁止 PvP |
| 计分板 | 侧栏只留标题「花式生存」；Tab 显示延迟、金币、TPS、在线人数、IP 与 QQ 群 |
| 控制面板 | HTTPS `8006`、自签证书、文件/编辑/上传/下载/重命名/备份、多标签终端、内存/CPU 限制、崩溃自动重启 |
| 国际化 | 注册/登录/验证码提示中英双语；菜单可切换 English / 中文；语言按账号保存 |
| 反作弊 | 重复触发时 1 分钟 → 2 分钟 → 3 分钟上限的临时限制；中英文提示 |

## 指令速查

### 账号与登录

| 指令 | 说明 |
| --- | --- |
| `/register <密码> [确认密码]` | 注册；别名 `/reg`、`/r`。密码 8～64 个字符 |
| `/login <密码>` | 登录；别名 `/l` |
| `/captcha <2位字符>` | 输入地图验证码；别名 `/c`。验证码阶段也可直接在聊天栏输入 2 位字符，或直接输入 `/1A` |
| `/cp <旧密码> <新密码>` | 修改密码；别名 `/changepassword`。新密码至少 8 位 |
| `/unregister <玩家>` | 取消注册账号；别名 `/delaccount`；OP（权限 2+） |
| `/menu`、`/helps` | 打开花式生存主菜单；需要先登录 |
| `/city` | 直接打开分城选择菜单；需要先登录 |

登录流程：

1. 新账号先看第 9 格地图，输入 2 位验证码；
2. 验证码通过后，按 actionbar 提示使用 `/reg <密码>` 或 `/login <密码>`；
3. 同一账号在同一真实 IP 再次进入时自动登录；换 IP 后重新走验证码与密码，验证完成后回到原来的位置；
4. 登录前会暂存背包、位置与飞行能力，登录成功后恢复；未登录期间传送回出生点、锁定无敌，聊天与命令受到限制。

账号安全：

- 密码使用 Argon2id 哈希，每账户独立随机盐；账号数据原子写入世界数据目录。
- 同一 IP 5 分钟内累计 8 次验证码/密码失败，封禁 10 分钟；同一会话密码连续错误 5 次断开。
- 同一 IP 每小时最多注册 3 个账号；全服每小时最多注册 30 个；账号总数上限 5000。
- 验证码连续错误 5 次自动更换新地图。
- 验证码地图为 2 位字母/数字，带干扰线和噪点；同一真实 IP 每个自然日只需通过一次验证码。
- 可选支持 Floodgate 信任身份（需额外部署 Geyser）；当前公开部署未启用基岩入口。

### 基础玩法

| 指令 | 说明 |
| --- | --- |
| `/tpa <玩家>` | 请求传送到玩家 |
| `/tpahere <玩家>` | 请求玩家传送到你这里 |
| `/tpaccept [玩家]` | 接受传送请求 |
| `/tpdeny [玩家]` | 拒绝传送请求 |
| `/sethome [名称]` | 设置家；默认名称 `home`，最多 7 个 |
| `/home [名称]` | 传送回家 |
| `/delhome [名称]` | 删除家 |
| `/homes` | 列出自己的家 |
| `/spawn` | 回到世界出生点 |
| `/back` | 返回上次死亡地点；没有记录时不可用 |
| `/rtp` | 随机传送到 ±3000 格，冷却 60 秒 |
| `/heal` | 恢复生命值 |
| `/feed` | 恢复饱食度 |
| `/fly` | 切换飞行 |
| `/gm <模式>` | 切换游戏模式（survival / creative / adventure / spectator）；OP（权限 2+） |
| `/setspawn` | 设置世界出生点；OP（权限 2+） |
| `/ip [玩家]` | 查看真实 IP；查看他人需要 OP（权限 2+） |

家名称只能包含小写字母、数字、下划线和连字符，长度 1～16；传送请求 60 秒内有效。

### 经济

| 指令 | 说明 |
| --- | --- |
| `/money`、`/bal` | 查看自己的金币 |
| `/pay <玩家> <金额>` | 转账给在线玩家 |
| `/baltop` | 金币排行榜 |
| `/eco set <玩家> <金额>` | 设置余额；OP |
| `/eco add <玩家> <金额>` | 增加余额；OP |
| `/eco take <玩家> <金额>` | 扣除余额；OP |
| `/eco start <金额>` | 设置新玩家初始金币；OP |
| `/servername <名称>` | 修改侧栏计分板服务器名称；OP |

新玩家初始金币 1000；单笔金额上限 1,000,000,000,000。

### VIP 与聊天外观

| 指令 | 说明 |
| --- | --- |
| `/color <颜色>` | 设置聊天字体颜色；别名 `/prefix`；仅 VIP |
| `/vtitle <头衔>` | 设置头衔，1～5 个字；仅 VIP |
| `/vtitle on` / `/vtitle off` | 启用/关闭头衔；仅 VIP |
| `/vip <玩家> <天数>` | 授予 VIP；OP |
| `/vip remove <玩家>` | 移除 VIP；OP |

颜色支持 10 个预设：`#FFB3BA`、`#FFDFBA`、`#BAFFC9`、`#BAE1FF`、`#FF6B8A`、`#FFD166`、`#C792EA`、`#7FDBFF`、`#FF8E72`、`#FFFFFF`，也支持 `#RRGGBB`。VIP 聊天文字按设置颜色显示，启用头衔时聊天与 Tab 列表显示 `[头衔] 名字`；没有头衔时默认显示 `[VIP]`。

### 领地

| 指令 | 说明 |
| --- | --- |
| `/claim` | 在脚下创建 50×50 领地；已有有效领地时改为续期 30 天 |
| `/claim add <玩家>` | 添加同伙 |
| `/claim remove <玩家>` | 移除同伙 |
| `/claim home` | 回到自己的领地中心；别名 `/claim tp` |
| `/claim info` | 查看领地名字、编号、范围、到期时间、同伙和各项开关 |
| `/claim delete` | 删除自己的领地；别名 `/claim del` |
| `/claim name <名字>` | 设置领地名字，最多 16 个字符；别名 `/claim rename` |
| `/claim toggle <block,container,explosion,pvp,actionbar> [on,off]` | 开关方块保护、容器保护、爆炸保护、领地 PvP、进入领地 actionbar |

- 只能在 `|X| ≥ 10000` 或 `|Z| ≥ 10000` 的远郊圈地。
- 每位玩家同时只能有一个有效领地；领地之间不能重叠。
- 领地有效期 30 天，到期前再次 `/claim` 可续期。
- 领地和同伙可以破坏/放置方块；其他玩家不能；OP（权限 2+）可绕过。关闭方块保护后其他玩家可以破坏/放置，但容器保护仍独立生效。
- 其他玩家不能打开领地内的箱子、木桶、熔炉、漏斗、发射器、投掷器、潜影盒等容器；关闭容器保护后才可打开。
- 爆炸保护、PvP 开关、actionbar 开关均可在领地内独立切换；PvP 默认关闭。
- 领地主人、同伙和 OP 可以正常使用水桶、岩浆桶、鱼桶等所有桶以及打火石/火焰弹；只有其他玩家在方块保护开启时会被拦截，且主人自己在领地内放置的流体/火焰可以正常扩散，领地外流入领地的流体和火焰会被拦截。
- 每位玩家的领地最多创建 20 个箱子商店。

### 箱子商店

| 指令 | 说明 |
| --- | --- |
| `/shop create <每件价格>` | 看着自己领地内的箱子/木桶创建商店；别名 `/qs` |
| `/shop list` | 列出自己的商店编号、物品与价格 |
| `/shop remove <编号>` | 删除自己的商店；别名 `/shop delete` |
| `/shop renew <编号>` | 续期 30 天；别名 `/shop 续期` |
| `/shop activity [编号]` | 查看最近交易；别名 `/shop log` |

商店会在箱子上方生成牌子和悬浮物品；买家右键箱子即可购买 1 件。库存直接取箱子内物品，不会复制物品；金币从买家转给店主。店主不能购买自己的商店；箱子售罄时会提示“商店已售罄”。
- 商店有效期 30 天；过期后不能购买，牌子显示“已过期”，店主可续期或拆除。
- 每个领地最多 20 个商店；购买后店主在线会收到交易提示，`/shop activity` 可查看最近 20 条交易记录。
- 牌子使用 SNBT 文本组件（不再写 JSON 字符串），显示“箱子商店 / 物品 / 价格金币每件 / 库存或已过期”；仅在创建、购买、续期、删除时更新，不做每 tick 刷新。

### GWork

| 指令 | 说明 |
| --- | --- |
| `/gwork`、`/gwork status` | 查看本轮剩余时间、金币奖励和奖励列表 |
| `/gwork claim` | 领取本轮免费奖励（每个账号每轮一次） |
| `/gwork menu` | 打开 GWork 奖池菜单 |
| `/gwork 100` / `1000` / `5000` / `10000` | 花费对应金币抽奖一次 |

- 每轮 180 秒；没有已登录玩家时暂停计时，玩家回来后补回暂停时间并继续剩余轮次；免费奖励从当前在线人数满足条件的奖池中抽取，金币奖励 5～100。
- 四档奖池：青铜 100（1 人）、白银 1000（5 人）、黄金 5000（10 人）、钻石 10000（20 人）。
- 付费抽奖从对应奖池按权重抽取物品；奖池物品、抽奖播报与奖池列表都显示中文名。
- 抽奖、领取与菜单状态保存在 `gwork.json`，重启不会额外生成领取次数。

### 菜单

- `/menu` 或 `/helps` 打开主菜单；登录后自动发放“花式生存菜单”钟表。
- 手持钟表右键方块也可打开菜单。
- 菜单包含：主城、我的家、金币、箱子商店、GWork、RTP、`/back`、修改密码、VIP 颜色/头衔、普通玩家指令、会员指令、菜单钟表、在线玩家、飞行、领地、邀请/移除同伙、领地续期、领地信息等入口。
- 菜单使用独立图标；新增「分城区域」与「语言 / Language」入口，主菜单标题为“花式生存 · 主菜单”。

## 界面与主题

- 品牌名统一为「花式生存」；「甜蜜草莓」只用于风格描述。
- 草莓配色：`#FF6FA5` 主粉、`#FFE6EE` 浅粉、`#FFD166` 金、`#5FE1FF` 青、`#FF9F43` 橙、`#8CFF9E` 绿、`#FF3B5C` 红。
- 侧栏计分板只保留标题「花式生存」，不再显示条目。
- Tab 列表：玩家名后显示延迟 `ms` 与金币；顶部显示 TPS 与在线人数；底部显示服务器地址与 QQ 群。
- 加入/退出统一为 `[+] 名字` / `[-] 名字`，由插件取消原版英文行后重新广播。
- 登录/注册步骤全部走 actionbar：关键指令金色、说明文字青色，警告橙色、错误红色、成功绿色。
- GWork 抽奖播报与奖池列表使用中文物品名；189 个奖池物品已建立中文映射。
- 主城、Port City、旧主城与皇宫保护区会在 actionbar 显示「花式生存 · 保护区」。

## 五座城市与传送点

菜单中的「分城区域」会列出五座城市；点击城市后可以自行选择传送点。主城与港口是安全区，Cyber、Medieval Nether 与竞技场开放 PvP；港口与 Cyber / Nether 适合玩躲猫猫。

| 城市 | 模式 | 主要传送点 |
| --- | --- | --- |
| Aetheria 主城 | 安全主城 · 禁止 PvP | 主城广场 `1942,9,1852`、沙地广场 `1930,-25,1864`、红陶广场 `1930,-26,1840` |
| Port City 港口 | 躲猫猫乐园 · 安全区 | 港口中心 `684,73,2042`、码头 `700,65,2042`、草地 `652,64,2066` |
| Cyber Meteor 霓虹城 | PvP 都市 · 可躲猫猫 | 霓虹广场 `4075,41,1455`、中央大道 `4083,41,1455`、黑曜广场 `4075,41,1447` |
| Medieval Nether 暗黑城 | PvP 暗黑城 · 可躲猫猫 | 暗黑广场 `1869,-50,-1953`、祭坛 `1877,-50,-1953`、传送门 `1869,-50,-1945` |
| BEST 竞技场 | PvP 竞技场 | 竞技场中央 `3373,4,1243`、西看台 `3365,4,1243`、南入口 `3373,4,1235` |

地图来源：[Aetheria City](https://www.9minecraft.net/aetheria-city-map/)、[Medieval Port City](https://www.9minecraft.net/medieval-port-city-map/)、[Cyber Meteor City](https://www.9minecraft.net/cyber-meteor-city-map/)、[Medieval Nether Spawn Ery](https://www.9minecraft.net/medieval-nether-spawn-ery-map/)、[BEST Fighting Arena](https://www.9minecraft.net/best-fighting-arena-map/)。

## 主城与保护区

当前主城使用 Aetheria 城市地图，西侧加入 Medieval Port City 卫星城；出生点位于 Aetheria 地表。

| 区域 | 方块范围（X / Z） | Y 范围 | PvP | 说明 |
| --- | --- | --- | --- | --- |
| Aetheria 主城 | `1472..2975` / `1120..2575` | `-63..319` | 禁止 | 主城；出生点 `1942,9,1852` |
| Port City 港口 | `192..1263` / `1536..2319` | `-63..319` | 禁止 | 躲猫猫安全区 |
| Cyber Meteor 霓虹城 | `3584..4703` / `832..1951` | `-63..319` | 允许 | PvP 都市 |
| Medieval Nether 暗黑城 | `1312..2415` / `-2512..-1377` | `-63..319` | 允许 | PvP 暗黑城 |
| BEST 竞技场 | `3312..3423` / `1216..1327` | `-63..319` | 允许 | PvP 竞技场 |
| 旧主城 | `-355..245` / `-501..99` | `-63..319` | 禁止 | 原主城区域保留保护 |

- 所有保护区禁止非 OP 玩家破坏方块、放置方块、倒岩浆/水、引爆炸药、踩踏农田、修改告示牌；告示牌编辑、农田踩踏钩子已接入 `protection.rs`。
- 分城与主城一样拦截 TNT/爆炸物与凋灵爆炸；`living_destroy_block` 额外拦截凋灵、末影龙、劫掠兽等生物破坏方块，堵住绕过爆炸检查的路径。
- 安全区（Aetheria、Port City、旧主城）禁止玩家之间 PvP；Cyber、Medieval Nether、竞技场允许 PvP。
- 方块/流体/爆炸保护只作用于主世界（Overworld）；PvP 伤害与农田踩踏保护按保护区坐标判定。
- OP（权限等级 2+）可绕过保护。

地图来源见上表。来源页没有官方“获奖”标记，本项目按社区展示级地图选用。

## 日志与性能

- LAN 预进服统计（`[lan] before play last minute`）和无效 PROXY 头 WARN 默认不写入控制台和 `logs/latest.log`；需要网络排障时设置环境变量 `HORIZON_NET_DEBUG=1` 重新开启。
- `horizon-server report <秒>` 可生成 `.hzperf` 性能报告；当前实测 TPS 20.0、MSPT 约 5ms，插件 tick 阶段约 0.03ms/tick（1 名玩家），主耗时在 `level_overworld`。

## 聊天安全

- 登录/注册成功后 3 秒内不能发送普通聊天，防止把密码误发到聊天栏；期间只向本人显示警告。
- 普通聊天刷屏拦截：10 秒内超过 5 条消息，或 30 秒内超过 3 条不少于 80 字的长消息，后续消息不再广播，只向发送者本人回显。
- 普通聊天过滤：包含 `http://`、`https://`、`www.` 或常见域名后缀（如 `.com`、`.net`、`.cn`、`.xyz`、`.top`、`.gg`、`.me`、`.vip` 等）以及常见辱骂/广告词的文本会被拦截，只向发送者本人回显。
- 登录后 3 秒限制同时覆盖 `/msg`、`/say` 等聊天输出命令；刷屏与内容过滤目前只作用于普通聊天栏。

## 国际化与反作弊

- 登录/注册 actionbar 改为短句交替显示中文与 English（约 6 秒切换），关键指令用金色、说明文字用青色标记；只有验证码、登录密码、注册这三个关键步骤做双语，登录完成后不再发双语提示。
- 主菜单的「语言 / Language」入口可切换中文与 English；选择保存在 `accounts.json` 的账号语言字段中，下次登录沿用。
- 主菜单、分城列表、传送点列表与常用菜单反馈会跟随语言切换；命令错误和部分子菜单仍保留中文提示。
- 注册成功聊天提示分为中文、English 两行；登录成功只保留中文短句；验证码通过后立即收回地图并恢复原选中格，同时用 title/subtitle 显示 `/login` 或 `/reg` 指令引导；title 停留约 9 秒（fade 10/180/20 tick）。
- 验证码支持直接聊天输入 `1A`、`/c 1A`、`/captcha 1A`，也支持直接把验证码当命令输入 `/1A`；验证码生成排除 `/op`、`/tp`、`/me`、`/xp`、`/tm`、`/cp`、`/gm`、`/ip` 等两位命令；登录前 GWork 轮次、奖池等广播只发给已登录玩家，避免干扰验证码和密码输入。
- 验证码地图改为高噪声背景、随机色块、干扰线、低对比度假字符和亮色真字符，物品名改为通用“地图”，降低机器识别率。
- 反作弊重复触发时临时限制重连：第 1 次无冷却，第 2 次 1 分钟，第 3 次 2 分钟，之后每次 3 分钟（上限 3 分钟）。提示同时包含中文与 English，例如「服务器反作弊临时封禁：异常移动…… / Kicked by the server's anticheat: invalid movement...」。
- `ban_after` 的永久封禁默认仍为 0；本改动针对反作弊的重连冷却和踢出提示。

## 架构与端口

```text
Java 1.7.2～26.4 客户端
        │ 25565/TCP
        ▼
   ViaProxy 3.5.0（前端 MOTD/图标、Java 跨版本、PROXY protocol）
        │ 127.0.0.1:25566/TCP（HAProxy PROXY protocol）
        ▼
   Horizon 26.3 引擎 + horizon_server_bundle
        │
        └── world/horizon-mod-data/horizon_server_bundle/*.json
```

| 端口 | 用途 |
| --- | --- |
| `25565/TCP` | 对外 Java 入口（ViaProxy） |
| `127.0.0.1:25566` | Horizon 引擎内部入口，只供本机代理连接 |
| `8006/TCP` | HTTPS 控制面板（自签证书） |
| `19132/TCP` | 服务器 SSH 管理端口；不是基岩版游戏入口 |

当前公开部署没有启用 Geyser；基岩版/Floodgate 身份校验代码仍保留，需自行部署 Geyser 并配置共享密钥后才会生效。ViaProxy 与 Horizon 之间开启 `horizon-proxy-protocol=true`，真实 IP 由代理的 PROXY protocol 头传入。

## 数据文件

世界数据目录：`world/horizon-mod-data/horizon_server_bundle/`

| 文件 | 内容 |
| --- | --- |
| `accounts.json` | 账号、Argon2id 哈希、验证码 IP 记录、自动登录 IP、账号语言 |
| `homes.json` | 各玩家的家 |
| `claims.json` | 领地、同伙、到期时间 |
| `shops.json` | 箱子商店 |
| `economy.json` | 金币余额与初始金币 |
| `vip.json` | VIP 到期时间、聊天颜色、头衔 |
| `gwork.json` | GWork 轮次、奖池奖励、领取记录 |
| `scoreboard.json` | `/servername` 保存的服务器名称（可选） |

所有数据写入均由插件通过世界数据文件接口原子完成；重启后从世界数据恢复。

## 控制面板

- 地址：`https://mcbbb.top:8006`（自签 HTTPS 证书）。
- 首次登录强制修改初始管理员密码；管理员账号在部署时创建。
- 功能：文件浏览与编辑、上传/下载、重命名、备份、配置编辑、内存/CPU 限制、崩溃自动重启、多标签终端、自定义 HTTPS 证书上传。
- 自动备份当前配置为 `backups.every = "7d"`、`backups.keep = 2`，自动备份最多保留 2 个，另保留手工回滚备份；手动备份不会被自动清理。
- 面板只监听配置的端口；公网访问时请在防火墙中只放行需要的来源。

## 面板快捷指令

控制面板的 Console 页面新增快捷指令区：点击“取消注册、踢出、封禁、解封、设为 OP、取消 OP”按钮选择动作，再在下方表单填写玩家名（封禁可填原因）并执行；结果显示在表单下方，取消注册会直接回显 `[accounts]` 结果。

- `unregister <玩家>` 由原生模组在控制台钩子中处理，删除 `accounts.json` 中的账号及同 IP 自动登录记录；玩家命令 `/unregister` 同样可用（OP）。
- 控制台日志中玩家聊天与 `System chat:` 行使用亮金色加粗显示；命令输入回显使用亮青色，便于与普通日志区分。

## 构建与发布

插件源码位于 `horizon-native-mods/horizon_server_bundle/`，入口为 `src/lib.rs`，模块清单见 `horizon-mod.toml`。

本仓库的 GitHub Actions 工作流 `.github/workflows/build-server.yml` 会构建 Windows/Linux 服务端产物；Linux 产物包含 `horizon-client`（部署时重命名为 `horizon-engine`）、`horizon-server`、`horizon-panel`、`horizon-ctl` 等。

本地检查：

```sh
cargo check --release --no-default-features -p horizon-server-bundle
cargo test --release --locked -p horizon-server-bundle --lib --no-default-features
```

部署时：

1. 备份现有 `horizon-engine` 与世界；
2. 将 Linux 产物中的 `horizon-client` 放到服务端目录并命名为 `horizon-engine`；
3. 按目标机 glibc 设置解释器与 RPATH（例如便携 glibc 目录）；
4. 启动服务端并检查 `horizon-server status`、日志与地图区块。

## 归属与许可

上游项目：[Horizon](https://github.com/horizon-rust/horizon)，采用 LGPL-3.0-or-later；保留的 MIT 部分见 `LICENSES/MIT.txt`，第三方组件声明见 `THIRD_PARTY_NOTICES.md`。

本项目不包含 Mojang 的游戏 JAR、资源文件或经反编译的游戏代码；运行所需游戏文件由使用者从自己的 Minecraft Java Edition 副本准备。Minecraft 是 Mojang Studios/Microsoft 的商标，本项目与 Mojang 或 Microsoft 无关联。
