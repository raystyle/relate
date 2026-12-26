# Relate(fork:多库本地守护版)

**一个二进制里的图数据库:用 Cypher 查询,随处嵌入,零部署。**

<p align="center">
  <img src="img/relate-header.png" alt="Relate" width="800" />
</p>

## 为什么 fork:多进程读写问题

上游 Relate 是**嵌入式**引擎:图在内存里,一个进程一个 store,
`.cypherlite.writer` 租约保证同一时刻只有一个写者。

这对单进程嵌入是正确模型。但多个工具、多个 agent、多个终端同时
用同一个库时,第二个写者进程直接被拒(`storage locked`),只有
read-only 并存可行。

本 fork 解决它:

> **一个本地守护进程持有 N 个库**(每库独立租约,daemon 是唯一
> 可写进程),所有客户端(CLI、MCP agent、Bolt/HTTP 网络面)经
> IPC 协议访问同一份内存中的图。

效果:

| 场景 | 上游(嵌入式) | 本 fork(daemon) |
|---|---|---|
| 多进程写同一库 | 第二写者被拒 | daemon 内排队,全部落账 |
| 多库并行写 | 各自独立进程 | 各库独立租约,互不阻塞 |

写并发从"进程级互斥"变成"daemon 内的语句级排队"。

这是 [raystyle/relate](https://github.com/raystyle/relate),上游
[relatedb/relate](https://github.com/relatedb/relate) 的 fork。fork 的定位
收窄:**不做多语言绑定**(Python/Node/WASM/Rust 多端不是本 fork 的方向),
专注于 **MCP 与 CLI 两个接口面**,把多库守护给 agent 和终端用户用。
底层仍是完整的上游引擎(Cypher、`.rl` 单文件 / markdown 目录 / 纯内存
三种存储、fsync WAL + Parquet 快照),fork 长出**一个本地守护进程持有
N 个库**的形态:

```text
relate(单一入口 = 上游全子命令 + fork 家族)
  ├─ daemon start|stop|status|list    本地守护:一个进程,唯一可写
  ├─ db open|list|close|info          多库动态管理(带网络面旗)
  ├─ serve --bolt --http --mcp        registry 级开面(每库 OS 分配端口)
  ├─ mcp --database PATH              agent 接入(stdio,双形态)
  └─ "CYPHER"(裸查询)               零参数即用,默认库自动创建
```

上游原有的一切(`import` / `clone` / `pull` / `push` / `query` 会话 /
skill / extension …)原样可用,上游新命令在 merge 后零改动出现。

📖 深参考在上游 [`docs/`](docs/) 与 [relatedb.ai](https://relatedb.ai);
fork 的差异全部记录在 [`FORK.md`](FORK.md)。

## 安装

**macOS & Linux:**

```bash
# 从本 fork 的 release 页取对应平台 tar
# 装进 /usr/local/bin(舰队惯例位):~/.local/bin 的 exec 会被
# Claude Code sandbox SIGKILL(MCP stdio spawn 同杀),该位禁用
tar xzf relate-<版本>-<平台>.tar.gz && sudo install relate*/relate /usr/local/bin/
```

**Windows(PowerShell):**

```powershell
# release 页取 relate-<版本>-windows-amd64.tar.gz,解压后(内层目录同名)
# 装进固定 PATH 位(如 ~\.local\bin 并入 PATH);Windows 不受
# macOS 的 ~/.local/bin sandbox SIGKILL 问题影响
Copy-Item relate-<版本>-windows-amd64\relate.exe ~\.local\bin\relate.exe
```

runtime 目录缺省:macOS/Linux 为 `~/.config/relate/daemon`
(`XDG_CONFIG_HOME` 优先),Windows 为 `%APPDATA%\relate\daemon`;
`--runtime DIR` 显式指定。不带 `--runtime` 的 `mcp` 等入口会按
此序自动搜索旧位置(`~/.local/share` 等历史形态)找已在跑的 daemon。

版本线 = 上游基线 + \`-daemon\` 后缀(如 v1.7.1-daemon);mac-arm64 / win-x64 双平台二进制。

## 快速开始

复制整块进终端,`#` 开头的是输出。

```bash
# 一条命令即查(:memory: 会话,upstream 形)
relate "MATCH (n) RETURN 1"
# rows[1]{...}

# 零参数即用(fork 默认库,--runtime 触发,<runtime>/default.cypherlite)
relate --runtime ~/.config/relate/daemon "CREATE (n:人 {名字: '小明'})"
relate --runtime ~/.config/relate/daemon "MATCH (n:人) RETURN n.名字"
# +--------+
# | n.名字 |
# +--------+
# | "小明" |
# +--------+
```

## 多库守护

守护进程是机器上**每库唯一可写进程**(持 `.cypherlite.writer` 租约);
CLI 探测路由:daemon 在则走 IPC 协议,不在则本地开库,`--read-only`
可与 daemon 并存。

单例语义:`daemon start` 幂等(已在跑则直接返回);同一 runtime 目录
只允许一个实例,第二个实例报 `relate daemon already listening`;
不同 `--runtime` 目录的 daemon 互不干扰,可并存。

```bash
relate daemon start          # 起守护(detached),status/list 随时看
relate db open --database ~/work.rl --bolt --mcp
# ~/work.rl: open (writable)
#   bolt: 127.0.0.1:54008
#   mcp:  127.0.0.1:54009
relate db list               # 库 + mode + 租约 + 各面端口
relate --runtime ~/.config/relate/daemon --database ~/work.rl \
  "MATCH (n) RETURN count(n)"   # 走 daemon(--runtime 进 fork 入口)
relate db close --database ~/work.rl   # 面随库停
relate daemon stop
```

`db` 族走 daemon 控制面,daemon 未跑则报错(管理动作不本地开)。

## 网络面(每库一端口,OS 分配)

`serve` / `db open` 的面旗为**所有/该**在册库启动网络面:端口由 OS
分配并打印实际地址(与上游固定口 7687/7474/7475 的差异是多库防冲突,
可重复执行,幂等)。

```bash
relate daemon start
relate db open --database ~/work.rl --bolt --http --mcp
relate serve --http          # 补开:registry 里每个库都得到 http 面
```

四面共用一 daemon 一 token:`relate` + `<token>` 的 HTTP Basic
(`base64(relate:<token>)`);token 经 daemon 协议的 `token` 方法或
`daemon status` 取。

- **Bolt 4.4**:Neo4j 驱动直连
- **HTTP Query API v2**:`POST /db/neo4j/query/v2`,Neo4j v2 响应形状
- **MCP streamable HTTP**:MCP 主机的网络形态(POST JSON-RPC,
  无状态每请求,Basic auth 同 token;上游不实现旧版 SSE)

边界:所有网络面只绑 `127.0.0.1`,明文无 TLS——本地工具面定位,
不做远程服务;跨机访问需自担反代或 SSH 隧道。

注意:面旗上的端口是 advisory——daemon 永远绑 OS 分配端口并打印
实际地址,显式 `--bolt 7687` 这类值不做绑定。

## MCP:agent 接入

Claude Code 的 `.mcp.json` 直接 spawn:

```json
{
  "mcpServers": {
    "relate": {
      "command": "relate",
      "args": ["mcp", "--database", "/abs/path/你的库.cypherlite"]
    }
  }
}
```

双形态自动选择:daemon 在场 → 工具调用转发走 IPC(保持唯一可写纪律,
失败显式报错不降级);不在场 → 本进程开库,租约随会话(stdin EOF)释放。
`mcp` 无 `--runtime` 时自动搜索常见 runtime 位置找 daemon。

多会话部署建议:同机多个 Claude Code 会话时,直连(本地开库)形态的
第二会话会撞租约(`storage locked`)硬退;daemon 在场走 IPC 转发即
共存。mac 推荐 LaunchAgent 常驻(`RunAtLoad` + `KeepAlive`,
`relate daemon start --foreground`)。转发形态实测 27-89ms 连通。

工具表是上游三工具的超集:

| 工具 | 说明 |
|---|---|
| `read_cypher` / `write_cypher` | 执行语句(canonical envelope 输出) |
| `get_schema` | 图 schema(标签/计数/属性类型/关系) |
| `db_list` / `db_open` / `db_close` | **fork 加**:会话内管理库集合,不退 shell |

## 输出形状

查询输出是引擎的 canonical envelope 流(每语句一个):
`columns` / `columnTypes` / `rows`(对象行)/ 全量变更计数 /
`notifications` / 分阶段 `timings` / `plan`。CLI、daemon IPC、MCP
两形态、HTTP,全部同一形状。

## 存储与上游能力

`.rl` 单文件 / markdown 目录 / 纯内存;fsync WAL + Parquet(JSON)快照;
打开语义三态(缺省采用或创建、必须存在、必须不存在):读名查询不会
把拼错的路径凭空变出一个空库。上游的 `import`(CSV/Parquet 批量)、
`clone`、`pull`/`push`(Neo4j 互迁)、markdown 模式、extension、skill、
telemetry 等全部可用,详见上游文档。

## 与上游的差异一览

| 面 | 上游 | 本 fork |
|---|---|---|
| 进程模型 | 一进程一 store | daemon 一进程 N store(唯一可写) |
| serve | 单库三面固定端口 | registry 级三旗,每库 OS 分配端口 |
| 裸查询缺省 | `:memory:` | `<runtime>/default.cypherlite`(持久家) |
| MCP 工具 | 3 个 | 6 个(+ db 族) |
| 入口 | `relate`(上游族) | `relate`(上游族 + fork 族,自动跟随) |
| 接口面 | 多语言绑定 + 协议面 | 专注 MCP 与 CLI,不做多语言绑定 |

同步策略、上游窄门(共 3 处,收官回 PR)、平台实绩与验收记录:
全部在 [`FORK.md`](FORK.md)。

## 开发

```bash
cargo build -p relate-cli      # 合并入口 bin:relate
cargo test -p relate-daemon    # fork 家族测试
```

Rust 1.99.1(随上游 pin),edition 2021,Apache-2.0。

## 许可

Apache-2.0(与上游一致,见 [LICENSE](LICENSE))。
