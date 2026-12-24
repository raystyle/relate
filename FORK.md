# Fork 说明(raystyle/relate)

上游:[relatedb/relate](https://github.com/relatedb/relate) · 分叉点 `3aa20bf`(perf(executor), 2026-12)
已同步:`upstream/main` @ merge `dd47963`(engine 1.7.1)

## 为什么 fork

上游是"一个进程一个 store"的四面单库服务。这个 fork 在其上长**多库本地守护**:

- `daemon/` —— relate-daemon:一个进程持 N 个 store(StoreRegistry),唯一可写进程;
  客户端(CLI/任意进程)经 IPC JSON-RPC 访问。
- 复用上游三面(Bolt/HTTP/MCP)作为每库适配器;CLI 探测路由(ping 在则走协议,
  不在则本地开库,`--read-only` 可与 daemon 并存)。

定位:**全平台本地 CLI 工具**,不做远程服务。

## 首发记录(2026-12-24)

**v1.7.1-daemon 已 publish**:
<https://github.com/raystyle/relate/releases/tag/v1.7.1-daemon>
双资产:relate-1.7.1-daemon-aarch64-apple-darwin.tar.gz(17.3MB)/
relate-1.7.1-daemon-windows-amd64.tar.gz(18.6MB)。发布前双平台
验收全绿(H-K 十一条实弹清单);版本号即上游基线声明(engine 1.7.1)。

**v1.7.2-daemon.2 已 publish**(6e5bc80,同上游版本第二次自家迭代):
遥测默认关闭——`RELATE_TELEMETRY=file|otlp|both` 显式开启,
unset = 全关零文件零外发;含 wart 修(默认关不留 0B telemetry.log)
与 re-init 真 bug 修(init = 完全再配置,清空旧 sink)。
breaking:1.7.2-daemon 的"L1 file 默认开"收回。

**v1.7.2-daemon 已 publish**:
<https://github.com/raystyle/relate/releases/tag/v1.7.2-daemon>
(mac 17.4MB / win 18.6MB)。收编遥测主线+三修+判例集(.2 后十笔):
OTLP 两级出口落地、attributes typed 真凶修、platform-verifier 加固、
TLS 误诊翻案链、多会话部署判例、mac 安装位归位。

**v1.7.1-daemon.2 已 publish**(同上游版本第二次自家迭代):
<https://github.com/raystyle/relate/releases/tag/v1.7.1-daemon.2>
收编真环境(Claude Code 挂载)三笔:tools/list 通告 db 族(六工具
agent 可见)/mcp --database 可选(默认库+agent 自主附加)/默认
runtime 迁标准应用数据目录(`%APPDATA%\relate\daemon`)。真环境六连
实测全过(零参数 .mcp.json)。

**遥测**(1.7.2-daemon 发版窗口收编):OTLP 语义两级出口——L1
文件遥测默认(telemetry.log,span 形 JSONL,零外发),L2 直发
opt-in(`OTEL_EXPORTER_OTLP_ENDPOINT` + `_HEADERS`)。L2 线上
判例:**真凶 = span attributes 扁平 map**——OTLP 出线要
`[{"key","value":{typed}}]`,扁平(含 null)被 O2 回 400 且
best-effort 吞掉;修 = post_otlp 出线前转正形,L1 本地保扁平
(80bea5cd)。TLS 一节为误诊(翻案:ACME 真证书 webpki 本就认,
401 探针没带 auth 头造成假象);platform-verifier agent 显式配
(70d8ab76)保留为无害加固,真私有 CA 场景才需要。排障法记档:
A/B 双 span 对照(带/不带疑点字段)+ GetLatestTraces 回查,比
猜协议快十倍。

**mac 安装位**(owner 裁定归位):手工装 CLI = `/usr/local/bin`
(舰队惯例位,kubectl/talosctl/tailscale 同列,root 属主一次性
sudo cp)。实弹判例:CC sandbox 对 `~/.local/bin` 的 exec 直接
SIGKILL(MCP stdio spawn 同杀,日志误标 rmcp-class pre-init hard
close),且无 exec 白名单可救——该位禁用于 MCP spawn。win 不受
影响。

## 战役状态(2026-12-24,v1.7.1-daemon:CLI 入口统一)

五面架构落地完毕,双平台验收全绿(Windows x64 开发机 + Mac aarch64 验收机):

```text
relate CLI(单一入口 = 上游全子命令族 + fork 家族)
  钩子:上游 main 顶部 ~6 行——fork 词先截,非 fork 非裸语句透传上游
  (上游子命令自动跟随:upstream merge 后新命令零改动出现)
  fork 家族:daemon start/stop/status/list · db open/list/close/info ·
  serve --bolt/--http/--mcp(registry 级,语义覆盖上游单库 serve)·
  mcp(stdio)· 裸 query(默认库路由)
  probe 心跳:ping 带 nonce 回显 + 调用侧 deadline(命名管道无超时的两层形)
  CLI 探测路由五步(probe→协议 / 本地开库 / Locked 盖窗 /
    陈旧 socket / read-only 并存)
relate-daemon(机器上唯一可写进程,一 daemon 一 token 三面共用)
  ├─ control:IPC JSON-RPC(named pipe / unix socket)
  │    ping · list_stores · open · execute · get_schema · close
  │    token · bolt_start · http_start · shutdown
  ├─ StoreRegistry(每库 CreateMode 打开语义 + TimeoutPolicy + 租约在册即持)
  └─ 每库 TCP 面(OS 分配端口,close 随条目停监听):
      Bolt 4.4:上游 serve_conn(协议机零自写)
      HTTP Query API v2:上游 serve_handler(200+Neo4j v2 形状/401 语义)
  MCP stdio 双形态(.mcp.json 直接 spawn):
      daemon 在→转发(tools/call 截获走 IPC,失败显式报错不降级)
      daemon 不在→本地开库(租约到 stdin EOF)
```

- 输出形状单源:execute 产上游 canonical envelope 流(ADR-0224/0491);
  get_schema 产上游 reference-server 形状(`relate-mcp` 的 `collect_schema`)。
  两形态(cloud/relay)逐字节同形
- **入口合并(v0.2.0)**:发行面一个 `relate` bin。daemon crate 转
  纯 lib(`cli_handle_with`),上游 `surfaces/relate-cli` 顶部加 ~6 行
  钩子(`main.rs` 1 处 + `Cargo.toml` 1 依赖 + workspace 接线)——
  上游窄门第三处。转发形:上游命令词表经参数传入(`COMMAND_WORDS`),
  非 fork 词非裸语句走原 dispatch,上游新子命令零改动跟随。
  钩子挂上游 ADR-0104 的 `daemon` feature(`full`+`agent`,不进
  `minimal`/裸 `serve`):fork 家族缺席的 bundle 里引擎 parquet
  特性不泄漏、上游 argv/help 页/not-included 拒绝逐字节原样。
  边界三判:纯 fork 词(daemon/db/mcp)独占语法拒未知旗标;`serve`
  双重身份(带 `--database`=上游单库形让路,无=registry 形);
  语句入口只认 `--runtime`(裸语句/`--database PATH`+语句归上游
  session,上游渲染契约 e2e 全保)
- **与上游的命令面/工具面差异**(多库 registry 的直接后果):
  - `db open|list|close|info` 子命令族——registry 的动态多库管理,
    走 daemon 控制面(daemon 未跑则报错,不本地开)
  - MCP 工具族 `db_list`/`db_open`/`db_close`——上游三工具
    (read/write_cypher/get_schema)的超集,agent 经会话自主管理库
    集合不退 shell;转发形态走 IPC,本地形态作用本进程 registry
  - 裸 query 缺省 = `<runtime>/default.cypherlite`(IfMissing),
    上游 query 的 `:memory:` 缺省不沿用——daemon 语境要持久家
  - serve 的端口策略:每库 OS 分配+打印(上游固定默认口 7687/7474/7475
    的差异是多库防冲突)
- 平台实绩:Windows 命名管道句柄继承泄漏(kernel32 SetHandleInformation 剥
  stdio INHERIT,审计过的单 unsafe 块)、JSON 路径转义、bin 重名全修;
  Unix 分支零改动即绿
- 验收记录:Mac aarch64 编译 4min/1 warning;CLI/daemon 生命周期/MCP 双形态/
  Claude Code stdio 协议面(initialize 2025-06-18/tools/isError)实弹全过;
  HTTP 200+Neo4j v2 完整形状/401;Bolt 4.4 握手。Basic 用法
  `base64(relate:<token>)`,token 经 `token` 方法/`daemon status` 取

## 同步策略

- `git remote add upstream https://github.com/relatedb/relate`,**定期 merge(不 rebase)**
- 自有改动只在 `daemon/` 内;上游文件侵入仅两处窄门(relate-mcp 的
  `product`/`schema` 模块可见性,daemon 复用 collect_schema),随战役收官回 PR
- 版本线 = 上游基线 + 后缀:版本直接声明基线(upstream merge 到
  哪个上游版本就跟随,merge 到 1.7.2 → v1.7.2-daemon);同一上游
  版本上的多次自家迭代用 -daemon.N(v1.7.1-daemon.2)。上游 merge
  进来的 tag 原样保留不改名;CHANGELOG 记 `synced upstream@<sha>`

## 布局

| 目录 | 内容 |
|---|---|
| `daemon/` | **自有**:多库守护+IPC control 面+三面适配器(起点 D:\relate-daemon,2026-12-22 收编) |
| 其余 | 上游镜像(engine/surfaces/extensions/docs/adr) |
