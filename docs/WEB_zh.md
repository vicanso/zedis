中文 | [English](./WEB.md) · [← 返回 README](../README_zh.md)

# Zedis Web 版：自托管指南

Zedis 也能在浏览器里运行：同一套代码编译成 WebAssembly，用 canvas 渲染。浏览器无法直接建立 TCP 连接，所以由一个很小的 HTTP 服务 —— `zedis-bridge` —— 同时提供页面，并代替浏览器与 Redis 通信。在 Redis 旁边部署一次，整个团队打开浏览器就能用，无需安装任何东西。Redis 的密码只保存在 bridge 上（加密存储），不会发送给浏览器。

<p align="center">
  <img src="images/architecture.svg" width="100%" alt="代码复用示意图（不是部署图）：Zedis 的界面和 Redis 连接层是编译进多个程序的同一份代码，都不是独立运行的服务。桌面应用是一个原生进程，两者都在其中，界面在进程内直接调用连接层。Web 版里，同一套界面以 WebAssembly 形式运行在浏览器标签页中，通过 HTTP API 访问 zedis-bridge；bridge 是另一个服务进程，用同一套连接层把这些请求转换成 Redis 命令。桌面应用和 bridge 各自以 RESP 连接单机、哨兵与集群部署的 Redis 和 Valkey。">
</p>

> **早期预览。** 镜像已发布 linux/amd64 与 linux/arm64 两个架构（约 26 MB）：正式发布对应 `:latest` 与版本号标签，`:nightly` 是跟随 `main` 的滚动构建。
>
> **在线演示：** <https://zedis.vicanso.dev/> —— 账号：`zedis` / 密码：`zedis123123`（公开演示环境，该账号为只读权限）。

## 快速试用

```bash
docker run -d --name zedis-web -p 7379:7379 \
  -v zedis-data:/data \
  vicanso/zedis-web:latest --listen 0.0.0.0:7379 --insecure-cookie
docker logs zedis-web 2>&1 | grep "setup token"
```

打开 <http://localhost:7379>。bridge 还没有管理员时，页面显示**创建管理员**：填入日志里的初始化令牌（setup token）、一个用户名和一个密码（至少 8 个字符），就以这个管理员身份登录了。其他人从标题栏菜单的**账号…**邀请（见[账号与共享](#账号与共享)）。

- **账号是注册出来的，不是配置出来的。** 第一个账号就是管理员，用一次性的初始化令牌创建：bridge 把它打印在日志里，并写入 `/data/setup-token`（仅属主可读，用过即删）；也可以用 `-e ZEDIS_BRIDGE_SETUP_TOKEN=…` 事先指定，方便安装脚本使用。其他人都通过邀请链接注册 —— 设置了 `--signup approval` 的话，也可以在登录页申请账号，等管理员审核。脚本用某个账号的 HTTP Basic 登录（`curl -u admin:… …/v1/servers`）。
- **`/data`** 保存服务器列表（其中的密码由同目录的 `master.key` 加密）、账号（密码以 Argon2id 哈希保存）和已保存的登录状态。请保留这个卷，否则每次重启都是空的，连管理员也没有。
- **`--insecure-cookie` 仅用于纯 http 的试用。** 登录 cookie 默认带 `Secure`，而浏览器会静默丢弃通过纯 http 收到的 `Secure` cookie —— 只有 `localhost` 例外（部分浏览器连 `localhost` 也不例外）。不加这个参数时，现象是登录成功、紧接着的请求返回 `401`。
- **Redis 跑在 Docker 宿主机上**时，容器内的 `127.0.0.1` 指的是容器自己。请使用 `host.docker.internal`（Linux 上需加 `--add-host=host.docker.internal:host-gateway`）或 `--network host`。

## 正式部署

纯 http 下，账号密码以及从 Redis 读到的所有数据都是明文传输。除试用外，请去掉 `--insecure-cookie`，端口只发布到回环地址，并在前面放一个 HTTPS 反向代理：

```bash
docker run -d --name zedis-web -p 127.0.0.1:7379:7379 \
  -v zedis-data:/data \
  vicanso/zedis-web:latest
```

```caddyfile
zedis.example.com {
    reverse_proxy 127.0.0.1:7379
}
```

把地址告诉别人之前，先创建好管理员：在那之前，谁拿到初始化令牌，谁就成为管理员。同一地址在一刻钟内失败 10 次后，bridge 会拒绝它的后续尝试（`429`）—— 按账号名分别计数，初始化令牌和邀请码也一样。经反向代理时所有请求都来自代理的地址，这时的计数就变成了所有人按账号名共用一份；如果 bridge 能从内网之外访问，仍请在代理层加上限流。

bridge 自己会压缩发出的内容：页面的文件在构建镜像时压缩一次（brotli 和 gzip），API 的应答在发送时压缩——浏览器支持 zstd 时用 zstd（Chrome 123、Firefox 126、macOS 26.3 上的 Safari 26.3），否则用 gzip，1 KB 以上才压缩。前面的反向代理不需要再开压缩；Caddy 的 `encode` 和 nginx 的 `gzip` 遇到已经编码过的应答会原样转发。

## 与其它应用共用域名

如果域名不是 Zedis 独占的，可以用 `ZEDIS_BRIDGE_BASE_PATH`（或 `--base-path`）给 bridge 指定一个专属路径。页面、静态资源和 API 会全部移到这个前缀之下，前缀之外的路径一律不响应；登录 cookie 的作用范围也限定在这个前缀内 —— 同域名下的其它应用不会收到它。

```bash
docker run -d --name zedis-web -p 127.0.0.1:7379:7379 \
  -e ZEDIS_BRIDGE_BASE_PATH=/zedis \
  -v zedis-data:/data \
  vicanso/zedis-web:latest
```

```caddyfile
tools.example.com {
    # 用 `handle` 而不是 `handle_path`：前缀要原样转发，不能剥掉。
    handle /zedis* {
        reverse_proxy 127.0.0.1:7379
    }
    # … 其它应用
}
```

访问 `https://tools.example.com/zedis/`。nginx 的等价写法是 `location /zedis { proxy_pass http://127.0.0.1:7379; }` —— `proxy_pass` 末尾不要加斜杠，否则前缀会被剥掉。健康检查地址也随之变为 `/zedis/v1/health`。

## 多个 bridge 共用一个数据库

默认情况下 bridge 把所有东西都存在数据目录里：只有一个进程，不需要额外的服务，备份就是复制一个目录。要运行多个 bridge（放在负载均衡后面，或者让某个 bridge 宕机时不会把所有人都踢下线），或者想要一个能检索的审计记录，就让所有 bridge 共用同一个 PostgreSQL 14+、MySQL 8.0.19+ 或 Redis/Valkey 数据库：

```bash
docker run -d --name zedis-web -p 127.0.0.1:7379:7379 \
  -v zedis-data:/data \
  -e ZEDIS_BRIDGE_STORE='postgres://zedis:…@db.internal:5432/zedis?sslmode=require' \
  vicanso/zedis-web:latest
```

`ZEDIS_BRIDGE_STORE`（或 `--store`）是一个 `postgres://…`、`mysql://…`、`redis://…`（`rediss://…`）或 `valkey://…`（`valkeys://…`）URL（从 `v0.15.0` 起支持；三种存储的 Docker 启动命令、数据库用户与权限、TLS、备份、升级与建表语句详见 [PostgreSQL、MySQL 与 Redis 存储指南](./SQL_STORE_zh.md)）。推荐用环境变量：URL 里带着密码，而命令行参数能被任何可以列出进程的人看到。日志里只会出现它的主机部分。使用 PostgreSQL 或 MySQL 时，bridge 启动时会建表，每次升级时把表结构更新到当前版本，期间持有数据库自己的锁，所以同时启动的多个 bridge 只会执行一次；比表结构旧的 bridge 会拒绝启动（不支持 MariaDB）。使用 Redis/Valkey 时，数据保存在 `zedis:…` 前缀下（可通过 `?prefix=zedis:prod` 自定义）：核心配置与自建资产（`zedis:meta`、`zedis:versions`、`zedis:servers`、`zedis:accounts`、`zedis:scripts`、`zedis:page_rows:{account}`、`zedis:key_notes:{server_id}`）永久有效（无 TTL），而登录会话、邀请、账号申请、初始化令牌、登录失败记录、回收站、指标历史和审计日志则在每次写入或续期时刷新滑动 TTL。

