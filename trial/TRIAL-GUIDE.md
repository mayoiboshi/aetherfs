# AetherFS 2.0.0-rc.4 试用指南

适用于 Apple Silicon Mac 和本机 APFS。依赖 Git、macOS 系统自带的 Bash、Perl 和 plutil。请把解压目录放到准备长期试用的位置，再双击「打开工作台.command」，或在解压目录运行以下命令。

```bash
./bin/afs --version
./scripts/start-trial-ui.sh
./bin/afs status --json
./scripts/stop-trial-ui.sh
```

首次启动会在当前目录生成 `demo-origin/` 和 `trial-home/`。演示仓库 A 已提交，B 有两个未提交文件，C 未修改。演示报告 v1 已冻结，v2 是草稿。打开「代码视图」，切换到冻结交付并点「仅看改动」，应看到 A、B 共 3 个文件。

启动默认尝试 4742，端口占用时由系统分配可用端口。可用 `AFS_PORT=0 AFS_OPEN=0 ./scripts/start-trial-ui.sh` 启动并只打印本地地址。访问地址包含当前进程的本地令牌，请勿公开转发。重复启动会返回同一个进程。停止脚本核对本试用包的完整程序路径。

## 空白试点

需要试自己的项目副本时，使用 `./bin/afs-rc`。首次命令会创建独立的 `rc-home/`，不会生成演示仓库。两个入口的工作区和交付 ID 互不通用。

```bash
./bin/afs-rc status --json
./bin/afs-rc spawn --name first-rc --json
./bin/afs-rc ui --port 0
```

在终端中按 Ctrl+C 停止空白试点的 UI。添加项目时请选择可恢复的副本，确认回流后会在所选来源新建分支或写入指定的导出目录。

## 演示验收

```bash
DEL_ID="$(sed -n '2p' trial-home/.demo)"
./bin/afs delivery show "$DEL_ID" --json
./bin/afs apply --delivery "$DEL_ID" --dry-run --json
./bin/afs apply --delivery "$DEL_ID" --target ./demo-export --dry-run --json
```

两次预演分别生成 Git 和目录计划。人工核对后才运行 `./bin/afs apply --delivery "$DEL_ID" --confirm <plan_id>`。Git 模式只为 A 和 B 新建审阅分支。目录模式导出冻结的报告 v1。原工作目录后来保存的草稿不会进入本次交付。

## 数据边界

- 使用 `./bin/afs`。它将数据固定在此目录，并拒绝另外指定 `--home`。不要直接启动 `libexec` 中的程序。
- 仅在首次启动前移动解压目录。初始化后再次搬移将被拒绝，防止写回旧目录。需要新的演示实例时，在新位置重新解压原压缩包。请勿把正在使用的目录当成安装包复制。
- 本版不会替换现有安装或迁移真实数据。旧版未确认的计划需要重新预演，旧文件快照不能反推历史 Git 状态。
- 停止试用只需关闭该包的 UI。恢复使用原安装无需修改配置。试用中如积累重要工作，请先另行备份。
- 只在 AetherFS 创建且目录身份未变化的临时区里存放可丢弃的草稿。原项目同名路径按普通数据处理。旧快照已经漏存的内容无法补回。
- 适合在单机 APFS 上使用可恢复的项目副本进行试点。升级和回退步骤见同目录的 `RELEASE.md`。
