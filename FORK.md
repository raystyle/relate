# Fork 说明(raystyle/relate)

上游:[relatedb/relate](https://github.com/relatedb/relate) · 分叉点:`3aa20bf`(perf(executor), 2026-12)

## 为什么 fork

上游是"一个进程一个 store"的四面单库服务。这个 fork 在其上长**多库本地守护**:

- `daemon/` —— relate-daemon:一个进程持 N 个 store(StoreRegistry),唯一可写进程;
  客户端(CLI/任意进程)经 IPC JSON-RPC(`ping`/`list_stores`/`execute`)访问。
- 复用上游三面(Bolt/HTTP/MCP)作为每库适配器;CLI 探测路由(ping 在则走协议,
  不在则本地开库,`--read-only` 可与 daemon 并存)。

定位:**全平台本地 CLI 工具**,不做远程服务。

## 同步策略

- `git remote add upstream https://github.com/relatedb/relate`,**定期 merge(不 rebase)**
- 自有改动只在 `daemon/` 内,上游文件零侵入;引擎改动尽量 PR 回上游
- 版本线自有(daemon 0.x),与上游 tag 不混;CHANGELOG 记 `synced upstream@<sha>`

## 布局

| 目录 | 内容 |
|---|---|
| `daemon/` | **自有**:多库守护+IPC control 面(起点 D:\relate-daemon,2026-12-22 收编) |
| 其余 | 上游镜像(engine/surfaces/extensions/docs/adr) |
