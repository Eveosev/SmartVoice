# smartvoice-storage

**职责 / Responsibility:** 本地加密存储。

- **SQLCipher** SQLite，密钥放系统钥匙串
- 表：recordings / transcripts / refinements / context_snapshots / edits / dictionary / usage_events + KB 实体表
- 迁移：`schema/0001_init.sql`
- 保留期可配置；音频文件单独加密存放（M1+）

**里程碑 / Milestone:** **M0** 设置与打开库；**M1** 历史；**M2** KB 表。

当前为内存 stub + SQL 文本，未链接 SQLCipher。