这时存进数据库的有：账号、邀请、账号申请和 MCP 令牌，登录状态，各 bridge 的在线客户端快照，服务器列表，回收站，指标历史，页面数据，初始化令牌，以及登录失败记录。在一个 bridge 上登录，在所有 bridge 上都算已登录；登录失败 10 次是所有 bridge 合计 10 次；在一个 bridge 上做的变更 —— 停用账号、删掉一条服务器规则、退出登录 —— **两秒内**传到其他 bridge。审计也默认开启并存在数据库里（见[审计日志](#审计日志)）。

需要安排好三件事：

- **所有 bridge 用同一个 `master.key`。** 服务器密码和回收站内容在写进数据库之前都用它加密。第一个打开空数据库的 bridge 会用自己的 key 封存一个校验值，key 不同的 bridge 会拒绝启动，而不是写入其他 bridge 解不开的密码。把同一个文件挂载进每个 bridge（`/data/master.key`），并且和数据库分开备份：只有其中一个毫无用处，两者也不该放在一起。
- **让每个浏览器固定落在同一个 bridge 上**，按 `zedis_bridge` 登录 cookie 做会话粘滞。登录本身不需要这一点，需要它的是那些不是数据的东西：终端会话，以及 Pub/Sub、Monitor、键空间通知面板，都是某个 bridge 里开着的 Redis 连接，它们的请求落到别的 bridge 会被拒绝；已解锁的写入窗口在那里也要重新解锁。一个 bridge 宕机，页面丢掉的是这些，而不是登录状态。MCP 调用限额按单个 bridge 分别统计。
- **健康检查。** 负载均衡的健康检查请指向 `/v1/ready`：这个 bridge 的数据库两秒内没有响应时它返回 `503`，流量就会转到其他 bridge，数据库恢复后再返回 `200`。`/v1/health` 只表示进程还活着 —— 适合做容器的存活探针，因为数据库不可用时重启 bridge 也无济于事。
- **时钟同步**（NTP），和任何多主机服务一样：登录过期、回收站清理、指标采样都按各个 bridge 自己的时钟。

MySQL 8 默认使用 `caching_sha2_password` 认证；请开启 TLS（`?ssl-mode=REQUIRED`）—— 不开时 bridge 会用 RSA 加密发送密码，但之后的所有内容都是明文传输。`zedis-bridge setup-token` 读取同一个 `ZEDIS_BRIDGE_STORE`，把新的令牌存进数据库。

**版本下限与滚动升级（`zedis-bridge migrate`）。** 共享存储支持 **PostgreSQL 14.0+**、**MySQL 8.0.19+**（不支持 MariaDB）、**Redis 6.2+** 与 **Valkey 8.0+**。升级多台 bridge 前，请先只读预检（`zedis-bridge migrate --dry-run`），分别备份数据库/快照与 `master.key`，通过一次性任务执行 `zedis-bridge migrate`，然后同步升级所有副本（新迁移写入后旧版本将拒绝启动），并用 `zedis-bridge migrate --check` 与 `/v1/ready` 验收。如需在迁移后回退，必须停止全部 bridge 并从迁移前备份恢复后重启旧版本 —— 详见[升级与回退步骤](./SQL_STORE_zh.md#升级)。

**迁移已有的 bridge。** 先停掉它，然后把它的数据目录一次性复制进空数据库 —— 账号、邀请和待处理的申请、登录状态（不用重新登录）、服务器列表、脚本、页面数据，回收站和指标历史保持原样，等待中的初始化令牌，加上 `--audit-file` 的话还有审计文件：

```bash
docker run --rm -v zedis-data:/data \
  -e ZEDIS_BRIDGE_STORE='postgres://…' \
  vicanso/zedis-web:latest import-local --audit-file /data/audit.log
```

它使用那个目录的 `master.key`，此后这个数据库上的每个 bridge 都要用它；如果数据库里已经有账号、服务器条目或脚本，会拒绝导入。迁移之后要回退，只能靠数据库自己的备份。

## 账号与共享

服务器条目属于添加它的账号，其他人看不到；勾选**共享**（Shared）后则对所有账号可见。能看到共享条目、且有写权限的账号都可以编辑或删除它。

账号由 bridge 保存（`/data` 下的 `bridge-accounts.json`，仅属主可读），在它的页面上创建，从不写进配置。每个账号是三种角色之一：

- **管理员** —— 完整权限账号能做的都能做，另外还管理账号页上的账号、邀请与账号申请。
- **完整权限** —— 在它看得到的条目上可读可写。
- **只读** —— 只能读（见下文）。

第一个账号是管理员，用初始化令牌创建（见[快速试用](#快速试用)）。之后的每个账号都来自一份**邀请**：管理员在账号页（标题栏菜单的**账号…**）选好角色、它能看到哪些共享服务器、链接有效几天（默认 7 天，最长 90 天），然后把生成的链接发出去。一个链接只能注册一个账号，用户名和密码由对方自己定，用完即失效；bridge 只保存邀请码的哈希，未使用的邀请可以在同一页上撤销。邀请码放在链接的 `#` 之后，浏览器不会把这一段放进请求，所以也不会出现在沿途代理的访问日志里。

**账号申请**是第二个入口，默认关闭，需要自己打开：`--signup approval`（`-e ZEDIS_BRIDGE_SIGNUP=approval`）。之后登录页会出现**申请账号**：填一个名字、一个密码，可以给管理员留一句说明。申请不能登录，也看不到任何东西：它在账号页的**账号申请**一栏里等着，管理员选好角色和能看到的共享服务器（不改的话就是只读、全部共享条目）后点**通过**，就用申请人设的密码创建账号；也可以**拒绝**。不管名字是否已被占用，申请人得到的回答都一样，所以这个表单不会透露哪些账号存在；申请的名字已有账号使用时，会标为*名字已被占用*，只能拒绝。申请和登录失败一样按地址计入一刻钟十次的限制，同时最多等待 100 个，七天无人处理就会被删除。每一步都记一行审计（`signup_requested`、`signup_approved`、`signup_rejected`），`--audit-webhook` 默认会推送 `signup_requested` —— 管理员就是这样得知有人在等。登录代理断言的名字不会变成申请：配置了 `--trusted-header` 时，这类账号仍然通过勾选了代理的邀请注册。

**演示账号**：很多人共用同一个账号登录时，在它的表单上勾选**锁定**（管理员账号不提供这个选项）。锁定后，它不能修改自己的密码和 MCP 令牌 —— 管理员仍然可以 —— bridge 也不为它保存收藏、最近打开的 key、搜索历史和偏好设置，所以一个访问者改的语言或收藏不会变成下一个人看到的：偏好设置留在各自的浏览器里，其余的只在页面打开期间有效。同时把它设为只读，并用服务器规则只开放演示用的条目。

在同一页的账号表里，管理员还可以修改账号的角色和服务器规则、停用或删除账号、在成员丢失验证器时点击**重置 MFA**，或者给忘了密码的人生成一个**重置链接…**——它只能设置一次新密码。每个人都可以在账号页修改自己的密码并配置 TOTP 双因素认证（**账号… → 双因素认证**，启用时一次性返回 8 个 `xxxx-xxxx` 恢复码）；TOTP 密钥会用 `master.key` 加密保存（并随 `zedis-bridge rotate-key` 一同轮换），被锁定的演示账号无法开启或关闭 MFA；已启用 MFA 的账号通过 HTTP Basic 调用接口时需附带 `X-Zedis-Totp` 请求头（`zdt_*` MCP 令牌不受影响）。最后一个管理员不能被降级、停用或删除。万一所有管理员都丢了，在宿主机上执行 `zedis-bridge setup-token`（`docker exec zedis-web /usr/local/bin/zedis-bridge setup-token`）：它会打印一个新的初始化令牌，页面重新提供*创建管理员*，可以新建账号，也可以用已有账号自己的密码把它设为管理员。这件事通过 HTTP 做不到 —— 能登录宿主机，就等于掌握了 bridge。

删除账号会结束它的登录和令牌，且无法撤销；改为勾选**已停用**则只是不让它登录，可以恢复。账号自己私有的东西 —— 私有的服务器条目和保存的脚本 —— 不会留在 bridge 上无人可见：确认框会把它们列出来，问清怎么处理。可以转交给另一个账号（默认是执行删除的管理员，也可以另选；只读或已停用的账号不行）、共享给所有账号，或者一并删除 —— 条目的回收站、指标历史和 key 备注也一起删除。共享从来不会是默认选项，因为私有条目里带着主人的 Redis 密码。每一项都记一行审计（`server_updated` 记录 owner 从谁改为谁、`server_deleted`、`script_saved`、`script_deleted`），`account_deleted` 则写明它们去了哪里。脚本通过 `DELETE /v1/admin/accounts/{name}` 删除时，在请求体里说明同样的选择 —— `{"private":{"action":"hand_to","account":"alice"}}`、`{"private":{"action":"share"}}` 或 `{"private":{"action":"delete"}}`；不带请求体时，它们归脚本登录所用的账号。在有这个功能之前删除的账号，可能已经留下了这样的东西；账号一节会在*已删除账号遗留的内容*下列出它们，每项都有**处理…**，三种选择相同（`orphans_settled`）。

服务器规则限定账号能看到哪些**共享**条目，一行一条——按名字匹配（`*`、`?` 是通配符）或用 `id:` 加条目 id 精确指定——规则末尾加 `:ro` 表示在这些条目上只读，其它条目上仍是账号原本的权限。多条规则对同一条目意见不一时，**可写优先**：宽的规则做限制，例外单独点名，`prod-*:ro` 加 `prod-eu` 就是 `prod-*` 的条目都只读、其中 `prod-eu` 可写。没有规则时，看到全部共享条目。账号自己添加的条目永远可见可写。条目名是所有者自己起的，能编辑条目的人改个名字，就能让它匹配上或不再匹配某条规则——在意这一点就用 `id:`。

**只读账号**可以查看它能看到的一切，但什么都改不了：不能写 Redis，也不能新增、编辑或删除服务器条目。拦截是 bridge 做的，不是页面 —— 任何不是读的请求都会收到 `403`，所以脚本直接请求 `/v1/exec` 和页面一样会被拒绝，带上确认参数也不会放行。判定用的是**读命令的白名单**，而不是"要避开的写命令"清单：`EVAL` 能执行任意脚本，`BITFIELD` 名字像读、实际会写，`GETDEL` 与 `GETEX` 名字是 get、实际是写，而模块命令根本不在 Redis 核心的命令表里 —— 因此不认识的一律拒绝；白名单万一漏了某个读命令，表现就是对应的面板提示不可用。

修改账号的密码、角色或服务器规则，或者停用它，都会让它已有的登录失效，所以把某个账号降为只读，对已经登录的浏览器同样立即生效。标题栏菜单的最后一项**退出登录**会立即结束当前这次登录 —— 是在 bridge 上作废，而不只是清掉这个浏览器的 cookie。不主动退出的话，登录在 30 天未使用后失效；登录时取消勾选 *Keep me signed in on this device* 则是 8 小时。重启 bridge 不会让任何人退出登录。

这是纵深防御，不能替代 Redis 自己的 ACL：Redis ACL 用户带上 `-@write` 后，限制由服务端在每条连接上执行，谁来连都一样；而这里的限制由 bridge 执行，浏览器能连到的也只有 bridge。两者一起用 —— ACL 是保证，账号角色是让按钮在请求发出之前就变灰的那一层。

### 从配置账号升级

有注册之前，账号是配置出来的：`ZEDIS_BRIDGE_USERS`（`alice@secret,bob:ro@hunter2`）或一份 `[[users]]` 表格式的 TOML 文件（`--users-file`、`ZEDIS_BRIDGE_USERS_FILE`）。仍然设置了其中之一的 bridge，在升级后第一次启动时会把这些账号导入一次（仅当账号存储为空时）：密码转为哈希，只读角色、`servers` 规则和 MCP token 一并带过来 —— 大家原来怎么登录，现在还怎么登录。它们都不会成为管理员，因为原来的配置从没做过这个决定，所以 bridge 同时会打印一个初始化令牌：打开页面，选*创建管理员*，填入令牌和某个已有账号自己的用户名与密码，这个账号就成为管理员。每导入一个账号，审计日志记一行 `account_imported`。此后这项设置会被忽略 —— 每次启动都会有一条警告提醒 —— 可以删掉了。

## 接入你自己的 SSO

公司里已经有单点登录的话，通行做法是在应用前面放一个认证反向代理——oauth2-proxy、Authelia、Pomerium、Cloudflare Access、Tailscale 都是这一类：代理负责登录，把登录者是谁写进一个请求头。可以让 bridge 信任这个请求头：

```bash
-e ZEDIS_BRIDGE_TRUSTED_HEADER=Remote-User          # --trusted-header
-e ZEDIS_BRIDGE_TRUSTED_PROXY=10.0.0.0/8,172.17.0.5  # --trusted-proxy：代理的地址
```

两个要么都配，要么都不配：任何人都能在请求里自己写一个 `Remote-User: alice`，所以只有**来自代理**的连接上这个头才算数——判断依据是 socket 对端地址，永远不看 `X-Forwarded-For`。头里的名字必须是 bridge 上的账号；不是账号的名字会被 `403` 拒绝（并记入审计日志），而不是当成新用户放进来。角色仍由 bridge 决定，因为代理只回答"你是谁"，不回答"你能做什么"。

这样的账号用勾选了**通过代理登录**的邀请来注册（配置了上面两项时才提供这个选项）。经代理打开邀请链接，注册的就是代理写进头里的那个名字 —— 原样照搬，代理发的是 `alice@example.com` 就是 `alice@example.com` —— 角色取自邀请，没有密码，所以这个账号无法绕过代理登录。用初始化令牌创建的管理员有密码；角色选管理员并勾选代理的邀请，可以再建一个经代理登录的管理员。

代理必须做到两件事：转发的每个请求都剥掉或覆盖这个头；并且是访问 bridge 的唯一入口——如果 bridge 还能被直连，地址检查就形同虚设。各家代理只有头名不同：Authelia 是 `Remote-User`，oauth2-proxy 是 `X-Auth-Request-User`（需开 `--set-xauthrequest`），Cloudflare Access 是 `Cf-Access-Authenticated-User-Email`，Tailscale 是 `Tailscale-User-Login`。不配这两项时，这个头根本不会被读取。

### 原生 OpenID Connect（OIDC）登录

如果不想再额外部署认证反向代理，bridge 也可以直接作为 OIDC 客户端：采用 **Authorization Code + PKCE（`S256`）** 流程，通过 `/.well-known/openid-configuration` 自动发现端点，使用 **JWKS 验签**（支持 `RS256`、`RS384`、`RS512`、`ES256`、`ES384`，遇到未知 `kid` 时按冷却间隔刷新 JWKS），严格校验 `iss`、`aud`、`azp`、`exp`、`nbf` 与恒定时间 `nonce`，并支持**按需自动建号（JIT）**与**组到角色映射**：

```bash
-e ZEDIS_BRIDGE_OIDC_ISSUER=https://idp.example.com/realms/prod
-e ZEDIS_BRIDGE_OIDC_CLIENT_ID=zedis-web
-e ZEDIS_BRIDGE_OIDC_CLIENT_SECRET=…           # 公开 PKCE 客户端可不设
-e ZEDIS_BRIDGE_OIDC_REDIRECT_URL=https://zedis.example.com/v1/auth/oidc/callback
-e ZEDIS_BRIDGE_OIDC_LABEL="企业 SSO"
-e ZEDIS_BRIDGE_OIDC_JIT=true
-e ZEDIS_BRIDGE_OIDC_DEFAULT_ROLE=read_only
-e ZEDIS_BRIDGE_OIDC_ROLE_MAP="admins=admin,devs=full,viewers=read_only"
```

启用后，`GET /v1/setup` 会返回 `oidc_label`，登录页随之显示 **使用 &lt;label&gt; 登录** 按钮（走相对路径 `./v1/auth/oidc/start` → `./v1/auth/oidc/callback`，兼容 `--base-path`）；流程会将一次性 `state` 与 `nonce` 绑定在有效期 5 分钟（上限 1,000 个挂起请求）的 `HttpOnly; SameSite=Lax` 状态 Cookie 上，回调验签通过后再签发常规 `HttpOnly; SameSite=Strict` 登录 Cookie。当用户属于多个已映射的组时取最高权限（`admin` > `full` > `read_only`），并在后续登录时同步更新已有账号的角色；未命中映射的新账号使用 `--oidc-default-role`，而未开启 `--oidc-jit` 时未知身份会被拒绝（`403`，记为 `no_account`）。

## 生产环境的写入锁

打了 **Prod** 标签的条目，桌面和浏览器里写入都默认锁定（任何条目都可以在“安全”标签页的“写入”里选：跟随标签 / 允许 / 锁定 / 只读）。点状态栏的锁并输入服务器名，写入会解锁 **15 分钟**——按钮上显示剩余时间，到点自动重新锁上。浏览器里这 15 分钟由 bridge 按账号分别计时（`POST` / `DELETE /v1/servers/{id}/unlock`，审计记为 `unlocked` / `locked`），解锁时段之外的写入和破坏性命令一样收到 `428`，脚本和页面一视同仁。从浏览器发往这类条目的 Lua 脚本或函数调用（`EVAL` / `EVALSHA` / `FCALL`，`_RO` 形式除外）每次都要确认，解锁期间也一样，Prod 上还要输入服务器名——因为从命令本身看不出脚本会写什么。升级后，已有的 Prod 条目也会默认锁定；不想要就把它的“写入”改为“允许”。

## 审计日志

`--audit-log /data/audit.log`（`ZEDIS_BRIDGE_AUDIT_LOG`）会为每个事件追加一行 JSON：每次登录、登录失败与退出登录，只读账号被拒绝的每次请求，账号的每一次变动 —— 用初始化令牌创建管理员、邀请的创建与撤销、账号申请的提交、通过与拒绝、账号的注册、修改（角色、服务器规则、是否停用、是否锁定，改前改后）、删除（以及它私有的东西去了哪里）与导入、已删除账号遗留内容的处理、密码的修改与重置、MCP token 的签发与吊销，从不记密码、邀请码或 token 本身 —— Lua 脚本的保存与删除，服务器条目的新增、编辑（改了哪些设置、改前改后的值；改了哪些密码之类的敏感字段，只记字段名不记值；私有条目被改为共享）和删除、每条管理服务器的命令 —— `CONFIG SET`、`ACL SETUSER`、`REPLICAOF`、`MODULE LOAD`、`CLIENT KILL`、`FLUSHDB` 之类 —— 每条需要人确认才放行的命令（所以开了“写入确认”的条目，在终端里输入的每一次写都会留痕），以及每个从回收站移出的 key（恢复或丢弃；恢复时的 `RESTORE` 另有一行写命令记录）。`--audit-writes`（`ZEDIS_BRIDGE_AUDIT_WRITES=1`）再加上普通的数据写命令，以及随之放进回收站的每个被删除的 key；读命令永远不记。参数里的密码会被抹掉，过长的值会截断，同一批里的同名命令合并成一行并记数量，文件创建时的权限是仅属主可访问。

```json
{"ts":"2026-09-25T08:12:03.417Z","account":"alice","peer":"10.0.0.7:51234","event":"command","server":{"id":"0199…","name":"prod"},"db":0,"command":"CONFIG","args":["SET","maxmemory","2gb"],"outcome":"confirmed","kind":"config_set","confirm":"type_name"}
```

这只是 bridge 这一扇门的日志：`redis-cli` 和应用程序直连 Redis 的操作不在里面；它回答不了"谁改了这个 key"，能回答的是"有没有人手动改过"。bridge 只追加、从不重新打开文件，轮转请用 `copytruncate`。

**防篡改哈希链与 `verify-audit`。** 每条持久化的审计 JSON 行都会附加单调递增的 `"seq"`（`1, 2, 3…`）、`"prev_hash"`（创世行前驱为 64 个 `"0"`）与 `"hash"`（对 `"{seq}:{prev_hash}:{canonical_json_without_chain_fields}"` 做排序键规范化后计算的 SHA-256 摘要）。进程重启时，bridge 会自动读取 `--audit-log` 文件末尾或数据库最新一条记录续接序号与哈希；可随时以流式方式校验完整链路（无需将大文件整份读入内存）：

```bash
zedis-bridge verify-audit --file /data/audit.log
# 或校验共享 PostgreSQL / MySQL / Redis 存储中的审计表：
zedis-bridge verify-audit --store "$ZEDIS_BRIDGE_STORE"
```

`verify-audit` 允许文件或表开头存在早期的无链历史日志（单独统计 `legacy`），之后严格校验每条记录的连续性，任何篡改字段、删除、插入、换序、剥离链字段或截断链头的行为都会以非零状态码报错退出，并指出具体行号与 `seq`。

使用[数据库](#多个-bridge-共用一个数据库)时，审计**默认开启**并存在数据库里 —— 所有 bridge 的记录在同一张表 —— 保留 365 天（`--audit-retention-days`、`ZEDIS_BRIDGE_AUDIT_RETENTION_DAYS`；`0` 表示永久保留）。`--audit-log /路径` 改为写文件（每个 bridge 各写一份），`--audit-log off` 关闭审计，`--audit-writes` 照旧追加普通数据写入。写不进去的记录会作为错误写进 bridge 自己的日志，相关的请求照常放行。

**查看审计。** 管理员在账号页（**账号…** → *审计*）查看：最新的在前，可按账号和事件筛选，分页加载，选中一行显示完整内容。脚本可以调用 `GET /v1/admin/audit`，参数可选 `account`、`event`、`server`（服务器条目的 id）、`since_ms` / `until_ms`（unix 毫秒）和 `limit`，用上一页返回的 `next` 作为 `before` 继续翻页。写文件时，每一页最多从上一页停下的位置往前读 16 MB，并会注明（`"stopped_early": true`）；存在数据库里时是全量查询。

### 推送到群聊或 SIEM

`--audit-webhook <url>`（`ZEDIS_BRIDGE_AUDIT_WEBHOOK`）把需要人留意的审计行实时推送到群聊或 SIEM，开不开 `--audit-log` 都可以。填机器人的 webhook 地址，消息格式按域名自动识别——飞书 / Lark（`open.feishu.cn`、`open.larksuite.com`）、钉钉（`oapi.dingtalk.com`）、企业微信（`qyapi.weixin.qq.com`）、Slack（`hooks.slack.com`）；其它地址收到的是审计行本身的 JSON，`{"source":"zedis-bridge","events":[…]}`，方便接自己的程序。经过中转、从域名看不出来，或者要对接 SIEM 接收端时，用 `--audit-webhook-format json|feishu|dingtalk|wecom|slack|splunk|otlp`（`ZEDIS_BRIDGE_AUDIT_WEBHOOK_FORMAT`）指定：

- `splunk` —— Splunk HTTP Event Collector（HEC）换行分隔 JSON 事件（包含 `time`、`sourcetype: "zedis:audit"`、`source: "zedis-bridge"`、`event`）。设置 `ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET`（或 `--audit-webhook-secret`）时自动携带 `Authorization: Splunk <token>`。
- `otlp` —— OpenTelemetry Logs OTLP/HTTP JSON 格式（`resourceLogs` → `scopeLogs` → `logRecords`，含 `timeUnixNano`、`severityNumber`/`severityText`、`body` 与 `audit.*` 属性）。设置 `ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET` 时自动携带 `Authorization: Bearer <token>`。

飞书或钉钉机器人开了签名校验的，也把密钥放进 `ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET`（普通 `json`、`slack`、`wecom` 仍会拒绝密钥）。

`--audit-syslog <udp://host:port|tcp://host:port>`（`ZEDIS_BRIDGE_AUDIT_SYSLOG`）还可通过非阻塞有界队列，将所有已记录的审计事件实时发送为 RFC 5424 Syslog 报文（`<134>1 <ts> <hostname> zedis-bridge <pid> <event> - <json>`），支持 UDP 与换行分隔且自动重连的 TCP（队列溢出或发送失败会计入 `zedis_bridge_audit_dropped_total`）。

```bash
docker run -d --name zedis-web -p 127.0.0.1:7379:7379 \
  -e ZEDIS_BRIDGE_AUDIT_LOG=/data/audit.log \
  -e ZEDIS_BRIDGE_AUDIT_WEBHOOK="https://open.feishu.cn/open-apis/bot/v2/hook/…" \
  -e ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET="…" \
  -v zedis-data:/data \
  vicanso/zedis-web:latest
```

群里每条审计行是一句话：

```text
[zedis-bridge audit, times in UTC]
08:12:03 alice ran, confirmed, CONFIG SET maxmemory 2gb on prod db0 from 10.0.0.7
08:13:00 mallory failed to sign in from 203.0.113.9
```

推送的是审计日志所记内容的一个子集。默认推送除登录、退出登录和 MCP 工具调用之外的所有事件——这三种整天都在发生；`--audit-webhook-events`（`ZEDIS_BRIDGE_AUDIT_WEBHOOK_EVENTS`）可以改成一个列表——`login`、`login_failed`、`no_account`、`logout`、`refused`、`command`、`server_added`、`server_updated`、`server_deleted`、`unlocked`、`locked`、`trash_put`、`trash_removed`、`setup_completed`、`invite_created`、`invite_revoked`、`account_registered`、`account_updated`、`account_deleted`、`orphans_settled`、`password_changed`、`mfa_enabled`、`mfa_disabled`、`mfa_reset`、`token_issued`、`token_revoked`、`account_imported`、`script_saved`、`script_deleted`、`tool`——或 `all`。命令里只推送管理服务器的命令，以及需要人确认或被拒绝的命令：普通的数据写永远不推，开了 `--audit-writes` 也一样，否则忙一个上午群就被刷屏了；被删除的 key 放进回收站也不推，道理相同。

推送从不拖慢请求：审计行先进队列，第一行到达 3 秒后发出，一条消息最多 20 行，这样也不会超过机器人的频率限制（企业微信每分钟 20 条）。发送失败会在 5 秒后重试一次，仍失败就在进程日志里记一条警告；机器人返回错误码（签名不对、机器人已停用）也算失败。URL 里带着机器人的密钥，所以进程日志只记它的域名——启动时的 `audit webhook on` 一行列出域名、格式、推送的事件以及是否签名。URL、格式或事件名写错时，bridge 在启动时就会报错退出；给不签名的机器人（企业微信、Slack、JSON）配了密钥也一样，免得你以为消息是签过名的。

## 在线客户端

bridge 会统计谁在使用它。一个客户端从第一次请求起算在线，连续 5 分钟没有请求就算下线：每次浏览器登录算一个（同一浏览器的多个标签页共用登录 cookie，只算一个），用 HTTP Basic 认证的脚本按"账号 + 地址"各算一个，MCP token 按名字各算一个，经可信代理登录的按账号各算一个。打开了连接的页面每 10 秒发一次心跳（后台标签页 60 秒），只要开着就一直在线；停在首页、没打开任何连接的页面不发请求，5 分钟后算下线。退出登录会立即下线。

进程日志会在客户端上线和下线时各记一行，并带上当前在线数：

```text
INFO zedis_bridge::api: client online account="alice" kind="browser" online=3
INFO zedis_bridge: client offline account="ops" kind="basic" online=2
```

`GET /v1/clients` 返回当前在线的客户端，最近有请求的排在前面，并列出每个客户端在同样这 5 分钟内用过的服务器——页面打开的、终端的、订阅的、工具调用的——最近用的在前。结果里有其他账号的名字、来源地址和在用的服务器，所以和账号列表一样只有管理员能看，其他账号会被拒绝（`403`；开了审计日志时会记一行）；服务器只列出提问者自己能看到的，别人的私有条目不会因为有人在用而被暴露出来：

```console
$ curl -s -u alice:secret https://zedis.example.com/v1/clients
{"process":"4c1f…","online":2,"window_secs":300,"clients":[
  {"account":"alice","kind":"browser","peer":"10.0.0.7","last_seen":"2026-10-17T04:21:57.000Z","seen_at":1792210917,"idle_secs":4,
   "servers":[{"id":"3f2a…","name":"prod"}]},
  {"account":"ai","kind":"token","token":"claude-laptop","peer":"10.0.0.9","last_seen":"2026-10-17T04:20:41.000Z","seen_at":1792210841,"idle_secs":80,
   "servers":[]}]}
```

页面里同样的列表在 **账号… → 在线**，只有管理员能看到：谁、从哪里、在用哪些服务器、最后活动时间——管理员要重启或清空一台共享服务器之前，可以先看看还有谁在用它。

`peer` 是 TCP 连接的对端，经反向代理时是代理的地址；代理写了 `X-Forwarded-For` 时会多一个 `forwarded_for`。在线数保存在内存里：bridge 重启后，每个客户端在下一次请求时重新计入。[多个 bridge](#多个-bridge-共用一个数据库) 时每个 bridge 每两秒把自己的在线客户端同步到共享存储并合并其他 bridge 的快照，因此 `GET /v1/clients` 会列出所有 bridge 上的全部在线客户端（`process` 表明是哪个 bridge 回答的）。

## 运行指标（Prometheus）

`GET /v1/metrics` 以 Prometheus 文本暴露格式（`0.0.4`，`Content-Type: text/plain; version=0.0.4; charset=utf-8`）导出运行指标；配置了 `--base-path` 时会随前缀一并挂载（例如 `/zedis/v1/metrics`）。

默认情况下，抓取指标需要**管理员**账号（Cookie 或 HTTP Basic）。如需对接 Prometheus 或 OpenTelemetry 采集器，可配置专用抓取令牌（通过 SHA-256 常量时间比对校验，绝不会写入日志），或在受控内网中公开该端点：

- `--metrics-token <token>`（`ZEDIS_BRIDGE_METRICS_TOKEN`）：允许在 `GET /v1/metrics` 使用 `Authorization: Bearer <token>` 抓取（推荐用环境变量，避免令牌暴露在进程列表中）。
- `--metrics-public`（`ZEDIS_BRIDGE_METRICS_PUBLIC=1` / `true`）：允许免认证访问 `GET /v1/metrics`（请配合回环绑定或内网访问控制使用）。

```yaml
scrape_configs:
  - job_name: zedis-bridge
    metrics_path: /v1/metrics
    authorization:
      credentials_file: /etc/prometheus/zedis-metrics-token
    static_configs:
      - targets: ["127.0.0.1:7379"]
```

导出的指标如下：

- `zedis_bridge_info{version,store}`（`gauge`）：恒为 `1`，标注 bridge 版本号与当前存储后端（`local`、`postgres`、`mysql`、`redis`、`valkey`）。
- `zedis_bridge_uptime_seconds`（`gauge`）：bridge 进程启动以来的运行秒数。
- `zedis_bridge_http_requests_total{method,route,status}`（`counter`）：HTTP 请求总数，按规范化的请求方法、Axum `MatchedPath` 路由模板（未匹配与静态兜底路径折叠为 `"unmatched"`）及状态码统计。
- `zedis_bridge_http_request_duration_seconds`（`histogram`）：按 `{method,route}` 统计的 HTTP 请求耗时直方图（`_bucket`、`_sum`、`_count`）。
- `zedis_bridge_auth_attempts_total{outcome}`（`counter`）：认证尝试次数，按结果分类（`ok`、`failed`、`throttled`、`no_account`、`external_ok`、`external_rejected`、`external_error`）。
- `zedis_bridge_redis_commands_total{outcome}`（`counter`）：Redis 命令执行与策略拦截次数（`ok`、`error`、`confirm_required`、`denied`）。
- `zedis_bridge_mcp_calls_total{tool,outcome}`（`counter`）：MCP `tools/call` 调用次数，按已注册工具名（未识别工具名折叠为 `"unknown"`）及结果（`ok`、`error`、`rate_limited`）统计。
- `zedis_bridge_active_sessions`（`gauge`）：抓取时当前打开的独占终端会话数。
- `zedis_bridge_active_watches`（`gauge`）：抓取时当前打开的 Pub/Sub、键空间通知及 `MONITOR` 订阅数。
- `zedis_bridge_online_clients`（`gauge`）：抓取时最近 5 分钟活跃窗口内的去重在线客户端数。
- `zedis_bridge_audit_events_total`（`counter`）：累计记录的审计事件数。
- `zedis_bridge_audit_dropped_total`（`counter`）：因序列化失败、文件写入失败、存储有界队列满或 Webhook 投递失败而丢弃的审计事件数。

## 让 AI 助手只读访问（MCP）

`POST /v1/mcp` 是一个 [Model Context Protocol](https://modelcontextprotocol.io) 服务端，Claude Code、Cursor 或任何 MCP 客户端都可以经由 bridge 读取你的 Redis —— 只能读。助手登录的账号**必须是只读的** —— 用这个账号的 token（见下文），或像脚本一样用 HTTP Basic；完整权限的账号在这里无论请求什么都会被拒绝。工具是按模型而不是按终端的习惯设计的：`list_servers`、`scan_keys`（分页，集群的每个 master 都会扫到）、`inspect_key`（类型、TTL、内存、编码、长度和一小段预览）、`server_info` 与 `slowlog`（按 master 解析好）；四个做汇总而不是罗列的工具——`slowlog_summary`（慢日志按命令汇总，最重的在前，并列出最慢的几条）、`hotkeys`（读取已在运行的 `HOTKEYS` 采集报告，Redis 8.6+；启动采集会改变服务器状态，所以留给人来做）、`memory_summary`（最多抽 5000 个 key，用 `MEMORY USAGE` 测量后按前缀汇总，并列出最大的 key）和 `troubleshooting_report`（一次性拉取概览、各节点 `INFO`、`MEMORY DOCTOR`、`LATENCY DOCTOR`、`LATENCY LATEST`、脱敏慢日志与关键配置的结构化排查快照）；以及兜底的 `read_command`，跑任意其它只读命令。工具发出的每条命令都要过页面用的那份只读白名单，此外还会拒绝会改动共享连接状态的命令（`SELECT`、`AUTH`、`CLIENT SETNAME`、`SUBSCRIBE` 等）；写入、`_RO` 形式以外的脚本、管理命令以及会返回凭据的读（读密码的 `CONFIG GET`、`ACL LIST`）都会被拒绝，并附上模型读得懂的原因。大值会截断到能放进模型上下文的大小，每个账号每分钟最多 120 次调用，而且**每次调用都是审计日志里的一行** —— 读也记，因为调用者是替人做事的程序。

给助手一个 **token**，而不是账号的密码。为它邀请一个只读账号，以这个账号登录后打开**账号…**：在 *MCP 令牌*下，用机器或客户端给 token 起个名字（`claude-laptop`），需要的话填上到期日，然后签发。管理员也可以在账号表里给任意只读账号签发（*签发令牌…*），这样签发的 token 默认 90 天后到期，可以另选日期，或清空日期表示永不过期。已经过去的日期不能选。token 只显示一次；bridge 只保存它的 SHA-256。

客户端把它放在请求头里：

```sh
claude mcp add --transport http zedis https://bridge.example.com/v1/mcp \
  --header "Authorization: Bearer ${ZEDIS_MCP_TOKEN}"
```

token 只能在 `/v1/mcp` 登录，别处都不行 —— 页面不行，API 也不行 —— 所以 MCP 客户端明文存在配置文件里的，不是一个能打开页面的密码。要停掉某一台机器，在同一页上吊销它的 token 即可，下一次调用就会被拒绝；到期日从那一天的第一秒（UTC）起拒绝它；每次调用的审计日志都会写明是哪个 token（`"auth":"token","token":"claude-laptop"`）。token 只属于只读账号：完整权限的账号签发不了，持有 token 的只读账号在 token 全部吊销之前也不能改成别的角色。为了兼容在有 token 之前配置的客户端，`/v1/mcp` 仍然接受 HTTP Basic：

```sh
claude mcp add --transport http zedis https://bridge.example.com/v1/mcp \
  --header "Authorization: Basic $(printf 'ai:secret' | base64)"
```

助手和页面走的是同一个入口，而不是另开一条通道：账号的服务器规则决定助手看得见哪些条目，审计日志记录它读了什么，数据不经过任何第三方。

## 流式面板

实时监控（MONITOR）、Pub/Sub、键空间通知需要一条由服务器主动推送的连接，网页拿不住这种连接。bridge 替页面拿着它（`/v1/watch`），页面用一个最长等待 20 秒的请求去取到达的内容——所以 bridge 前面的反向代理要允许请求空闲超过 20 秒（nginx 默认的 60 秒没问题）。每个打开的面板会占着一个这样的请求；纯 HTTP/1.1 下浏览器对同一主机最多 6 个并发连接，这也是建议用 HTTPS（HTTP/2）部署 bridge 的又一个理由。

- **Pub/Sub 和键空间通知**只是旁观：只读账号也能用，在它能看到的任何条目上都可以。
- **MONITOR** 能看到所有客户端的命令（包括值），运行期间还会拖慢服务器。只限完整账号；在写入锁定的条目上（Prod 默认锁定）会先问写锁的确认问题——Prod 上要输入服务器名——但不会因此打开写入窗口；每次开启都记一行审计日志（也会推送到审计 Webhook）；bridge 会在 10 分钟后自动停止它。
- 关闭面板或关掉标签页都会释放连接：页面来得及通知时立刻释放，否则一两分钟内由 bridge 回收。
- 键空间通知面板的“启用”按钮会发 `CONFIG SET`，bridge 对它每次都要确认，所以页面会先问你。

## 回收站与指标历史

这两项都由 bridge 保存在它的数据目录里（镜像中是 `/data`），因为网页刷新后什么都留不住：

- `bridge-trash/`——回收站：被删除的 key 的值保留 24 小时（值不超过 1 MB；每台服务器最多 1000 个 key / 128 MB，超出时淘汰最旧的），和服务器密码一样用 bridge 的 `master.key` 加密保存。回收站属于服务器：能看到这个条目的人都能看到从中删了什么、是谁删的，恢复需要对它有写权限。可在每个浏览器的“设置 → 键行为”里关闭。
- `bridge-metrics/`——每台服务器每分钟一个指标样本，保留一周，由当时打开着这台服务器的页面上报。和桌面版一样，历史只覆盖有人打开着它的时段；bridge 自己从不去轮询服务器。

删除服务器条目时两者一并删除。这些文件和 bridge 的其他文件一样，只有属主可访问。

## 保存在 bridge 上的数据

桌面版存在本地数据库里的东西，bridge 替页面保存：在应用启动前载入，有改动就随时保存 —— 存在下面列出的文件里，bridge 配了[数据库](#多个-bridge-共用一个数据库)时则存在数据库里。

- **每个账号自己的（`/v1/page-data`）**——收藏、最近打开的 key、搜索历史、可跨设备同步的 `UserPreferences`（偏好设置：外观、字体、日期时间、键行为等，保存在 `"preferences"` 表中）、proto 查看规则（`"protos"`）、按服务器配置的告警规则（`"alert_rules"`），以及持久化的 key 模式 `View as` 绑定规则（`"view_as_rules"`），存放在 `bridge-page-data/accounts/`。它们跟着账号走，换哪个浏览器都一样，别人看不到；只读账号也有自己的一份（被锁定的演示账号除外：`rows_kept` 为 `false`，偏好设置只留在各自浏览器里）。删除账号时一并删除。
- **key 的标签和备注**（`bridge-page-data/key-notes/`）——属于服务器：能看到这台服务器的人都能看到，每条都记着是谁、在什么时候留下的。按 key 逐条保存，所以两个人给两个 key 打标签不会互相覆盖。在这台服务器上不能写的账号——只读账号，或规则在这里写了 `:ro` 的账号——只能看，不能加。删除服务器条目时一并删除。
- **保存的 Lua 脚本**（`bridge-scripts.json`）——默认归保存它的人；在脚本库里勾选*共享*后对所有账号可见。和共享的服务器条目一样，有写权限的账号都能修改或删除共享脚本；只读账号可以运行脚本，但改不了。每次保存、删除都记一行审计（`script_saved`、`script_deleted`），因为共享脚本会被别人运行，也包括在生产环境上。脚本的运行次数只留在当前页面。

保存在浏览器本地而非 bridge 上（`localStorage`）的：按设备/浏览器保存的**多标签页 `WorkspaceSession`**（最多 8 个工作区标签页、当前选中的服务器/数据库、路由、面板与侧边栏宽度及折叠的服务器分组 —— 按账号分开存放，在首次 `GET /v1/servers` 列表返回后分两阶段校验并恢复，避免一台设备上打开的标签页和布局覆盖另一台设备），以及**终端的命令历史**（按账号分开，每台服务器保留最近 100 条），凭据会被抹掉——`AUTH`、`CONFIG SET requirepass` 之类按 ↑ 调出来是 `***`——所以刷新页面还在，不会同步到其他浏览器。其他账号的改动 —— 标签、备注、保存的脚本，以及本账号在别的浏览器里改的 `/v1/page-data` 列表 —— 一分钟内就会出现在打开着的页面上；打开一台服务器或脚本库、或者回到这个标签页时会立刻去取。没人看着的标签页不会去问，内容没变时 bridge 只回一个 `304`。它不会盖掉本页正在发往 bridge 的改动，也不会改写正打开着的脚本表单 —— 表单里输入的内容保持不变，以最后一次保存为准。

## Web 版不包含的功能

所有“一问一答”式的功能都可用——键树、各类型的值编辑器（含持久化的 key 模式 `View as` 绑定规则）、终端、指标（含 1 小时 / 24 小时 / 7 天历史）、慢日志、配置、客户端、内存分析、拓扑（集群节点、槽位、负载与重分片、Sentinel 管理，以及单机主从复制）、按值搜索、多数据库键搜索（⌘⇧F）、跨服务器对比（这里是对话框，含“复制到目标”）、服务器间 key 复制、排查报告、proto 查看规则（菜单里的 *Protobuf*：粘贴定义或选择 `.proto` 文件，在页面里编译，可以导入 `google/protobuf` 标准类型，没有包含目录）、回收站、Lua 脚本库——流式面板也可用：实时监控（MONITOR）、Pub/Sub、键空间通知（见下文“流式面板”）。所有导出都以下载方式保存——各面板的 CSV 和 JSON、值、终端输出、连接导出、排查报告，以及连同值一起导出 key（工具菜单里的*导出 Key…*，或在键树里对一个 key、一个文件夹或多选的 key 操作：二进制 `.zedis-dump`、JSON、CSV 或 `.redis` 命令脚本，与桌面版写出的文件格式相同，在标签页内存中生成，最多 64 MB，也可以直接复制到其他服务器）；导入值、导入 key（工具菜单 / 状态栏 / ⌘K 中的*Import keys…* / *导入 Key…*：最大 64 MB 的二进制 `.zedis-dump`、JSON 或 CSV 导出文件，支持冲突预览及跳过/覆盖/中止模式，只读模式下禁用）、把连接导出文件载入导入框、离线分析 RDB 备份（最大 256 MB，会整个读进标签页）时，通过浏览器选择文件。从页面写入的值最多约 1.5 MB，这是 bridge 单个请求的上限（2 MB 的 JSON，值以 base64 放在里面）：更大的字符串或 JSON 值在网页版里以只读方式打开并说明原因，从文件导入值或单条 `RESTORE` 也以同样大小为上限。*诊断连接*（连接表单的“诊断”按钮、连接的右键菜单，或连不上服务器时显示的面板）由 bridge 执行——从 bridge 所在的位置依次检查 DNS、TCP、SSH、TLS、AUTH 和 PING，因为在网页版里替页面连接服务器的正是 bridge（`POST /v1/servers/{id}/diagnose` 与 `POST /v1/servers/diagnose`）；Sentinel 管理同样经由 bridge（`/v1/servers/{id}/sentinel/…`）直连哨兵节点执行，只读查询对只读账号开放，变更操作受写权限、Prod 写入锁与脱敏审计日志约束。浏览器中不可用的有：出站告警 Webhook（浏览器标签页没有独立的出站 HTTP 客户端；在浏览器里修改告警规则时会保留桌面端已配置的 Webhook 地址）、脚本查看器 / 自定义解码器（出于安全原因仅限桌面端：在 bridge 宿主机上运行账号提供的 shell 命令会形成远程命令执行攻击面），以及被浏览器自己占用的快捷键（⌘N / ⌘T / ⌘W / ⌘Q）。凡是需要路径或第二个窗口的也不可用：关于窗口，以及安装版自己的维护功能：更新、日志目录、诊断包。设置以对话框的形式打开，只包含适用于网页的部分——外观、日期时间、键行为、工作区标签——不包含安装版程序相关的部分（连接超时在浏览器里由 bridge 决定；AI 助手；托盘、更新器与代理；备份文件）。在那里的可迁移设置（`UserPreferences`）会按账号通过 `/v1/page-data` 同步（被锁定的演示账号除外，仅保存在当前浏览器），而多标签页会话 `WorkspaceSession`（打开的标签页、当前服务器/数据库与面板宽度）留在当前浏览器的 `localStorage` 中，并在首次拉取 `/v1/servers` 后恢复。值编辑器在网页版里也会像桌面版一样给 JSON 和 Lua 着色，只是换成了更轻量的高亮器（syntect——桌面版用的 tree-sitter 无法编译成 WebAssembly）：代码块按花括号折叠；超过 512 kB 的值不着色，因为网页每次停顿输入后都要在唯一的线程上把整个值重新解析一遍。标签、备注、收藏、最近打开的 key、搜索历史、保存的脚本、proto 查看规则、告警规则、`"view_as_rules"` 和 `UserPreferences` 都由 bridge 保存（见*保存在 bridge 上的数据*）；`WorkspaceSession` 和终端的命令历史保存在浏览器里。放在后台标签页里的页面会自行降低轮询频率。不提供的功能就不出现：浏览器里没有对应的菜单项、按钮和快捷键，而不是点了没反应。桌面应用仍是功能完整的客户端。

不使用 Docker 的话，`make web-dist` 可以把同样的内容构建成一个自包含的单文件二进制。

## 部署包

`deploy/` 目录下提供了开箱即用的私有化部署配置：

### Docker Compose（`deploy/compose/`）

[`deploy/compose/docker-compose.yml`](../deploy/compose/docker-compose.yml) 与 [`deploy/compose/.env.example`](../deploy/compose/.env.example) 将 `vicanso/zedis-web` 与 `postgres:16-alpine` 组合部署：

- **持久化存储：** 将 `zedis-data` 挂载到 `/data`（保存 `master.key`），将 `zedis-pg` 挂载到 `/var/lib/postgresql/data`。扩缩容多个 `zedis-web` 副本时，务必把同一份 `/data/master.key` 挂载到每个副本。
- **安全加固：** 默认以非 root 用户 `65532:65532` 运行，启用 `read_only: true`、`/tmp` 内存挂载、`cap_drop: [ALL]`、`no-new-privileges:true`，且仅绑定回环端口 `127.0.0.1:7379`。
- **健康检查与代理注解：** `postgres` 使用 `pg_isready` 检查；`zedis-web` 暴露 `/v1/health`（进程存活）与 `/v1/ready`（2 秒内检测 PostgreSQL 连通性，不可用返回 `503`）。由于上游 distroless 镜像不含 shell、`curl` 或 `wget`，请由宿主机或反向代理（模板内附可选 Traefik 标签，含 `zedis_bridge` 会话粘滞配置）探测 `/v1/ready`。

```bash
cd deploy/compose
cp .env.example .env   # 设置 POSTGRES_PASSWORD 与所需的 ZEDIS_BRIDGE_* 变量
docker compose up -d
docker compose logs zedis-web | grep "setup token"
```

### systemd（`deploy/systemd/`）

[`deploy/systemd/zedis-bridge.service`](../deploy/systemd/zedis-bridge.service) 与 [`deploy/systemd/zedis-bridge.env.example`](../deploy/systemd/zedis-bridge.env.example) 以独立的非特权 `zedis` 系统用户运行 `zedis-bridge`，配合 `StateDirectory=zedis-bridge`（`/var/lib/zedis-bridge`，权限 `0700`，`UMask=0077`）、`NoNewPrivileges=true`、`ProtectSystem=strict`、`ProtectHome=true`、`PrivateTmp=true`、`MemoryDenyWriteExecute=true` 及 `ReadWritePaths=/var/lib/zedis-bridge`：

```bash
sudo useradd --system --home-dir /var/lib/zedis-bridge --shell /usr/sbin/nologin zedis
sudo install -d -o zedis -g zedis -m 0700 /var/lib/zedis-bridge
sudo install -d -o root -g zedis -m 0750 /etc/zedis-bridge
sudo install -m 0644 deploy/systemd/zedis-bridge.service /etc/systemd/system/zedis-bridge.service
sudo install -o root -g zedis -m 0640 deploy/systemd/zedis-bridge.env.example /etc/zedis-bridge/zedis-bridge.env
sudo systemctl daemon-reload
sudo systemctl enable --now zedis-bridge
```

### Helm v3 Chart（`deploy/helm/zedis-web/`）

[`deploy/helm/zedis-web/`](../deploy/helm/zedis-web/Chart.yaml) 支持两种 Kubernetes 部署模式：

- **单节点 PVC 模式（默认）：** `replicaCount: 1`、`persistence.enabled: true`（`ReadWriteOnce` 挂载到 `/data`，采用 `Recreate` 升级策略）。
- **多副本高可用模式：** 将 `replicaCount` 设为大于 1、`persistence.enabled: false`，通过 `store.url`（或 `store.existingSecret`）接入共享 PostgreSQL/MySQL/Redis 存储，并通过 `masterKey.value`（或 `masterKey.existingSecret`）让所有 Pod 只读挂载同一份 `/data/master.key`；同时保持 `service.sessionAffinity: ClientIP` 或 Ingress 基于 `zedis_bridge` cookie 的会话粘滞。
- **子路径与安全上下文：** `config.basePath` 会配置 `ZEDIS_BRIDGE_BASE_PATH` 并自动为 `livenessProbe`（`/v1/health`）和 `readinessProbe`（`/v1/ready`）拼接前缀；Pod 与容器默认启用 `runAsNonRoot: true`、`runAsUser: 65532`、`readOnlyRootFilesystem: true`、`allowPrivilegeEscalation: false`、`capabilities.drop: [ALL]`、`seccompProfile: RuntimeDefault` 以及默认 CPU/内存资源配额。

### 离线安装包与供应链签名校验

`scripts/web-offline-bundle.sh` 可生成离线归档包 `zedis-web-offline-<version>-<arch>.tar.gz`（及 `.sha256`），内置 `deploy/{compose,systemd,helm}`、`make web-dist` 二进制归档（或 `--binary-tar <path>`）、可选的 `docker save` 容器镜像归档（`--image-tar <path>`）、`SHA256SUMS` 与生成的 `INSTALL-OFFLINE.md`（传入 `--manifest-only` 可仅打包配置模板与校验清单，跳过二进制和镜像打包）。

带有版本标签的 `vicanso/zedis-web` 镜像发布同时附带 SPDX SBOM（`anchore/sbom-action`）、GitHub 构建溯源与 SBOM 证明（`actions/attest-build-provenance`、`actions/attest-sbom`）以及无密钥 Sigstore 签名（`cosign sign`）：

```bash
cosign verify \
  --certificate-identity-regexp "^https://github.com/vicanso/zedis/.github/workflows/publish.yml@" \
  --certificate-oidc-issuer "https://token.actions.githubusercontent.com" \
  docker.io/vicanso/zedis-web:0.22.0
```

## 命令行参数与环境变量参考

`zedis-bridge` 优先读取命令行参数（支持 `--flag value` 与 `--flag=value`），未传入时再回退读取对应环境变量（空白字符串视为未设置）。`--audit-writes` 与 `ZEDIS_BRIDGE_AUDIT_WRITES`（`1` / `true` / `yes`）任一启用即生效。

### 服务模式参数与环境变量

| 命令行参数 | 环境变量 | 默认值 | 用途 |
| --- | --- | --- | --- |
| `--listen <addr>` | — | `127.0.0.1:7379`（容器镜像 `CMD` 为 `0.0.0.0:7379`） | 监听地址与端口（公网请置于 TLS 代理之后） |
| `--base-path <path>` | `ZEDIS_BRIDGE_BASE_PATH` | `""`（根路径 `/`） | 页面、API、探针与登录 cookie `Path` 的挂载前缀（如 `/zedis`） |
| `--static <dir>` | — | 内嵌发布包（调试构建从磁盘 `zedis-web/www` 读取） | 从指定目录提供网页静态资源，替代编译内嵌页面 |
| `--insecure-cookie` | — | `false`（默认启用 `Secure` cookie） | 允许纯 HTTP 下发登录 cookie（仅限本地试用） |
| `--store <url>` | `ZEDIS_BRIDGE_STORE` | 本地数据目录 | 共享存储 URL（PostgreSQL 14+、MySQL 8.0.19+ 或 Redis/Valkey，推荐用环境变量） |
| `--master-key-file <path>` | `ZEDIS_BRIDGE_MASTER_KEY_FILE` | `<ZEDIS_CONFIG_DIR>/master.key` | 从外部文件读取 256 位主密钥（32 字节 Base64 或 64 位十六进制）；失败即退出，不回退 |
| `--master-key-command <cmd>` | `ZEDIS_BRIDGE_MASTER_KEY_COMMAND` | — | 执行外部 KMS/Vault 命令（15 秒超时）并从 stdout 解析 256 位主密钥 |
| — | `ZEDIS_BRIDGE_MASTER_KEY` | — | 仅通过环境变量传入 256 位主密钥（Base64 或十六进制；与文件/命令互斥） |
| `--audit-log <path\|off>` | `ZEDIS_BRIDGE_AUDIT_LOG` | 本地默认关闭；配置 `--store` 后默认写入数据库 | JSONL 审计日志文件路径，或传 `off` 关闭数据库审计 |
| `--audit-writes` | `ZEDIS_BRIDGE_AUDIT_WRITES` | `false`（`1` / `true` / `yes` 启用） | 额外记录普通 Redis 数据写命令及进入回收站的删除操作 |
| `--audit-retention-days <days>` | `ZEDIS_BRIDGE_AUDIT_RETENTION_DAYS` | `365`（`0` 表示永久保留） | 数据库审计日志自动清理前的保留天数 |
| `--audit-webhook <url>` | `ZEDIS_BRIDGE_AUDIT_WEBHOOK` | — | 将关键审计事件推送到飞书/Lark、钉钉、企业微信、Slack、Splunk HEC、OTLP 或通用 JSON 接口 |
| `--audit-webhook-format <name>` | `ZEDIS_BRIDGE_AUDIT_WEBHOOK_FORMAT` | 按域名自动识别（默认回退 `json`） | 指定推送格式：`json`、`feishu`、`lark`、`dingtalk`、`wecom`、`slack`、`splunk`、`otlp` |
| `--audit-webhook-secret <secret>` | `ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET` | — | 飞书/钉钉加签密钥，或 Splunk HEC / OTLP 认证令牌（推荐用环境变量） |
| `--audit-webhook-events <list>` | `ZEDIS_BRIDGE_AUDIT_WEBHOOK_EVENTS` | 除 `login`、`logout`、`tool` 外的全部事件 | 逗号分隔的推送事件列表，或 `all` |
| `--audit-syslog <url>` | `ZEDIS_BRIDGE_AUDIT_SYSLOG` | — | 将所有审计事件流式发送为 RFC 5424 Syslog 报文（`udp://host:port` 或 `tcp://host:port`） |
| `--trusted-header <name>` | `ZEDIS_BRIDGE_TRUSTED_HEADER` | — | 反向代理写入已认证用户名的请求头（需与 `--trusted-proxy` 成对设置） |
| `--trusted-proxy <cidr,…>` | `ZEDIS_BRIDGE_TRUSTED_PROXY` | — | 允许信任 `--trusted-header` 的代理 IP/CIDR 列表（需与 `--trusted-header` 成对设置） |
| `--signup <mode>` | `ZEDIS_BRIDGE_SIGNUP` | `off` | 登录页账号申请开关：`off` 或 `approval` |
| `--oidc-issuer <url>` | `ZEDIS_BRIDGE_OIDC_ISSUER` | — | OIDC 提供方 Issuer 根地址（用于拉取 `/.well-known/openid-configuration`） |
| `--oidc-client-id <id>` | `ZEDIS_BRIDGE_OIDC_CLIENT_ID` | — | OIDC Client ID |
| `--oidc-client-secret <secret>` | `ZEDIS_BRIDGE_OIDC_CLIENT_SECRET` | — | OIDC Client Secret（公开 PKCE 客户端可留空；日志与 Debug 自动脱敏） |
| `--oidc-redirect-url <url>` | `ZEDIS_BRIDGE_OIDC_REDIRECT_URL` | — | 精确的 OIDC 回调 URL（`…/v1/auth/oidc/callback`） |
| `--oidc-label <text>` | `ZEDIS_BRIDGE_OIDC_LABEL` | `SSO` | 登录页按钮显示的提供方名称（`使用 <label> 登录`） |
| `--oidc-scopes <list>` | `ZEDIS_BRIDGE_OIDC_SCOPES` | `openid email profile` | 空格分隔的 OIDC 授权作用域 |
| `--oidc-username-claim <name>` | `ZEDIS_BRIDGE_OIDC_USERNAME_CLAIM` | `email` | 映射为 Zedis 账号名的 ID Token 声明字段 |
| `--oidc-groups-claim <name>` | `ZEDIS_BRIDGE_OIDC_GROUPS_CLAIM` | `groups` | 用于组到角色映射的 ID Token 声明字段 |
| `--oidc-jit` | `ZEDIS_BRIDGE_OIDC_JIT` | `false` | 自动为首次登录的未知 OIDC 用户创建无密码账号 |
| `--oidc-default-role <role>` | `ZEDIS_BRIDGE_OIDC_DEFAULT_ROLE` | `read_only` | JIT 新建账号默认角色（`admin`、`full`、`read_only`） |
| `--oidc-role-map <spec>` | `ZEDIS_BRIDGE_OIDC_ROLE_MAP` | — | 逗号分隔的 `组名=角色` 映射表（多组命中取最高权限） |
| `--metrics-token <token>` | `ZEDIS_BRIDGE_METRICS_TOKEN` | — | 允许 Prometheus 采集器携带该 Bearer Token 访问 `GET /v1/metrics`（推荐环境变量；绝不记入日志） |
| `--metrics-public` | `ZEDIS_BRIDGE_METRICS_PUBLIC` | `false`（`1` / `true` / `yes` 启用） | 允许免认证抓取 `GET /v1/metrics`（仅建议用于回环或内网隔离环境） |
| `--users-file <path>` | `ZEDIS_BRIDGE_USERS_FILE` | — | 兼容旧版的 `[[users]]` TOML 文件，仅在空存储启动时一次性导入 |
| — | `ZEDIS_BRIDGE_SETUP_TOKEN` | 自动生成并写入 `setup-token` 文件 | 在尚无管理员时预先指定一次性初始化令牌 |
| — | `ZEDIS_BRIDGE_USERS` | — | 兼容旧版的内联用户列表（如 `user@pass,…`），仅在空存储启动时一次性导入 |
| — | `ZEDIS_CONFIG_DIR` | 操作系统默认配置目录（容器镜像设为 `/data`） | 存放 `master.key`、服务器配置、账号、回收站与指标的数据目录 |
| — | `RUST_LOG` | `info` | `tracing-subscriber` 日志级别过滤器（如 `info`、`debug`、`zedis_bridge=debug`） |
| — | `RUST_ENV` | — | 设为 `dev` 且未设置 `ZEDIS_CONFIG_DIR` 时，将数据隔离到 `<config_dir>/dev` |
| `--help`, `-h` | — | — | 输出命令行帮助并退出 |

### 子命令

`--master-key-file` 与 `--master-key-command`（或 `ZEDIS_BRIDGE_MASTER_KEY*`）同样适用于 `migrate`、`backup`、`restore`、`setup-token` 与 `import-local`。

- `zedis-bridge migrate [--store <url>] [--dry-run] [--check]` — 检查或执行共享存储的 Schema 迁移，校验数据库/Redis 版本下限（`PostgreSQL 14+`、`MySQL 8.0.19+`、`Redis 6.2+`、`Valkey 8.0+`）与 `master.key` 封存状态。`--dry-run` 与 `--check` 保证零写入（Schema 未初始化、存在待执行/dirty/校验和冲突步骤或版本不达标时，`--check` 以非零退出）。
- `zedis-bridge backup --output <path> [--store <url>] [--no-audit]` — 导出一份一致的 gzip 压缩备份，包含账号、邀请、账号申请、加密封存的服务器条目、保存的脚本、页面数据、key 备注、有效的加密回收站记录、指标样本、等待中的初始化令牌以及审计日志（`--no-audit` 可排除审计），附带载荷 SHA-256 摘要与 `master_key_check` 密文（Unix 下原子写入 `0600` 权限，绝不包含 `master.key` 原文）。
- `zedis-bridge restore --input <path> [--store <url>] [--force]` — 在触碰目标存储（本地目录、PostgreSQL、MySQL 或 Redis/Valkey）**之前**先校验归档的 SHA-256 摘要与当前 `master.key` 能否解密 `master_key_check`（以及目标库已有的 `master_key_check`）。目标非空时默认拒绝，传入 `--force` 后清空并覆盖恢复。
- `zedis-bridge rotate-key [--old-key-file <path> | --old-key-command <cmd>] [--new-key-file <path> | --new-key-command <cmd> | --generate] [--store <url>] [--dry-run]` — 在做任何修改前先验证 `old_key` 能解密 `master_key_check`、全部服务器密文及全部有效回收站载荷，再用 `new_key` 重新封存并更新 `master_key_check`（`--dry-run` 仅校验并打印数量，保证零写入；对本地 `master.key` 使用 `--generate` 时，会将旧密钥备份到 `0600` 的 `master.key.bak` 并原子写入新 `0600` `master.key`）。
- `zedis-bridge setup-token [--store <url>]` — 在本地 `setup-token` 文件（`ZEDIS_CONFIG_DIR`）或共享 `--store` / `ZEDIS_BRIDGE_STORE` 数据库中生成并打印一次性初始化令牌，用于初始化或恢复管理员。
- `zedis-bridge import-local --store <url> [--from <dir>] [--audit-file <file>]` — 使用源目录的 `master.key`，将本地数据目录（`--from`，默认 `ZEDIS_CONFIG_DIR`）及可选 `--audit-file` 一次性迁移到空的 `--store` / `ZEDIS_BRIDGE_STORE` 数据库中。
- `zedis-bridge verify-audit [--file <path> | --store <url>]` — 按从旧到新顺序流式校验本地审计 JSONL 文件或共享 PostgreSQL/MySQL/Redis 审计表的 SHA-256 防篡改哈希链（`seq`、`prev_hash`、`hash`），允许前置无链历史日志，一旦检测到篡改、缺失、换序、剥离字段或截断链头即以非零退出。

## 备份与灾备演练

使用 `zedis-bridge backup` 和 `zedis-bridge restore` 可在本地 `/data`、PostgreSQL、MySQL 与 Redis/Valkey 之间做可移植备份与跨引擎恢复：

```bash
# 1. 从本地 /data 导出（使用 SQL 或 Redis 时请设置 ZEDIS_BRIDGE_STORE 或 --store）
zedis-bridge backup --output /var/backups/zedis-$(date +%F).json.gz

# 2. 在隔离目录或演练环境中执行恢复验证
ZEDIS_CONFIG_DIR=/var/tmp/zedis-dr zedis-bridge restore \
  --input /var/backups/zedis-2026-11-01.json.gz
```

- **将 `master.key` 分开保管。** 备份归档中**绝不**包含 `master.key`：服务器密码和回收站内容均以该密钥加密保存，清单中仅写入用于校验的 `master_key_check` 密文。请将 `/data/master.key` 与备份归档分开存放在密钥管理服务或独立保险库中；缺少 `master.key` 时既无法解开密文，`restore` 也会在修改目标前拒绝执行。
- **定期开展灾备演练。** 建议定期将生产备份连同单独保管的 `master.key` 恢复到临时 `ZEDIS_CONFIG_DIR` 或测试数据库中：执行 `zedis-bridge restore --input <归档>`（仅在确认要覆盖已有非空环境时加 `--force`），若目标为 SQL/Redis 再运行 `zedis-bridge migrate --check`，并验证 `/v1/ready`、账号登录与服务器连接是否正常。
- **跨后端无缝恢复。** 由于备份采用统一格式，只要使用同一份 `master.key`，就能从本地 `/data` 备份并直接恢复到 PostgreSQL/MySQL/Redis，或反向恢复。（注：从 SQL/Redis 导出的哈希化初始化令牌在恢复到 SQL/Redis 时继续有效；若恢复到本地 `/data`，必要时可运行 `zedis-bridge setup-token` 重新生成。）

### 外部 KMS/Vault 主密钥提供方与密钥轮换

除了读取 `<ZEDIS_CONFIG_DIR>/master.key`，`zedis-bridge`（及其各运维子命令）还可以从单个显式外部源加载 256 位主密钥（32 字节 Base64 或 64 位十六进制）：

- **挂载密钥文件：** `--master-key-file /run/secrets/master.key` 或 `ZEDIS_BRIDGE_MASTER_KEY_FILE`。
- **KMS / Vault 命令：** `--master-key-command "vault kv get -field=master_key secret/zedis"` 或 `ZEDIS_BRIDGE_MASTER_KEY_COMMAND`（15 秒超时限制，从 stdout 解析密钥）。
- **环境变量：** `ZEDIS_BRIDGE_MASTER_KEY`（仅支持环境变量，避免密钥出现在进程命令行列表）。

最多只能启用一种显式来源 —— 同时配置多种互斥来源、文件不可读、密钥格式非法或命令失败/超时时，进程会立即失败退出，**绝不**静默回退到本地 `master.key` 或旧嵌入密钥。

在本地 `/data`、PostgreSQL、MySQL 或 Redis/Valkey 上安全轮换主密钥：

```bash
# 1. 只读预检：确认旧密钥能解密 master_key_check、全部服务器配置与全部有效回收站载荷（零写入）
zedis-bridge rotate-key --dry-run --new-key-command "vault kv get -field=master_key_v2 secret/zedis"

# 2. 执行密钥轮换（若使用本地 master.key 文件可改为 --generate）
zedis-bridge rotate-key --new-key-command "vault kv get -field=master_key_v2 secret/zedis"
```

对本地 `master.key` 使用 `--generate` 轮换时，`rotate-key` 会将旧密钥写入 `master.key.bak`（`0600`）并原子替换 `master.key`（`0600`）。多副本部署下，请在轮换前暂停凭据修改，待轮换完成后把新密钥或新 `--master-key-command` 同步到所有副本并滚动重启。
