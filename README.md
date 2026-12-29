# AetherFS 2.0.0-rc.4

本地候选版面向 Apple Silicon Mac、APFS 和可恢复项目副本。首次使用、完整备份、原路径回退和验收命令见 [发布说明](RELEASE.md)。

## 同时运行两个任务

每个写任务使用独立的工作区。以下示例使用全新的测试目录，与原始项目位于同一 APFS 卷。把 `./project-copy` 换成自己的项目副本。

```sh
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
export AETHERFS_HOME="$(mktemp -d)"
afs spawn --from ./project-copy --name subtitles --json
afs spawn --from ./project-copy --name gestures --json
afs status --quick --json
afs ui --port 0 --open
```

在工作台分别选择两个任务，点击「启动 Agent」。有 CLI 时默认托管启动。也可以在两个终端使用同一个 `AETHERFS_HOME` 和各自的 `afs codex --ws <ID>`。脚本使用完整 ID。每个工作区只允许一个托管写者，第二次启动返回 `WORKSPACE_BUSY`。另开任务时可选已保存的快照或同源项目，未存档的编辑不会自动跟过去。

- 在「概览 → 最近会话」可继续同一工作区的 Codex 会话。已命名且持久保存的 `codex exec` 任务也会显示，未命名批处理、已归档任务和子代理会话保持隐藏。
- 进入工作区后先执行 `afs whereami --json --json-errors` 核对目录，再执行 `afs context --ws "$WS" --json`。`latest_checkpoint` 对应当前 HEAD，回滚后指向恢复的版本。
- 需要保留成果时，先发布文件，再定稿。检查 `artifact_review` 中的 `draft_hash`、`version_num`、`export_hash` 和 `in_git`。定稿确认只接受已预检的计划。改过目标后必须重新预检。
- 快速查询用 `afs status --quick --json`，托管会话只能查自己的工作区。详细账本用 `afs status --json`。保留成果前请独立导出或备份，临时目录会被系统清理。

实施顺序和验证数据见 [改进计划与验收](PLAN.md)。当前源码使用 schema 7。试用、升级与回退请先阅读 [发布说明](RELEASE.md)。

## 存储与恢复

**清空临时目录后，项目仍应能重建。** 开发过程中可以编译、解包和试验。结果变成下次启动的必要输入时，先保存唯一数据和可复用的构建步骤，再清缓存。需要验证时，在隔离副本里使用空缓存重建，保留现用工作区。

| 内容 | 建议位置 | 保存方式 |
|---|---|---|
| 源码、可复用工具、依赖清单 | 已有仓库或 `repos/` | 存档同时记录文件和本地 Git 状态 |
| 共享原始资料、已批准复用的固定输入 | 项目素材库挂到 `inputs/` | 存档引用素材编号，不再复制挂载内容 |
| 本区独有进度、映射、无法重建的中间结果 | 原项目的持久目录，或标准工作区的 `state/` | 普通工作文件，随存档保存。不要把私有资料提交到公开仓库 |
| 交付物和证据 | `artifacts/` | 草稿随存档保存。需要独立版本时再发布 |
| 过程文件 | 已验证托管的 `scratch/` | 存档和派生不携带。恢复后可能为空 |
| 可重建编译缓存 | 运行时的 `AETHERFS_CACHE` 或 `TMPDIR` | 不进存档。独立构建缓存不在“清理 scratch”范围内 |

**检查路径。** 在创建存档、保存定稿和清理预览时核对提示。也可以运行 `afs storage review --ws "$WS" --json`。检查会标出非托管目录、128 MiB 及以上文件、常见缓存目录、代码和软链接中的临时路径线索。源码检查按文件 1 MiB、累计 32 MiB、遍历 20 万项设限。`incomplete` 表示检查不完整。不会执行项目、读取挂载素材内容或自动移动文件。动态生成的路径需要实际冷启动验证。CLI 存档回执还会报告实际清单中的 `storage_warnings`。根 Git 仓库和已有同名目录不因名字自动获得临时区资格。

**按需整理存档。** 在「历史」或「设置」打开「存档空间与保留」。先看最大的内容、哪些版本引用、是否被其他工作区或发布历史占用。再设数量、天数或容量，勾选本次额外保留的版本。默认仅查看，没有后台删除任务。

```sh
afs storage history --ws "$WS" --json
afs storage history --ws "$WS" --keep-last 10 --keep-days 30 --max-bytes 5368709120 --dry-run --json
```

示例保护最近 10 份和 30 天内所有存档，按时间从旧到新规划，直到本区去重后的 CAS 容量不超过 5 GiB。设置容量目标时可能因受保护内容而无法达标。可重复使用 `--keep SNAP_ID`。永远保留当前 HEAD、定稿及其直接父版本、其他工作区的派生来源、回滚保护记录和无法可靠识别的旧版存档。撤销定稿不会让它在此处失去保护。存档别名共用清单，保留者可继续独立恢复。

核对逐份清单并获得授权后，保留同一组参数，用 `--confirm` 和预览值替换 `--dry-run`。确认会永久移除选中历史，现用工作文件不变。仅回收本次失去全部引用的 CAS 对象。新存档、引用或策略发生变化时重新预览。`gc_pending` 表示历史已更新但回收尚未完成，先核对 `afs gc --json`，不要重复移除历史。是否执行全局 GC 另行决定。

**怎样读空间数字。** 存档引用量、失去引用的 CAS 字节、APFS 独占量与整卷可用空间变化是不同口径。Git 清单、其他存档、历史发布和交付版本均参与引用判断。共享素材及依赖底座另计。备份与克隆可能继续持有磁盘块，估算值不承诺实际释放量。使用同一卷的前后测量验收，勿直接删除库内对象。

**保护临时文件。** 新版识别 `scratch/` 中任一级的 `.afs-keep`，阻止整区批量清理。它也让新版升级备份保留临时内容。标记不会把临时目录变为持久目录，无法保护回滚或归档后的文件。发现唯一输入时应先迁往持久位置。备份预览和空目录恢复见[发布说明](RELEASE.md#升级前的离线副本)。

## 工作台整理

- 左侧项目树仅显示在用工作区。点击「空间用量」上方的「归档」按项目查看旧工作区，支持搜索项目名、工作区名和编号。普通搜索只提示归档匹配数量。查看历史或复制恢复命令均不会直接恢复文件。全部归档时默认不选中旧任务，明确指定的工作区链接仍可直达。恢复后刷新即可在项目树中看到工作区。
- 左栏的项目标题可拖动排序，点击文件夹位置的图钉可置顶或取消置顶。也可用「整理项目顺序与置顶」进入排序模式，用上下箭头调整同组项目的位置。标题栏的两个折叠按钮可以全部收起或展开。排列、置顶和折叠状态保存在当前浏览器的工作台站点内，不改变项目归属或默认工作区。搜索时临时展开匹配项。
- 「设置 → 代码仓库」和工作区信息按 `workspace_repos` 的实际登记显示。临时初始化的 Git 仓库不会自动成为设置项。代码检查、存档和删除保护仍会检查未登记的文件和仓库。
- 在左栏打开「空间用量 → 清理 scratch」，查看各工作区的逻辑总量、`scratch/` 的逻辑大小和估算独占量。可搜索、只显示可清理的工作区、逐行清理或勾选多项预览。工作区设置里也能直接预览本区。写时复制、硬链接和系统快照会影响实际释放量。
- 确认清理会永久移除选中工作区顶层托管 `scratch/` 内的内容，包括隐藏文件和链接本身。保留目录与登记，不跟随链接，不清理 `tmp/build-cache`、其他工作目录、素材、存档或定稿。需要保留的文件请先移到 `artifacts/` 等长期目录。
- 非托管目录、归档工作区、含仓库或特殊文件的目录、占用中或无法验证的目录不可清理。需要核对设备号时先使用工作区设置中的「核对存储标识」。请先停止外部写入，程序无法阻止其他进程开始新的写入。
- 清理前会复核整批对象和目录内容，发生变化时需要重新预览。暂移后遇到文件冲突会保留新文件和未能归位的旧文件。中断或清理不完整时，检查清单提示的 `quarantine/scratch-*.uncommitted`，普通垃圾回收会跳过这些目录。
- 工作区接口 `GET /api/workspaces/{id}/storage-review` 检查路径。`POST /api/workspaces/{id}/history/preview` 接受可选的 `keep_last`、`keep_days`、`max_bytes`、`keep`，空对象只查看。`POST /api/workspaces/{id}/history/apply` 接受 `policy` 和预览返回的 `confirm` 值（响应字段 `confirmation`）。历史操作限宿主机和工作台。托管会话只能检查本区存储路径。
- 工作台 API 按需使用 `GET /api/scratch`（可用 `?ws=` 指定单区）和 `POST /api/scratch/preview`。预览请求只接受 `ws_ids` 数组。`POST /api/scratch/clean` 必须传入相同的编号集合以及预览返回的确认值 `confirm`（取自 `confirmation`）。返回 `cleaned`、`retained` 和实际移除内容的逻辑字节数 `removed_logical_bytes`。没有传入任意清理路径的接口。

## 项目共享素材库

一个项目可以维护一份游戏原作或大型数据集，工作区按需使用。在工作台打开「素材 → 项目素材库」，选择「导入素材」。默认同时挂载到当前活动工作区，也可以取消勾选。其他工作区在同一页面点「挂载到本区」。项目设置中也可管理整个库。只有一个工作区需要的普通文件仍可放在「本区文件」，这些文件会随工作区正常存档。

以下命令在宿主机执行。带 $ 的变量表示前一步返回的项目、工作区和素材编号。

```sh
afs asset import --project "$PROJECT" ./SampleGame --name SampleGame --json
afs asset list --project "$PROJECT"
afs asset set-display-name --project "$PROJECT" "$ASSET" --display-name "示例游戏 / Mac 版"
afs asset mount --ws "$ANALYSIS_WS" "$ASSET"
afs asset mount --ws "$PORT_WS" "$ASSET"
afs asset list --ws "$PORT_WS"
afs context --ws "$PORT_WS" --json
afs checkpoint --ws "$PORT_WS" -m "确认输入版本" --json
afs asset unmount --ws "$ANALYSIS_WS" "$ASSET"
```

- 在「素材 → 项目素材库」或项目设置的素材库中，点击素材名称旁的铅笔可编辑显示名称。按回车保存，按 Esc 取消。选择「恢复原名」后保存，或执行 `afs asset set-display-name --project "$PROJECT" "$ASSET" --reset`。
- `display_name` 是整个项目共用的显示名称，未设置时等于 `name`。允许重名、标点和斜杠，限单行 1 至 256 个字符。文件路径始终用 `inputs/<name>`。编辑显示名称不会扫描或复制内容，也不会改变素材 ID、摘要、挂载和存档。历史页面按引用显示素材的当前名称。
- 每次显式导入会读取一次文件内容。同项目内容一致时沿用已有 ID 和名称，不同版本请使用不同名称。支持单个文件、自包含目录及目录内有效的相对链接。来源保持原样，同卷用 APFS 克隆，跨卷复制一份。
- 工作区的 `inputs/SampleGame` 是到项目库的只读链接。不会覆盖同名本区文件。托管写者运行时禁止调整挂载。Agent 可从 `afs context --json` 的 `mounted_assets` 读取名称、编号和摘要。临时输出写入 `scratch/`，成果写入 `artifacts/`。
- 检查点的 `asset_ids` 和入口记录保存引用，不遍历挂载目录，不将游戏字节写入 CAS。回滚、分叉和复水会恢复当时的挂载，带引用的快照限同一项目使用。新建普通工作区从空挂载列表开始。根 Git 仓库的候选交付排除共享入口，手动暂存时会拒绝定稿。
- 卸载只移除当前入口。有工作区或历史存档在用时无法删除，常规 GC 不删除素材。确认引用均为零后才可以用 `afs asset remove --project "$PROJECT" "$ASSET" --confirm` 删除库内副本。删除项目也需要先清空库。
- 只读文件权限防止普通写入，`afs run` 另行禁止向库写入。直接使用桌面应用的文件所有者仍能主动改权限。日常操作只核对挂载入口、根对象身份及只读状态。用 `afs asset verify --project "$PROJECT" "$ASSET"` 主动校验内容。确认升级旧素材标识时也会完整校验一次。
- 备份必须包含 `assets/`、工作区和元数据。完整离线副本恢复至原路径后，如果文件标识变化，停止写者，确认备份来源可信，再逐份执行 `afs asset verify --project "$PROJECT" "$ASSET" --rebind`。只有整棵树与已存摘要匹配时才会更新文件标识。
- 工作台提供 `GET/POST /api/projects/{id}/assets`、`POST /api/projects/{id}/assets/{asset}/verify`、`DELETE /api/projects/{id}/assets/{asset}`（请求体 `{"confirm":"<asset-id>"}`），以及 `GET /api/workspaces/{id}/assets` 和 `POST /api/workspaces/{id}/assets/{asset}/{mount|unmount|reveal}`。导入时传 `source_path` 和可选 `name`，选择本机路径即可。

## 构建与验收独立试用包

请在 Apple Silicon Mac 的 APFS 卷上构建，输出目录须为新目录。验收脚本需要 Node.js、Git 和本机可用的回环端口。

```bash
RUSTFLAGS='-D warnings' tools/package-trial.sh /tmp/AetherFS-trial
node tools/verify-trial.mjs /tmp/AetherFS-trial-macos-arm64.tar.gz
```

打包只收录程序、使用指南和启动脚本。解压后用 `./bin/afs` 或 `./scripts/start-trial-ui.sh` 在当前位置首次初始化。压缩包内不含 Git 仓、数据库、凭据或进程信息。验收使用两个临时解压目录，检查预演和实际分支内容、中文文件名、跨目录确认和进程隔离。

AetherFS 是面向 macOS（APFS）的统一 Agent 工作区与存储底座：同一套工作区模型自动适配单个 Git 仓库、多仓父目录（例如 `adc-cross-domain` 下嵌套多个 Git 仓库）、普通文件夹、已有快照或空白工作区。底层用 APFS `clonefile` 秒级复制，用内容寻址存储（CAS）去重快照与交付物，用 macOS Seatbelt 做写隔离，并通过 `INDEX.md` 与 `afs ui` 让人类直接看到 Agent 产出了什么、省了多少磁盘、改了哪些文件。

工作区通过 APFS COW 与原始目录分离。写入源仓审阅分支前请检查预演结果。托管写保护只覆盖通过 `afs run` 启动的本地进程，直接打开目录没有这一层保护。

### v2 试用版的兼容边界

- 试用时设置独立的 `AETHERFS_HOME`，同一个数据目录只使用同一版本的 CLI 和 UI。旧版 GC 不识别新的 Git 对象引用，不能与新版混用。
- 仅导入具有独立 Git 元数据的目录。linked worktree、使用外部对象库、子模块、附加 worktree 或配置引用的仓库可能被 `GIT_NOT_SELF_CONTAINED` 拒绝。使用独立克隆作为来源。
- 新快照通过独立的 `snapshot_git` 清单保存 Git 元数据。恢复、派生与回滚不借用当前或原仓的 Git 状态。旧快照保留文件预览，缺少该清单时返回 `LEGACY_FILE_SNAPSHOT`。升级前用原版恢复已脱水工作区并保留备份。
- `checkpoint` 按内容核验，挂载依赖也纳入存储。只有 AetherFS 新建且身份未变化的 `work/scratch/` 及运行临时目录会被排除。常规文件保存内容、权限与修改时间，不保证扩展属性、ACL、硬链接关系或特殊文件的无损还原。
- **可验证依赖增量 CAS（Stage 4）**：对挂载在 `work/`（含子仓路径）下的 `env_base` 目录，未修改且权限一致的文件在快照中记录不可变引用 `blob_hash = "env:<env_id>:<subpath>"`，不重复写入 `cas/`；恢复时直接从 `env/<env_id>/tree/` 通过 APFS `clonefile` 零拷贝还原。任何内容、大小或 `mode` 发生变化的文件仍按普通 BLAKE3 对象完整写入 `cas/`，本地依赖改动不丢失。`env:` 引用会计入 `referenced_env_ids()`，即使工作区后来解绑了 `env_id`，只要还有快照引用，`afs gc --apply --include-env` 就不会回收对应 `env_base`。
- **旧快照迁移**。缺少 `snapshot_git` 的快照只允许浏览文件。历史文件列表不能证明当时没有仓库，`afs repair --migrate-legacy` 会保留全部旧记录，只为仍以旧快照作为 HEAD 的活跃工作区保存一份当前检查点。`afs repair` 会处理恢复日志和临时目录，执行前应保留数据备份。
- **脱水复水保护与优雅降级（Stage 4）**：`rehydrate` 包裹在 `JournalOp::Rehydrate`（`Started` → `Prepared` → `Committed` → `Completed`）日志与 staging 原子交换中，崩溃后 `afs repair` 依据日志阶段和 DB 状态恢复原始目录或完成清理，不会留下半恢复目录。复水前若 `work/` 或 `outputs/` 内存在外部条目（忽略 `.DS_Store` 与 `.metadata_never_index`），拒绝覆盖并返回 `EXTERNAL_FILES_DETECTED`（退出码 3）。`WorkspaceDetail.health`（`WorkspaceHealth`）报告 `healthy` / `warning` / `degraded`：外部删除 `work/` 或工作区根目录、`labels_json`/`inherited_changes_json` 损坏时会降级返回全零 `TreeUsageSummary` 并给出明确 `warnings`（`afs status` 与 `/api/workspaces/{id}` 仍可正常返回），非托管实时改动通过 `external_writes_detected` 提示。
- **空间账本**。`private_bytes` 是当前独占量，`cow_shared_bytes` 按逻辑大小与独占量估算。共享块、稀疏文件和压缩会影响精度。`unknown_private_workspaces` 非零时私有量汇总只包含已知数据。`snapshot_logical_reused_bytes` 统计非 Git 快照文件按相同引用避免的逻辑重复。`cas_saved_bytes` 是唯一对象逻辑大小减去分配量，最低为零。两者均不能直接当作物理节省。全局估算另计元数据库、WAL、远端镜像、交付包、备份、视图和临时目录等，`measured_at` 标记统计时间。`INDEX.md` 自动更新本区数据，按需查看全局账本。
- **存档**。同一工作区内容和受检元数据相同时，共享已有文件和 Git 清单。每次保留独立 ID、消息、父版本和当时的仓库绑定。变更时仍会捕获完整清单。内容克隆、哈希和现场复核在写事务外执行。`write_lock_us` 记录取得写锁到提交的微秒数，`shared_manifest` 标明是否共享清单。
- **构建缓存**。托管进程可以使用 `$AETHERFS_CACHE` 存放可重建数据。`afs run --ws <ID> --build-cache -- cargo check` 和三个 Agent 快捷命令支持把 Cargo 输出定向到 `tmp/build-cache/`。回滚、脱水或删除会清空这里的内容。同名 `target/` 和 Git 忽略的普通文件不会仅凭名称被排除。
- 首版**不启用自动后台 GC 清理**，空间回收始终由人工显式执行 `afs gc --apply`。
- `afs run` 期间仍可由宿主执行 checkpoint。回滚、脱水和复水须等待托管进程退出，否则返回 `WORKSPACE_BUSY`。归档前会试恢复并检查 Git 对象连通性。请先停止外部编辑器、编译器等未托管的写入进程。
- **人工确认不可变交付回流（Stage 2）**：直接从可变工作区执行 `afs apply --ws <ID>`（不带 `--dry-run` 或 `--patch`）会被拒绝并返回 `DELIVERY_CONFIRM_REQUIRED`（退出码 3 / HTTP 409）。标准回流流程为：`afs delivery create` 冻结不可变快照与各仓候选提交（含 bundle 与已发布产物版本）→ `afs apply --delivery <id> --dry-run` 生成不可变执行计划 `plan_id` 并预检冲突 → 人工复核后 `afs apply --delivery <id> --confirm <plan_id>` 执行。执行仅创建目标仓库的新本地审阅分支（`refs/heads/<branch>`，条件 `update-ref` 要求旧值全零，绝不覆盖、合并或推送，也不触碰原工作树）或向目标目录原子硬链接新文件（绝不覆盖已有文件）。

## 架构与 Crate 组成

共 7 个 crate（位于 `crates/`）：

| Crate | 职责 |
|---|---|
| `aetherfs-apfs` | APFS 原语封装：`clonefile(2)` COW 克隆、`UF_COMPRESSED`（`ditto --hfsCompression --noclone`）只读压缩、`getattrlist(2)` 统计私有物理块（`ATTR_CMNEXT_PRIVATESIZE`）、`statfs(2)` 卷身份判断、原子元数据写入与 `.metadata_never_index` |
| `aetherfs-cas` | 状态根目录（`$AETHERFS_HOME`，默认 `~/.aetherfs`）、SQLite `meta.db`、blake3 CAS（快照优先共享 COW 块，发布时可压缩）、lockfile `env` 依赖底座、journal 崩溃恢复、GC |
| `aetherfs-workspace` | 工作区生命周期：`project` / `repo add` / `spawn` / `checkpoint` / `rollback` / `fork` / `diff` / `publish` / `delivery` / `apply` / `dehydrate` / `rehydrate` / `repair`，维护 `<ws>/INDEX.md` |
| `aetherfs-sandbox` | 生成并执行 macOS Seatbelt SBPL 策略（`/usr/bin/sandbox-exec`），按“最后匹配规则优先”实现默认拒绝写入 + 精确放行 + 最终 `deny_write` 硬边界 |
| `aetherfs-host` | `afs run` 托管会话边界：短期、限定当前工作区的 Unix Socket 服务与客户端（`0600` socket、`getpeereid` + 常量时间 token 校验、6 个白名单操作、退出即销毁凭据），以及 `WorkspaceContext` 结构化上下文 |
| `aetherfs-view` | 只读视图与展示层，向 `INDEX.md` 和本地 UI 提供工作区、项目、冻结交付、代码视图、上下文与磁盘账本数据 |
| `aetherfs-cli` | 命令行入口 `afs` 与本地 Web 面板 `afs ui`（默认端口 `4739`）；在托管沙箱内把白名单命令透明路由到宿主 Unix Socket |

### 状态目录与工作区布局

`$AETHERFS_HOME`（默认 `$HOME/.aetherfs`，必须与源目录处于同一个 APFS 卷）：

- `assets/<project_id>/<asset_id>/data` 存放只读项目素材。空间账本按库中分配量统计一次，APFS 与来源共享的块会影响实际新增占用。
- `cas/`：只读 CAS blob；`env/`：lockfile 对应的依赖底座（`node_modules`、`.venv` 等）；`bases/git/`：git 基底缓存
- `views/`：外部只读代码视图目录（`<ws_id>-code/` 由 `afs view code --ws` 生成；`<ws_id>-delivery-<delivery_id>-code/` 由 `afs view code --delivery` 生成，文件权限 `0444`）
- `deliveries/<delivery_id>/repos/`：每次 `afs delivery create` 冻结的 Git bundle（可依赖快照中的基线对象）（候选提交 `candidate_commit` 对应 `HEAD`，仅包含有改动的仓库；未改动仓库不生成 bundle）
- `backups/`：版本化 SQLite schema 迁移前的自动备份（`VACUUM INTO`）
- `workspaces/<ws_id>/`：
  - `work/`：可写工作区目录（单 Git 仓库模式下带完整根 `.git`；多仓父目录模式下保留所有子仓库嵌套 `.git`，与原始目录相互独立）
  - `outputs/`：旧版可写交付物目录（`$AETHERFS_OUTPUTS`），向后兼容保留；新交付优先放在 `work/artifacts/`
  - `tmp/`：沙箱内 `TMPDIR` / `TEMP` / `TMP` 及 zsh 的 `TMPPREFIX` 使用此目录，存档忽略。
  - `.agent-home/`：`--isolated-home` 时的沙箱 `HOME`
  - `.aetherfs/`：沙箱策略与审计文件（`sandbox.sb`），Agent 不可写
  - `INDEX.md`：自动刷新的交付物清单、Checkpoint 时间线、APFS 磁盘账本与 Apply 记录

### 标准工作区骨架（Standard Workspace Layout）

非根 Git 工作区（空白工作区、普通文件夹、多仓父目录）在 `afs spawn` 时默认在 `work/` 下自动 scaffold 以下标准结构（非破坏生成，已存在的文件不会被覆盖）：

| 路径（均位于 `<ws>/work/` 下） | 作用 |
|---|---|
| `AGENTS.md` | 工作区说明与协作规则，告诉进入工作区的 Agent 各目录职责与安全边界 |
| `STATUS.md` | 交接状态卡：当前目标、进度、涉及仓库与分支、阻塞与下一步（建议随里程碑更新） |
| `inputs/` | 外部提供的输入资料（视为只读参考，不要覆盖原始输入） |
| `docs/` | 设计文档、调研笔记、方案与过程文档 |
| `repos/` | 放置代码仓库（每个子目录可是独立 Git 仓库，`afs status` / `apply` / 代码视图会自动发现） |
| `artifacts/` | **主交付物目录**（沙箱内环境变量 `$AETHERFS_ARTIFACTS` 指向 `<ws>/work/artifacts`） |
| `scratch/` | 只在新建并核验过目录身份时作为临时区，回滚、派生或复水后为空。已有同名目录、文件、软链接、被替换的路径和未登记的老工作区均正常保存。 |

相关规则：

- 根 Git 工作区（`--git` 或 `--from` 指向含根 `.git` 的仓库）不会自动 scaffold，保持 Git checkout 干净。
- 传 `afs spawn --no-scaffold` 可显式关闭非根 Git 工作区的自动 scaffold。
- **交付物解析与 `artifacts/` 统一**：`afs publish --ws <ID> --title <TITLE> <rel-path>` 优先解析 `work/artifacts/<rel-path>`，找不到时回退旧版 `<ws>/outputs/<rel-path>`；传入 `artifacts/<sub>` 也会自动归一化到 `work/artifacts/<sub>`。`afs apply --target <dir>` 只导出每个路径最近一次成功发布的 CAS 版本，修改或移除草稿不改变已发布内容。每次 `publish` 除了更新 `artifacts` 最新指针外，还会追加一条不可变 `artifact_versions` 记录（`version_id`、`version_num` 递增），这些历史版本的 CAS blob 均受 GC 引用保护，`afs gc --apply` 永远不会回收历史已发布版本。预览 API 在 `artifact-content` 请求中传入 `path=artifacts/report.md&published=true` 会自动归一化 `artifacts/`、`outputs/` 前缀读取最新已发布版本，省略 `published=true` 时读取实时草稿文件。旧版 `outputs/` 与 `$AETHERFS_OUTPUTS` 继续兼容，但新任务请一律写入 `$AETHERFS_ARTIFACTS`。

### 统一工作区来源识别与多仓支持

`afs spawn` 只有一套入口，无需预先区分任务类型：

- `afs spawn`（不带源参数）：创建空白工作区（自动 scaffold 标准布局，除非指定 `--no-scaffold`）。
- `afs spawn --from <DIR_OR_SNAP>`：自动识别来源类型并通过 APFS COW 初始化 `work/`：
  - 单个 Git 仓库（存在 `<dir>/.git`）：按完整根 Git 工作区处理（`mode = "git"`）。**默认干净基线**：始终从已提交 `HEAD`（或 `--ref` 指定提交）的缓存 `git_base` COW 克隆（`checkout --force` + `clean -fdx`），不携带源仓未提交改动或忽略的依赖缓存。
  - 多仓父目录（内部含一个或多个嵌套 `.git`，如 `adc-cross-domain`）：保留顶层 `AGENTS.md`、`docs/` 等非 Git 文件，并将每个嵌套 Git 子仓库替换为各自已提交 `HEAD` 的干净 COW 克隆，逐仓写入 `workspace_repos` 基线记录。
  - 普通文件夹：直接 COW 克隆目录内容到 `work/`。
  - 快照 ID（`snap-...`）：从已有快照恢复 `work/` 与 `outputs/`。
- `afs spawn --git <repo> [--ref <rev>]`：本地 Git 仓库显式入口（向后兼容）。
- `afs spawn --git-url <URL> [--git-url <URL2> ...] [--ref <rev>]`：从远程或 `file://` Git 链接克隆：
  - 支持 `https://`、`http://`、`ssh://`、`file://` 与 SCP 风格 `user@host:path`，严格拒绝 `-` 开头参数注入、控制字符及 `ext::`/`fd::` 传输协议，禁用交互式终端提示与 hooks。
  - 远端镜像缓存在 `<home>/bases/git-remotes/<key>/repo`（受沙箱 `deny_write` 保护、与 `bases/git` 独立、不被 `repair` 临时目录清理影响）；首次原子 clone，后续命中自动 `fetch --prune --tags` 拉取最新远端提交。
  - 单个 `--git-url`（或 `--from` 传入 Git URL）创建根目录 `mode = "git"` 工作区，默认名取 URL basename（去掉 `.git`）；多个 `--git-url` 创建多仓工作区，各仓放在 `work/repos/<repo-name>`（重名自动追加 `-2`/`-3`）并生成标准 scaffold。
  - 远程 Git 克隆始终基于干净提交基线，禁止与 `--include-local` 同时使用；可与 `--project <PROJECT_ID>` 搭配（项目已有的非根仓库也会一并按基线挂载到 `work/`）。
- `--include-local`：显式从源仓实时工作树 COW 克隆（继承未提交/未跟踪改动），并在 `workspace.include_local` 与详情 `inherited_changes`（`repo_rel` + `files`）中记录继承的改动清单。
- `--project <PROJECT_ID>`：关联项目。不带 `--from`/`--git` 时按项目注册的 `project_repos` 基线（及 `root_path` 顶层非 Git 文档 `AGENTS.md`/`STATUS.md`/`docs/`/`inputs/`）创建工作区；若项目尚无 `default_ws_id` 会将其设为该工作区。
- `--name`：省略时自动取源目录 basename（例如 `--from ~/adc-cross-domain` 默认名为 `adc-cross-domain`；快照来源继承原名；空白工作区默认用 `ws_id`），也可用 `--name` 显式覆盖。

### 项目管理与多仓基线（Project & Workspace Repo Baselines）

Project 用于沉淀长期规范、仓库清单与常用默认工作区；单个 Workspace 也可不隶属于任何 Project 独立使用：

- `afs project create <NAME> [--root <DIR>] [--description <TEXT>] [--no-default-ws]`：创建 `proj-<8hex>` 项目。若 `--root` 存在，自动发现其中嵌套 Git 仓库并校验 Git 自包含布局与同卷后登记到 `project_repos`；默认同时创建项目的常用默认工作区并写回 `default_ws_id`（`--no-default-ws` 可关闭）。
- `afs project list` / `afs project show <PROJECT_ID>`：查看项目列表或单个项目的仓库与工作区详情。
- 在工作区的「设置 → 移动工作区…」选择目标项目。命令行可先运行 `afs project move-workspace --ws <ID> --from <SOURCE> --to <DESTINATION> --dry-run`。检查两边的默认工作区后去掉 `--dry-run` 执行。移动只更新归属，保留编号、目录、未存档修改、存档、定稿和原有交付来源。原项目变空后仍会保留。已有默认工作区的目标项目会沿用原默认项。若工作区正被占用、挂载了项目素材或有存档引用原项目素材，移动会停止。历史素材引用不会因卸载而消失。
- `afs project delete <PROJECT_ID>` 默认只解除分组，保留下属工作区。别名为 `afs project rm`。要检查连同工作区一起删除的影响，先运行 `afs project delete <PROJECT_ID> --delete-workspaces --dry-run --json`。项目仍有共享素材或任一子区忙碌时会停止。全部通过后才会按固定清单暂移目录，在一次数据库事务中删除登记记录。
- `afs project deletions [--id <BATCH_ID>] [--pending] --json` 返回批次和各项进度。`preparing` 表示尚未提交，`restored` 表示已恢复，`committed_pending_cleanup` 表示已提交但清理未完成，`completed` 表示清理完成。`needs_review` 表示需要人工核对。中断后请保留整个数据目录，停止写入，核对批次后用 `afs repair` 恢复或继续清理。目录身份冲突时保留两侧，避免覆盖同名新内容。
- `afs remove --ws <ID> --dry-run --json` 检查一个工作区。别名为 `afs rm`。`risks` 列出原因、仓库、路径或引用和处理建议。忽略文件显示总数、逻辑大小和最多 50 条路径。仅在本区的提交、分支、标签、stash、未提交内容、未知忽略项、历史独有内容和未核实独立副本的发布版本都会阻止普通删除。工作区内的存档、定稿和预检记录会随工作区清除。Git 提交要在独立来源仍可达，文件导出要能核对目标路径和内容。仅导出报告无法保留代码。
- 删除前确认工作区和所有拟清除内容。CLI 可以去掉 `--dry-run` 并传 `--confirm <confirmation>`，只执行审核过的范围。预检过期返回 `DELETE_PREFLIGHT_STALE`。为兼容旧客户端，单独指定目标加 `--force` 仍表示明确放弃本区数据。未留存或无法核验时普通删除返回 `WORKSPACE_HAS_UNSAVED_CHANGES`。`WORKSPACE_BUSY` 会阻止强制删除。这些拒绝均为退出码 3，对应 HTTP 409。
- 工作台通过 `GET /api/workspaces/{id}/delete-preflight` 或 `GET /api/projects/{id}/delete-preflight` 预检。`DELETE /api/workspaces/{id}` 和 `DELETE /api/projects/{id}` 支持查询参数 `confirm`、`force`，后者还支持 `delete_workspaces`。批次查询为 `GET /api/project-deletions`。
- `afs rollback --ws <ID> --to <SNAP_ID> --dry-run --json` 列出将替换的文件、Git 引用、索引、忽略项及不受保护的临时目录。执行时可用 `--confirm <confirmation>` 锁定已预览的内容。存在差异时先验证回滚前的存档，必要时自动创建。`safety_snapshot_id` 可用于恢复原草稿，`previous_head_snapshot_id` 仍表示原来的存档指针。用 `afs rollback --ws <ID> --history --json` 或历史页查看记录。回滚保护点保存在同一工作区，整库丢失或删除本区后无法靠它恢复。
- `afs project add-repo <PROJECT_ID> --rel <REL> --origin <PATH> [--ref <REV>]`：向项目显式登记一个仓库基线（`rel_path` 必须是安全的相对路径，`--ref` 默认 `HEAD`）。
- 在侧栏点项目旁的设置按钮，或打开「设置 → 管理项目模板」。点仓库旁的「编辑」可重命名工作区目录、调整默认基线，点「核对版本」可查看对应提交。点移除图标并确认可解除登记。编辑和移除只影响后续从模板新建的工作区，源仓库、已有工作区、存档和定稿保持原样。
- `afs project update-repo <PROJECT_ID> --rel repos/app --new-rel repos/client --ref main --dry-run --json` 可预览变更。去掉 `--dry-run` 后一并保存，也可只传 `--new-rel` 或 `--ref`。根仓库用 `.` 表示。`afs project rename-repo <PROJECT_ID> --rel repos/app --to repos/client` 可仅改目录。重复登记不会覆盖其他配置。
- `afs project remove-repo <PROJECT_ID> --rel repos/client [--dry-run]` 仅移除模板登记。源目录已迁移或离线时仍可重命名和解除登记。操作后用 `afs project show <PROJECT_ID>` 核对。
- 本地仓库可指定分支、标签、提交或 `HEAD`。按提交创建时，分支和 `HEAD` 会在新建时重新解析，固定版本建议填完整提交号。Git 链接的模板编辑使用已获取的本地镜像，明确指定的非 `HEAD` 版本会固定为提交。显式使用 `--include-local` 时依然继承本地工作树。
- `PATCH /api/projects/{id}/repos` 接收 `rel_path`，以及 `new_rel_path`、`default_ref` 中至少一项。`DELETE /api/projects/{id}/repos` 接收 `rel_path`。两者使用 JSON 请求体，可传 `dry_run: true` 预览，也可传 `expected` 携带上次读取的完整仓库记录。记录已变化或目录冲突时返回 HTTP 409。结果包含 `before`、`after`、`changed`、`dry_run` 和 `resolved_commit`，移除后 `after` 为空。
- `afs repo add --ws <ID> --rel <REL> --origin <PATH> [--ref <REV>] [--include-local]`：将后加入的仓库显式绑定到已有工作区 `work/<REL>`（不覆盖已有非空路径），默认干净提交基线，同时按该子仓 lockfile 自动挂载匹配的 `env_base`。
- `afs project add-repo <PROJECT_ID> --url <URL> [--rel <REL>] [--ref <REV>]` 与 `afs repo add --ws <ID> --url <URL> [--rel <REL>] [--ref <REV>]`：通过 Git URL 绑定仓库（也支持直接把 URL 传给 `--origin` 或省略 `--rel` 自动推导为 `repos/<repo-name>`）；内部复用缓存镜像与干净 `git_base`，`--url` 模式不支持 `--include-local`。
- Web UI 的「创建工作区」（弹窗与空白引导内联表单）和「绑定仓库」（项目与工作区共用）均提供 **`本地目录`｜`Git 链接克隆`** 分段切换，支持粘贴单行/多行 Git 链接、自动推导名称与 `repos/<name>` 路径、实时生成 `afs spawn --git-url ...` 命令预览；在本地目录输入框直接粘贴 Git URL 也会智能识别为远程克隆。对应 API 字段：`POST /api/workspaces/spawn` 支持 `source_url`（字符串，换行分隔多个）/ `source_urls`（数组），`POST /api/projects/{id}/repos` 与 `POST /api/workspaces/{id}/repos` 支持 `origin_url`（`rel_path` 可选）。
- 依赖环境按仓库检测：`EnvMountSpec::Auto` 除检测 `work/` 根目录外，也会对每个登记的子仓目录检测 lockfile，将匹配的 `env_base` 挂载到 `work/<rel>/<mount_relpath>`（已存在则不覆盖），并把 `env_id` 记入对应的 `workspace_repos`。
- HTTP API：`GET /api/projects`、`POST /api/projects`、`GET /api/projects/{id}`、`POST /api/projects/{id}/repos`、`POST /api/workspaces/{id}/repos`；`POST /api/workspaces/spawn` 支持 `project_id` 与 `include_local`；`GET /api/status` 额外返回 `projects`，工作区摘要包含 `project_id`、`include_local`、`inherited_changes`、`workspace_repos`。

多仓感知能力：

- `afs status --ws <id>`：人类可读输出和 `--json`（`git_repos` 字段）都会列出 `work/` 中检测到的每个 Git 仓库：`rel_path`、分支（`branch`）、HEAD（`head_short`）、是否脏（`dirty` / clean）以及是否有原始对应仓库（`has_origin_counterpart`）。
- `afs checkpoint` / `afs rollback` / `afs fork` / `afs diff` 对整个工作区统一生效；脱水/再水合（`dehydrate` / `rehydrate`）也能恢复嵌套 `.git`。
### 不可变交付与安全回流（Delivery & Two-Phase Apply）

在工作台「交付」页选中版本，或在「概览」查看最近交付。历史存档旁的状态可直接打开对应版本。

| 工作台状态 | 已完成的动作 | 下一步 |
|---|---|---|
| 已定稿 | 已锁定版本并保存存档。 | 要送往目标时，选择「预检交付」。 |
| 已预检 | 预检通过并记录了计划，尚未写入目标。 | 核对目标后确认。重新打开时会填回上次的目标，需重新预检。 |
| 已交付 | 已在源仓库创建本地审阅分支，或把已发布文件导出到指定目录。 | 查看实际分支、目录和时间。后续预检不会抹掉已成功的交付。 |

Git 交付按仓库显示实际交付位置、审阅分支状态和核验时间。`afs delivery show <DELIVERY_ID> --json` 与工作台分别展示原提交是否可从本地 `main` 到达，以及当前整棵文件树是否相同。压缩合并、变基和拣选后可能显示「当前内容一致，main 未包含原提交」。历史已合入时，后续提交也可能令文件树发生变化。两者都不代表远端推送状态。没有本地 `main` 或证据不足时单独提示。

接口保留 `delivery.status` 原有语义。版本列表的每个条目和详情的 `delivery` 增加 `progress`，其中 `stage` 为 `frozen`、`planned` 或 `applied`。`primary` 给出主要目标，`latest_attempt` 给出最近尚未成功的操作。详情中的 Git 计划带有 `git_targets`，逐仓显示 `main_status` 和 `branch_status`。列表不读取完整文件清单，不启动 Git。

Stage 2 起，回流以固定 `base_commit` 为唯一基线，并以「冻结一次、预演计划、确认执行」替代直接回流可变工作区：

- **固定 `base_commit` 基线一致性**：实时代码视图（`code_view_tree` / `code_view_file`）与 `afs diff --ws <id>`（未指定 `--from` 时）统一按 `workspace_repos.base_commit`（旧版单 Git 工作区回退 `ws.base_commit`）比较：既包含子仓内已提交的改动，也包含未提交的实时修改和未跟踪文件；单文件 diff hunk 对比 `base_commit` 而非 `HEAD`。`afs diff --from <snap_id>` 仍按指定快照对比。
- **产物不可变历史**：`afs publish` 保存每次发布的版本（`artifact_versions`），`GET /api/workspaces/{id}/artifact-versions` 可查询版本历史；CAS 校验发现篡改时返回 `ARTIFACT_CORRUPT`（退出码 3）。
- **冻结不可变交付**：
  - 保存前，AFS 将当前文件、只读素材引用和各路径最新发布的产物内容与本工作区上一份有效定稿比较。只改标题、说明、时间戳或提交信息会跳过保存。此时不新增存档、定稿或交付包，CLI 返回 `DELIVERY_UNCHANGED`（退出码 3），工作台提示已跳过。要交付相同内容到其他位置，可直接用已有定稿重新预检。
  - 在「交付」中选中尚未交付的版本，点击「撤销定稿…」并确认，也可在宿主机执行 `afs delivery revoke <DELIVERY_ID> --ws <ID>`。原有预检立即失效，工作区文件、历史、存档和只读副本保留。概览回到上一有效定稿。撤销唯一的定稿后可以重新定稿。已实际交付或交付中断尚未处理的版本无法撤销。
  - `afs delivery create --ws <ID> --title <TITLE> [--summary <S>] [--evidence <E>]... [--commit-message <MSG>] [--branch <B>]` 固定已发布产物清单并创建检查点，在临时目录中还原这份检查点。候选提交、仓库发现与 bundle 生成都只读取还原副本。工作区后续保存的内容必须再次封版才会进入交付。
    - 文件路径按 Git NUL 分隔格式读取，保留中文、空格、换行。重命名以删除旧路径和新增新路径表示。
    - 根 Git 项目导入时没有 `artifacts/` 的情况下，后来新增且未跟踪的产物默认从自动候选提交中排除。已跟踪、已暂存和项目原有目录遵循项目 Git 策略。目录导出只采用冻结时的已发布版本。两种出口可能不同，预演会显示各自的内容。
    - 已提交的历史保留在候选中。未提交的更改在还原副本中提交，未改动的仓库无需额外 bundle。
    - 同时冻结每个已发布路径的最新 `ArtifactVersionRecord` 与证据（`evidence_json`），事务写入 SQLite 并刷新 `INDEX.md`。
  - `afs delivery list [--ws <ID>]` / `afs delivery show <DELIVERY_ID>`：查询交付列表或详情（含冻结 repos、artifacts 与历史 plans）。
- **两阶段 Apply（预演与确认）**：
  - 可变工作区只允许预演，或用 `--patch <FILE>` 从单根 Git 仓导出补丁。多仓和目录交付不支持补丁导出，返回 `PATCH_UNSUPPORTED`。
  - `afs apply --delivery <DELIVERY_ID> --dry-run [--branch <B>] [--target <DIR>]`：
    - Git 模式对每个发生变化的仓库检查目标、分支和候选 bundle。没有代码变更、来源未绑定或目标存在冲突时，返回 `confirmable=false`，不生成可执行计划。
    - 目录模式只使用交付冻结的产物。相对路径立即转换为绝对路径，同时记录已存在的最近父目录身份。更换终端目录不改变写入位置。旧计划缺少目标身份时，请重新预演。
  - `afs apply --delivery <DELIVERY_ID> --confirm <PLAN_ID>`：
    - 校验计划属于该交付；若已 `applied` 立即返回 `already_applied: true`（幂等重试，零重复副作用）；非 `planned` 状态返回 `PLAN_NOT_EXECUTABLE`。
    - 按固定顺序锁定计划和目标 Git 对象库或目录，冲突时返回 `APPLY_BUSY`。其他工作区可继续运行。写入前**重新复核全部目标状态**：任何目标分支已存在、bundle 丢失或目标文件已存在，立即标记计划 `failed` 并返回 `TARGET_STATE_CHANGED`（零写入）。
    - 在首次更新审阅分支或硬链接目标文件前写入操作意图。Git 记录计划对应的 reflog，文件记录设备号、inode、创建时间和内容哈希。
    - `Started` 和 `Prepared` 中断时，只撤销能证明仍属于本次操作的分支和文件。人工改写、替换或缺少身份证据的文件保留，并在修复报告中列出。执行出错时保留未完成日志，排除故障后再运行 `afs repair`。
    - `Committed` 或数据库中已应用的计划只补齐记账。计划、交付状态和事件在同一 SQLite 事务中写入，重复修复不删除成果，不重复记账。
  - `afs view code --delivery <DELIVERY_ID>` 与 UI 冻结代码视图读取相同 Git 树。由快照 Git 对象和候选 bundle 还原，无需在线原仓。包含 Git 跟踪的构建目录文件，排除未进入提交的草稿与忽略文件。投影将软链接显示为目标文本。

HTTP API 对应端点：`GET/POST /api/workspaces/{id}/deliveries`、`GET /api/deliveries/{delivery_id}`、`GET /api/workspaces/{id}/artifact-versions`、`POST /api/deliveries/{delivery_id}/apply/preview`、`POST /api/deliveries/{delivery_id}/apply/confirm`、`GET /api/deliveries/{delivery_id}/code-view/tree`、`GET /api/deliveries/{delivery_id}/code-view/file`、`POST /api/deliveries/{delivery_id}/code-view/materialize`。旧 `POST /api/workspaces/{id}/apply/confirm` 对可变工作区直接回流返回 409 `DELIVERY_CONFIRM_REQUIRED`（传入 `delivery_id` 与 `plan_id` 时委托执行交付计划）。

### 本地托管会话（Managed Host，`afs run` 短期代理）

`afs run` 托管本机 CLI/Agent 时，宿主进程会启动一个**短期、仅限当前工作区、白名单受限**的本地 Unix Socket 会话（`aetherfs-host` crate）：

- **会话生命周期与凭据**：`ManagedHostSession::start(home, ws_id, profile)` 在 `<ws>/tmp/aetherfs-host-<8hex>.sock` 创建 Unix socket（权限 `0600`，路径超过 macOS `sun_path` 104 字节上限时通过 `/tmp` 短路径符号链接目录指向同一 socket inode），生成 32 字节（64 位 hex）随机 token，并原子写入 `<ws>/.aetherfs/session.json`（含 `session_id`、`ws_id`、`pid`、`profile`、`started_at`）。向子进程注入 `AETHERFS_HOST_SOCK`、`AETHERFS_HOST_TOKEN`、`AETHERFS_MANAGED=1`。子进程退出后 RAII `Drop`/`close()` 在毫秒级关闭监听、删除 socket 与 `session.json`（校验 `session_id` 归属，不误删其他并发会话标记）；旧 socket 连接与 token 立即失效。
- **双层鉴权与隔离**：每次连接校验 `getpeereid` 对端 UID 与宿主一致，再做 token 常量时间比较（失败返回 `UNAUTHORIZED`，退出码 3，`category = "policy"`），并拒绝与当前会话 `ws_id` 不一致的请求（`CROSS_WORKSPACE_FORBIDDEN`，退出码 3）。请求上限 1 MiB、读取超时 5 秒。
- **白名单与沙箱内透明路由**：托管 socket 只放行 `whereami`、`context`、`status`、`checkpoint`、`publish`、`diff`、`delivery_create`（每次请求在宿主侧新建 `WorkspaceManager::open`）。沙箱内运行 `afs context [--ws <ID>]`（可省略 `--ws`，由会话固定 `ws_id`）、`afs status`、`afs checkpoint`、`afs publish`、`afs diff`、`afs delivery create` 时，CLI 在打开本地 `meta.db` **之前**自动通过 socket 代理到宿主执行。`afs apply`、`gc`、`repair`、`rollback`、`dehydrate`、`rehydrate`、`spawn`、`fork`、`run`、`project`（含 `project delete`）、`remove`（`rm`）等其余操作在托管沙箱内一律拒绝，返回退出码 `3` 与 `FORBIDDEN_OPERATION`。即便绕过环境变量，Seatbelt 依然物理禁止子进程直接写 `meta.db` 和 `cas/`（`EPERM`）。
- **结构化上下文**：`afs context [--ws <ID>] --json` 返回 `WorkspaceContext`（`ws_id`、`name`、`state`、`managed`、`session_id`、`project`、`goal`/`progress`/`next_steps`/`status_md`（解析 `work/STATUS.md` 的中英文 `## 当前目标`/`## Goal`、`## 进度`/`## Progress`、`## 阻塞与下一步`/`## Next Steps` 小节）、`baselines`、`git_repos`、`inherited_changes`、`latest_checkpoint`、`latest_delivery`、`published_artifacts`）。`read_live_session` 通过 `kill(pid, 0)`（`EPERM` 视为存活）剔除死进程遗留的假标记。`afs run` 持工作区 SH 锁期间，宿主 `checkpoint` 可并发执行，而 `rollback`/`dehydrate`/`rehydrate` 被拒绝为 `WORKSPACE_BUSY`。
- **View API**：`GET /api/workspaces`（`WorkspaceSummary`）与 `GET /api/workspaces/{id}` 新增 `managed` 与 `active_session` 字段；新增 `GET /api/workspaces/{id}/context` 直接返回 `WorkspaceContext`，供工作台「当前任务」页和「托管运行中 / 未托管」徽标使用。

### 双模式只读代码视图（`repos-view`）

实时工作区可以切换对比起点。选择某次定稿时，只展示当时的冻结代码与初始基线之间的差异。

| 口径 | 对比起点 | 怎样理解 |
|---|---|---|
| 累计改动 | 工作区创建时的 Git 基线 | 包含已提交、已合入主线和当前的文件变化。合并后仍保留这段历史。 |
| 未提交 | 当前仓库的 `HEAD` | Git 工作树状态，含已暂存、未暂存和未跟踪文件。 |
| 定稿后 | 本工作区最近一份未撤销定稿的实际候选提交 | 包含定稿后提交的代码和仍在编辑的变化。普通存档不改变起点，撤销后回到上一有效定稿。 |

三项统计可能重叠，不能直接相加。定稿可以包含当时未提交的文件，它们仍计入“未提交”。若定稿内容后来没有变化，“定稿后”为零。未定稿或缺少对应仓库时显示不可比较。已通过 AFS 交付且候选提交在来源仓库本地 `main` 历史中、定稿后没有新改动的仓库显示“已合入 main”。该检查不访问远端。

工作区代码树与单文件接口均接受可选的 `compare=cumulative|uncommitted|since_delivery` 参数。默认保留累计口径。详情的 `repo_changes` 继续返回 `commits_ahead`、`changed_files`、`uncommitted_files`，并提供 `since_delivery_files`、`delivery_id`、`delivery_commit`、`main_status` 与 `comparison_unavailable`。没有有效定稿或暂时无法读取时，`since_delivery_files` 为 `null`。

1. **Web UI「代码视图」**：运行 `afs ui --port 4739` 打开面板中的「代码视图」页签。统一展示单 Git 根仓库，或多仓结构（`repos/` 下的仓库在展示时去掉 `repos/` 前缀，平铺为 `<仓库名>/...`），支持查看分支/HEAD/dirty 摘要、文件列表与单文件 Git diff hunk。
2. **CLI `afs view code` 外置只读目录**：在磁盘上物化一份同逻辑树的外部只读 APFS 克隆目录，方便在 Finder 或外部编辑器中只读查看：

   ```sh
   afs view code --ws <ID>            # 生成 <home>/views/<ws_id>-code/ 并打印路径与文件数
   afs view code --ws <ID> --open     # 同时调用 macOS `open` 在 Finder 中打开
   afs view code --ws <ID> --json     # 输出 { "ws_id": ..., "path": ..., "file_count": ... }
   afs view code --delivery <DEL_ID>  # 物化不可变交付代码视图 <home>/views/<ws_id>-delivery-<DEL_ID>-code/（与 --ws 互斥）
   ```

   每次执行都会原子替换旧的 `<home>/views/<ws_id>-code/`，内部文件权限为 `0444`（只读），并附带 `.READONLY_CODE_VIEW` 标记文件。

### 人类工作台（Human Workbench，`afs ui`）

`afs ui` 是面向人类审阅者的本地 Web 工作台（支持中文 / English 一键切换、浅色 / 深色主题、原生目录选择器）。除启动时生成的临时令牌（`?token=` 或 `Authorization: Bearer <token>`）外，还支持**持久化本机账号密码登录**，收藏 `http://127.0.0.1:<port>/` 即可跨重启免密进入：

- **账号与持久化存储**：账号保存在 `<home>/ui_auth.json`（Unix 权限 `0600`，临时文件写入 + `fsync` + 原子 rename，目录内同样 `0600`），包含 `username`、随机盐 `salt_hex`、`password_hash_hex`（BLAKE3 keyed-hash 迭代 100,000 次）与 `sessions`（仅存会话 token 的 BLAKE3 哈希，最多保留 20 个有效会话，过期自动清理）。密码规则：用户名 `1..=64` 个非空字符，密码至少 `4` 字节；校验失败内置 250ms 延迟防爆破，常量时间比较。未配置账号时（`configured=false`），打开 `http://127.0.0.1:<port>/` 会出现首次设置表单（也可直接用启动 URL 的 `?token=` 进入）。
- **跨重启 Cookie 会话**：登录/首次设置/修改密码成功后下发 Cookie `aetherfs_session=<64hex>; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000`（30 天，`HttpOnly` 防 XSS 读取，`SameSite=Strict` 防 CSRF）。会话哈希持久化在 `ui_auth.json` 而非内存中，**重启 `afs ui`（即便启动 token 已变化）后已登录浏览器 Cookie 依然有效**，无需每次复制新 token URL。修改密码、`afs auth set-password` 或 `afs auth reset` 会使全部旧会话失效（强制重新登录）。
- **鉴权方式兼容**：除 `/api/auth/{status,setup,login,logout}` 这 4 个公开接口（仍受 `Host` 必须为 `127.0.0.1`/`localhost` 校验保护）外，其余 `/api/*` 请求只需满足 **`Authorization: Bearer <token>` / `?token=`（启动令牌）或有效 `aetherfs_session` Cookie** 任意一项即可（已有脚本携带 Bearer token 的调用方式完全兼容）。
- **HTTP 接口**：
  - `GET /api/auth/status`（无需登录）：返回 `{ configured, authenticated, auth_method: "cookie"|"token"|null, username }`。
  - `POST /api/auth/setup`：body `{"username": "...", "password": "..."}`，仅在未配置账号时可用（已配置返回 `409 AUTH_ALREADY_CONFIGURED`，参数非法 `400 INVALID_CREDENTIALS`），成功返回 200 并下发会话 Cookie。
  - `POST /api/auth/login`：body `{"username": "...", "password": "..."}`，成功返回 `{ ok: true, authenticated: true, username }` 并下发 Cookie；密码错误 `401 INVALID_CREDENTIALS`，未配置账号 `400 AUTH_NOT_CONFIGURED`。
  - `POST /api/auth/logout`：注销当前 Cookie 对应的会话（从 `ui_auth.json` 移除该会话哈希）并下发 `Max-Age=0` 清除 Cookie，返回 `{ ok: true }`。
  - `POST /api/auth/password`：需已登录（Cookie 或 Bearer token）。body `{"new_password": "...", "current_password": "<可选>", "new_username": "<可选>"}`；若使用 Cookie 鉴权则**必须提供正确的 `current_password`**（否则 `401`），若使用启动 Bearer token 则免输当前密码（便于本机恢复）；修改后所有旧会话清空并下发新 Cookie。
- **CLI 管理命令 `afs auth`**（操作当前 `--home` / `AETHERFS_HOME` 对应目录的 `ui_auth.json`，支持 `--json`）：
  - `afs auth status`：查看是否已配置及用户名、认证文件路径（不输出密码或哈希）。
  - `afs auth set-password [--username <NAME>] [--password <PW>]`：设置或修改账号密码（`--username` 缺省沿用当前用户名或 `admin`；`--password` 缺省在终端无回显交互输入）。会注销所有已登录会话，重启 `afs ui` 或打开网页用新密码登录一次即可。
  - `afs auth reset`：删除 `<home>/ui_auth.json`（清除账号与全部会话）。若 `afs ui` 正在运行需重启 `afs ui` 使内存状态刷新（或直接重新打开页面），随后在登录页重新设置新密码。

- 侧栏按项目和独立工作区分组。工作区 ID、托管状态、最近记录时间分别显示。`⌘K` 聚焦搜索，数字键切换页签。
- 七个页签依次为概览、代码、文档、素材、交付、历史、设置。概览默认看相对基线的文件变更，可切到定稿版本。共用来源与提交的任务可展开同路径的各自差异。重叠仅是审阅线索，合并仍需验证。
- 检查器区分当前草稿、定稿目标、验证记录和存档。窄屏可从标题右侧展开。代码、文档和素材页支持拖动分隔线，聚焦分隔线后可用左右方向键，双击恢复默认宽度。主题首次跟随系统，支持手动选择和减弱动效。
- `GET /api/activity` 读取工作区记录、固定路径时间和会话，不遍历目录。空闲时每 15 秒查询。外部编辑器修改深层文件不会总是改变这些时间，验收前用刷新按钮重读。`GET /api/status` 保留完整接口。`GET /api/workspaces/{id}/overlaps` 仅比较同一项目或独立工作区中同来源同基线的路径。
- `operation_origins` 按检查点、发布版本、交付 ID 标记操作的发起方。`null` 表示宿主操作，缺少键表示历史来源未知。发起会话不能证明每一行改动的作者。
- **空态与异常态**：无项目 / 无工作区时提供内联创建工作区面板与引导按钮；脱水工作区禁用写入类操作并提示先复水；回流分支冲突、令牌失效（401）、工作区占用（409 `WORKSPACE_BUSY`）与策略拒绝均展示结构化错误码、`recovery` 建议与 `next_command`。

### 版本化数据库迁移与独立试用 / 回退

- 当前 `CURRENT_SCHEMA_VERSION = 7`。打开非空旧库前会用 `VACUUM INTO` 将元数据一致性副本保存至 `backups/`。旧库没有导入清单时删除检查会保守拒绝。旧快照只能按原有 Git 清单和当时已登记的仓库尽量恢复成员，无法补齐缺失的历史信息。
- 新的共享素材和托管 `scratch/` 用卷 UUID、文件号和创建时间识别。升级不会自动重绑旧目录。重启后出现 `ASSET_DEVICE_CHANGED` 或 `SCRATCH_DEVICE_CHANGED` 时，在「设置 → 目录与索引 → 核对存储标识」预览当前工作区。核对素材清单、读取量和临时目录的处理方式后，点击「确认核验并更新」。也可按[发布说明](RELEASE.md#存储标识迁移)在宿主机执行。该操作不清理文件，不增加检查点，不运行常规日志修复。
- 迁移前停止同一数据目录的所有进程，将整个目录离线备份，另存原程序。需要回退时保留新版产生的工作，将完整旧副本恢复到原路径。只还原数据库可能使文件和记录不一致。详见 [升级演练](RELEASE.md)。
- 旧依赖底座没有内容签名。先用可信的独立依赖树执行相同参数的 `afs env build`，与旧底座逐项匹配后才会登记摘要。内容不一致或缺少可信副本时保留旧数据并使用原版恢复，不要在唯一副本上试验。

### lockfile 依赖底座（`env`）

`afs` 自动识别 `pnpm-lock.yaml`、`package-lock.json`（对应 `node_modules`）与 `uv.lock`、`poetry.lock`（对应 `.venv`），以 lockfile 内容哈希作为幂等键构建共享依赖底座。`--env auto` 挂载后，各工作区通过 APFS COW 共享未修改部分，只有改动的块才占用私有空间。

快照进一步对 `size`、`mode` 与 BLAKE3 均和 `env/<env_id>/tree/` 一致的未修改依赖文件记录 `env:<env_id>:<subpath>` 引用（零重复 CAS 占用，恢复时 COW clone 自底座）；本地修改、新增或改过权限的依赖文件始终完整写入 CAS。快照中的 `env:` 引用受 GC 引用保护，`afs gc --apply --include-env` 不会删除仍被任何快照引用的依赖底座。

## Quickstart

前置条件：macOS + APFS。构建 CLI：

```sh
cargo build --release -p aetherfs-cli
# 将 target/release/afs 放入 PATH，或在仓库内用 cargo run -p aetherfs-cli -- <args>
```

### 极速上手（人类友好快捷入口）

1. **Finder 直达目录 `~/AetherFS/<name>`**：当使用默认状态目录（未设置 `AETHERFS_HOME` 且未显式 `--home` 覆盖）时，`spawn` / `fork` / `rehydrate` 会自动创建 `~/AetherFS/<名称>` 符号链接指向对应工作区的 `work/`，同时维护内部 `<home>/links/<名称>`；重名时自动追加短后缀（如 `name-a1b2c3`），绝不覆盖已有的普通文件或指向别处的链接。脱水（`dehydrate`）或删除时自动清理，复水时恢复，`afs repair` 会执行幂等对账（JSON 输出含 `synced_links` 与 `shortcuts_dir`）。使用独立 `AETHERFS_HOME` 试用时只写 `<home>/links`，不会触碰真实 `~/AetherFS`（也可显式设置 `AETHERFS_SHORTCUTS_DIR` 指定外部目录）。
   - **自定义快捷方式目录 `afs config`**：配置持久化在 `<home>/config.json`。`afs config` / `afs config show` 查看当前配置与生效目录（含 `env_override` 与 `default_shortcuts_dir`）；`afs config set shortcuts-dir <dir>` 设置外部目录并自动迁移现有符号链接（只清理旧目录中指向本 `<home>/workspaces` 的软链接，绝不删除普通文件或无关链接，拒绝将目录设到 `<home>` 内部）；`afs config unset shortcuts-dir` 清除配置并回退默认规则。优先级：环境变量 `AETHERFS_SHORTCUTS_DIR` > `<home>/config.json` 的 `shortcuts_dir` > 默认 home 下的 `~/AetherFS`。Web API 对应 `GET /api/config` 与 `POST /api/config`（请求体 `{"shortcuts_dir": "/abs/path" | null}`），`/api/status` 亦附带 `shortcuts_dir` 与 `effective_shortcuts_dir`。
2. **超短命令 `afs codex` / `afs claude` / `afs agy`**（`agy` 别名 `antigravity`，对应 Seatbelt profile `antigravity`）：
   ```sh
   afs codex                  # 自动选择唯一活跃工作区、当前目录所在工作区或 AETHERFS_WS
   afs codex my-project       # 按名称（或 ws_id）启动 Codex（支持 --ws <ID_OR_NAME>）
   afs agy my-project         # 按名称或 ws_id 启动 Antigravity（agy）
   afs claude beta -- --help  # `--` 之后的参数原样传给 agent
   ```
   三者复用 `afs run` 的 Seatbelt 沙箱与托管会话（支持 `--isolated-home`、`--allow-write`），自动解析 PATH、桌面应用内置路径、`~/.local/bin`、Homebrew 及 nvm 下的可执行文件（Antigravity 查找 `agy`），并自动关闭嵌套沙箱避免 `sandbox-exec` 嵌套失败（exit 71），在托管沙箱内禁止嵌套调用。
   **DeepSeek Harness 桌面端**（macOS）

   在「启动 Agent」选择「DeepSeek Harness」，点击「复制目录并打开 DeepSeek Harness」。在应用内点「添加工作区」，按 ⇧⌘G，粘贴并确认。已有工作区可直接选中。开始前核对路径末尾的 `workspaces/<ws_id>/work`。如果浏览器没有复制权限，可以手动复制面板中的工作目录。

   也可以在宿主机执行 `afs dsh --ws "$WS"` 或 `afs dsh "工作区名称"`。命令会打开应用并打印真实目录，剪贴板保持不变。别名为 `afs deepseek` 和 `afs deepseek-harness`。省略工作区参数时沿用其他快捷命令的选择规则。已有 AFS 托管写者时会拒绝启动。

   [DeepSeek Harness 桌面端](https://github.com/deepseek-ai/deepseek-harness/blob/master/apps/desktop/README.md)的 `dsh://open` 负责唤起窗口。本机验证版本为 `0.3.0-rc.5`。应用可能恢复上次会话，需要在应用内选择目录。AFS 不向它发送任务，不接管桌面会话，也不提供托管终端的写入限制。

3. **Web UI 多 Agent 统一启动器**：
   - `GET /api/agents`：探测本机已安装的 Codex、Claude Code、Antigravity 和 DeepSeek Harness，返回各 Agent 的桌面应用安装状态（`desktop_app_installed`、`desktop_version`）、`supports_cwd_deeplink` / `supports_resume_deeplink` 能力标记，以及 `cli_binaries`（含 `version`、`origin` 区分 `desktop_bundled`（桌面应用内置 CLI）与 `standalone_cli`（独立安装 CLI）、`source_app`）。
   - `POST /api/workspaces/{id}/launch-agent`：支持多模式启动与历史会话接续。body 字段：`agent`（`codex` | `claude` | `antigravity`/`agy` | `deepseek`/`dsh`，默认 `codex`）、`mode`（`sandbox_cli` | `desktop`，DeepSeek Harness 默认使用 `desktop`，其余默认使用 `sandbox_cli`）、`session_action`（`new`（默认）| `resume`）、`session_id`（`resume` 时必填，严格校验字符白名单；Codex 桌面端要求 UUID 格式）、`binary_path`（仅限已探测验证的 `cli_binaries` 内路径）、`isolated_home`、`allow_write`。
     - `{"agent":"deepseek","mode":"desktop"}` 只请求唤起桌面窗口。响应包括 `work_dir`、`deeplink`、`cwd_deeplink_supported: false` 和 `hint`。桌面端不接受 CLI 参数、终端模式或指定历史会话，分别返回 `DESKTOP_ONLY` 或 `DESKTOP_RESUME_UNSUPPORTED`。
     - `desktop` 模式通过 `/usr/bin/open -b <bundle_id>` 调起桌面应用深链：Codex 新会话 `codex://threads/new?path=<work_dir>&mode=codex`、接续 `codex://threads/<session_id>`；Claude Code 新会话 `claude://code/new?folder=<work_dir>`（不支持桌面深链接续，传 `resume` 返回 `DESKTOP_RESUME_UNSUPPORTED`）；Antigravity 不支持按路径直达深链，调起应用后返回 `hint` 提示手动打开工作区目录或快捷方式。
     - `sandbox_cli` 模式在 macOS Terminal 新窗口中通过 `osascript` 的 `on run argv` 原样参数（避免 AppleScript 注入）运行 `<afs> --home <home> run --ws <id> --profile <agent> [--isolated-home] [--allow-write <path>]... -- <已验证的CLI路径>`（Codex 追加 `-s danger-full-access`、Claude 追加 `--settings {"sandbox":{"enabled":false}}` 以禁用内层沙箱），按 Agent 原生参数支持会话接续（Codex `resume <id>`、Claude `--resume <id>`、Antigravity `-r <id>`）；返回 JSON 含 `command`、`short_command`（如 `afs antigravity '<name>'`）与 `binary_origin` 等。工作区摘要/详情同时返回 `shortcut_path`，可直接用于 `/api/open`。
   - `GET /api/workspaces/{id}/sessions`：按工作区 `work/` 目录（含候选 cwd 映射）只读扫描并合并 Codex、Claude Code 与 Antigravity 的历史会话，返回 `{ ws_id, work_dir, sessions }`，每条含 `agent`、`session_id`、`title`、`updated_at_ms`、`resumable_desktop`、`resumable_cli`。
4. **预置工作区文件夹与「文档视图」**：每个工作区 `work/` 内预置 `docs/`（需求/设计文档）、`inputs/`（输入素材）、`artifacts/`（交付物，与 `afs publish` 默认目录一致）、`scratch/`（临时草稿，默认不纳入快照差异对比）四个分类目录（根目录文档如 `INDEX.md`、顶层 `*.md`/`*.txt` 归入 `root` 视图）。Web UI 工作区详情采用 **7 个平级短标签页**（hash 路由 `#/ws/<ws_id>/<tab>`，支持 `aria-current="page"` 与计数角标）：`概览`（`task`）、`代码`（`code`）、`文档`（`docs`）、`素材`（`inputs`）、`交付`（`deliveries`）、`历史`（`history`）、`设置`（`space`）。「文档」「素材」视图对应接口（均需 `Authorization: Bearer <token>`）：
   - `GET /api/workspaces/{id}/files/tree?root=docs|inputs|artifacts|scratch|root`（`root` 默认 `docs`）：返回文件列表（忽略 `.git`、`node_modules`）与全部五个预置目录的文件计数 `counts`（`docs`/`inputs`/`artifacts`/`scratch`/`root`）。
   - `GET /api/workspaces/{id}/files/content?root=<scope>&path=<相对路径>`：返回文件文本预览（最大 512 KiB，含 `kind`/`mime`/`is_binary`/`line_count`/`truncated`）。
   - `GET /api/workspaces/{id}/files/raw?root=<scope>&path=<相对路径>`：返回原始字节流（带准确 `Content-Type`、`X-Content-Type-Options: nosniff` 与 SVG CSP），用于图片等内联预览。三个接口均拒绝 `..`、绝对路径、反斜杠与越界符号链接（`PATH_ESCAPE`）。
   - `POST /api/pick-files`：body `{"prompt": "<可选提示语>"}`，调用 macOS `osascript` 原生 `choose file` 多选对话框（无浏览器文件上传），返回 `{ "cancelled": bool, "paths": ["/abs/file", ...] }`（仅选文件，支持多选）。
   - `POST /api/workspaces/{id}/inputs/import`：body `{"source_paths": ["/abs/a.pdf", "~/b.png"], "target_dir": "<可选 inputs 内子目录>"}`，把本地文件或目录（支持 `~` 展开）通过 APFS clonefile（失败回退复制）克隆进 `work/inputs/`，**绝不修改源文件**；同名时自动生成 `name-1.ext` 唯一文件名，拒绝符号链接、已在 `inputs/` 内的路径及 `~/.aetherfs` 内部存储（`meta.db`/`cas`）。返回 `{ ws_id, imported: [相对路径...], file_count, target_dir }`。
   - `POST /api/workspaces/{id}/inputs/delete`：body `{"rel_path": "<inputs 内相对路径>"}`，只删除 `work/inputs/` 内指定文件或目录（遇到符号链接只删链接本身，不跟随；拒绝删除 `inputs` 根目录本身或越界路径），返回 `{ ws_id, rel_path, is_dir, removed }`。
   - `POST /api/workspaces/{id}/files/promote-to-docs`：body `{"rel_path": "<artifacts 内相对路径（文件或目录）>", "move_source": false}`（兼容字段 `move`），把 `work/artifacts/` 中的文件或目录沉淀到 `work/docs/` 相同相对路径下（APFS clone + 临时文件原子替换，同名文件会被新版本替换；若目标为同名目录则报错）。`move_source`/`move` 为 `false`（默认）时保留 `artifacts/` 原件（复制），为 `true` 时移动（沉淀后删除 `artifacts/` 原件）。返回 `{ ws_id, source_rel_path, target_rel_path, is_dir, file_count, moved, target_abs_path }`。

### 统一工作流示例

无论是改代码、跨仓联调，还是跑脚本产出文档/数据，都使用同一套 `afs` 流程：`spawn`（自动识别来源并按需 scaffold）→ `status` 查看子仓库 → `run` 在 Seatbelt 沙箱中执行 → `checkpoint` / `diff` 记录与对比（仅忽略已核验的临时区）→ `publish` 发布 `work/artifacts/` 中的交付物 → `afs view code` / `afs ui` 查看代码视图 → `apply` 安全回流。

#### 示例 A：多仓父目录（如 `adc-cross-domain`）

```sh
# 1. 从多仓父目录创建工作区（自动识别嵌套 Git 仓库，--name 默认取目录名 adc-cross-domain）
WS_JSON=$(afs spawn --from ~/adc-cross-domain --env auto --json)
WS_ID=$(echo "$WS_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["workspace"]["ws_id"])')

# 2. 查看检测到的子仓库列表（rel_path、branch、HEAD、dirty 状态）
afs status --ws "$WS_ID"

# 3. 在 Seatbelt 沙箱内运行 Agent 或命令（cwd 为 work/，原始目录与嵌套 .git 不可写）
# 代码可放在 repos/ 下或原有子仓库目录中；已核验临时区内的脚本不会进入 checkpoint/diff
afs run --ws "$WS_ID" --profile codex -- codex "在 repo-a 与 repo-b 中完成接口对齐并提交测试"

# 4. 冻结不可变交付（保留已有提交，未提交改动在私有副本生成候选提交；冻结一次）
DEL_JSON=$(afs delivery create --ws "$WS_ID" --title "cross-repo update" --branch agent/cross-change --commit-message "wip: uncommitted subrepo changes" --json)
DEL_ID=$(echo "$DEL_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["delivery"]["delivery_id"])')

# 5. 预演并生成不可变执行计划（检查所有子仓目标分支不存在、bundle 就绪；不修改任何原仓）
PLAN_JSON=$(afs apply --delivery "$DEL_ID" --dry-run --json)
PLAN_ID=$(echo "$PLAN_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["plan_id"])')

# 6. 人工确认后执行：仅为有改动的子仓在原始仓库创建新本地审阅分支（条件 update-ref，不碰原工作树）
afs apply --delivery "$DEL_ID" --confirm "$PLAN_ID" --json

# 如需查看不可变交付代码视图（不受后续 work/ 修改影响）：
afs view code --delivery "$DEL_ID"
```

回流后逐个检查输出中的 `repo_results`：哪些子仓库 `applied`、领先多少 `commits_ahead`、目标分支 `branch` / `target_branch` 是什么，然后由原仓库负责人分别审查合并。相同 `plan_id` 重复执行 `--confirm` 会返回 `already_applied: true` 而不重复写入。

#### 示例 B：单 Git 仓库或普通文件夹（代码修改 + 产物交付）

```sh
# 1. --from 自动识别单 Git 仓库（需指定版本时也可继续用 --git <repo> --ref <rev>）
WS_JSON=$(afs spawn --from ~/code/myrepo --env auto --json)
WS_ID=$(echo "$WS_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["workspace"]["ws_id"])')

# 2. 沙箱内执行任务，同时把人类可读的说明/报告写入 $AETHERFS_ARTIFACTS（即 work/artifacts/）
afs run --ws "$WS_ID" --profile codex -- codex "完成修改，并将变更说明写入 $AETHERFS_ARTIFACTS/report.md"

# 3. 发布交付物（优先读 work/artifacts/report.md，写入压缩 CAS 并刷新 INDEX.md）
afs publish --ws "$WS_ID" report.md --title "变更报告" --kind doc --summary "本次修改摘要与测试结果" --json

# 4. Checkpoint、分叉试错（如需回滚可用 afs rollback --ws "$WS_ID" --to "$SNAP" --json）
SNAP=$(afs checkpoint --ws "$WS_ID" -m "v1 report ready" --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["snapshot"]["snap_id"])')
afs fork --from "$SNAP" --name myrepo-alt --json

# 5. 冻结交付并确认回流到原仓库新分支（不碰原工作树）；或仅导出补丁 `afs apply --ws "$WS_ID" --patch out.patch`
DEL_ID=$(afs delivery create --ws "$WS_ID" --title "fix myrepo" --commit-message "fix: agent change" --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["delivery"]["delivery_id"])')
PLAN_ID=$(afs apply --delivery "$DEL_ID" --branch aetherfs/myrepo-fix --dry-run --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["plan_id"])')
afs apply --delivery "$DEL_ID" --confirm "$PLAN_ID" --json
```

对于只想交付 `artifacts/` 已发布文件的场景，可在冻结交付时用 `--target` 走目录模式（同样先 `--dry-run` 拿 `plan_id` 再 `--confirm`，绝不覆盖已存在文件）：

```sh
DEL_ID=$(afs delivery create --ws "$WS_ID" --title "deliver files" --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["delivery"]["delivery_id"])')
PLAN_ID=$(afs apply --delivery "$DEL_ID" --target /path/to/new-review-dir --dry-run --json | python3 -c 'import sys,json; print(json.load(sys.stdin)["plan_id"])')
afs apply --delivery "$DEL_ID" --confirm "$PLAN_ID" --json
```

以及用 `afs view code` / `afs ui` 查看交付物与代码：

```sh
WS_JSON=$(afs spawn --name standard-task --json)
WS_ID=$(echo "$WS_JSON" | python3 -c 'import sys,json; print(json.load(sys.stdin)["workspace"]["ws_id"])')
cat ~/.aetherfs/workspaces/"$WS_ID"/INDEX.md
afs view code --ws "$WS_ID" --open
afs ui --port 4739
```

不用的工作区可先 `afs dehydrate --ws "$WS_ID" --json`（保留最终快照并回收 `work/` 空间），需要继续时用 `afs rehydrate --ws "$WS_ID" --json` 恢复；定期用 `afs gc --json` 预览、`afs gc --apply --json` 执行垃圾回收。

## 安全模型与边界说明

1. **Seatbelt 写隔离（不是完全断网/读隔离）**
   - `afs run` 使用 `/usr/bin/sandbox-exec` 启动子进程。SBPL 策略默认允许读和执行（`allow default`），全局拒绝写（`deny file-write*`），只放行 `work/`、`outputs/`、`tmp/`（`--isolated-home` 时另放行 `.agent-home`）与 `/dev/null` 等设备。
   - 原仓库目录、原始 `.git`、全局 `$AETHERFS_HOME/cas`、`env`、`bases`、`journals`、`meta.db` 均在策略末尾列入 `deny_write` 硬拒绝（Apple Seatbelt 最后匹配规则生效），即使后续传入 `--allow-write` 或命中 profile 放行规则也无法覆盖。
   - 非隔离 HOME 下，`--profile codex` 会放行 `~/.codex` 和 `~/Library/Caches/com.openai.codex`，`--profile claude` 会放行 `~/.claude` 与 `~/.claude.json`（含 `.claude.json.*` 原子临时文件）。如果需要更强的 HOME 隔离，请加 `--isolated-home`（代价是子进程看不到原 `~/.codex` 登录态与配置）。
   - 注意：沙箱主要保证**文件系统写隔离**与防止篡改源头，不是网络沙箱或机密性读取隔离；运行不可信代码时仍需结合外层网络/权限策略。

2. **`.git` 的 COW 隔离与 git fetch 安全回流（含多仓）**
   - 单 Git 仓库工作区（`spawn --git` 或 `spawn --from <git-repo>`）拥有完整的根 `.git`；多仓父目录工作区（`spawn --from <parent-dir>`）保留各子仓库自己的嵌套 `.git`。所有 commit、checkout、GC 都只发生在工作区内；原始目录中的 `.git` 对沙箱内进程不可写。
   - `afs apply --delivery <ID> --confirm <PLAN_ID>` 先导入并核验所有候选，再逐仓条件创建审阅分支。不自动执行 checkout、merge 或 push。
   - 目标身份变化、分支已存在、bundle 校验失败时拒绝执行。多仓写入采用日志与条件补偿，无法提供跨仓瞬时原子性。

3. **APFS 与跨卷限制**
   - 依赖 APFS `clonefile`，`$AETHERFS_HOME` 与 `--git` / `--from <dir>` 源目录必须在同一个 APFS 卷上，否则返回策略拒绝 `CROSS_VOLUME`。
   - CAS blob 以只读方式存储。热快照优先使用 COW，CAS 分配量与工作树可能共享物理块，不应简单相加；`afs gc` 默认是 dry-run，只有 `--apply` 才真正删除数据。

4. **托管运行代理的最小权限边界**
   - 沙箱内子进程对 `<ws>/tmp/` 下的托管 socket 只有 6 个白名单操作权限，无法通过 socket 触发回流、GC、删除、脱水或执行任意宿主命令；token 仅存在于当前 `afs run` 子进程环境变量中，退出即销毁。
   - 非托管方式直接打开工作区目录的桌面 Agent 不具备 `AETHERFS_HOST_SOCK`/`AETHERFS_HOST_TOKEN`，`managed` 显示为 `false`。

## Agent 集成

[AFS Skill](skills/aetherfs/SKILL.md) 供 Codex、Claude Code、DeepSeek Harness、Antigravity 等能调用本机命令的助手使用。安装时保留整个 `skills/aetherfs/` 目录，入口按任务引用 `references/` 下的说明。无需常驻 MCP 服务。

通过 Magpie 部署时，给指定的助手分发整个 `skills/aetherfs/`，并把 [启动核对规则](skills/afs-workspace-instructions.md) 作为单独的指令集投递给相同目标。保持其他助手的选择不变。更新后重新打开会话，使用同一条 `whereami` 命令复验。

### 核对当前工作区

```sh
afs whereami --json --json-errors
afs whereami --expect "$WS" --json --json-errors
afs context --ws "$WS" --json
```

`WS` 是任务交接或用户明确指定的完整工作区编号。首次进入、续聊和切换任务时先核对。以当前探测结果直接充当预期编号无法发现错区。

- 命令解析当前物理路径，只识别已登记且活动的 `work/` 目录及其子目录。支持快捷链接、嵌套仓库、`--home` 和 `AETHERFS_HOME`。普通目录返回 `inside: false`，不会创建 AFS 数据目录，也不会猜测唯一的工作区。
- 在工作区内返回 `inside`、`ws_id`、`name`、`project_id`、`project_name`、`work_dir`、`cwd`、`relative_path`、`head_snapshot_id`、`managed`、`managed_writer_active`。不遍历仓库、素材或文件内容。
- `--expect`（别名 `--ws`）仅用于断言。编号、目录或托管身份冲突时以退出码 3 返回 `WORKSPACE_MISMATCH`。停止写入，重新打开目标工作区并复核。探测只检查调用时的目录，不会改变桌面应用的目录或限制后续写入。
- `managed` 表示本次调用通过已认证的托管会话。`managed_writer_active` 为真且 `managed` 为假时，已有其他托管写者。工作区的命名与会话标题可以相同，仍需核对实际编号。

## 开发与验证

```sh
cargo check --workspace
cargo test --workspace --release --locked --no-fail-fast
node tools/verify-rc.mjs target/release/afs
node tools/verify-ui.cjs target/release/afs
node tools/verify-ui.cjs target/release/afs --template-repos
node tools/verify-ui.cjs target/release/afs --workbench
node tools/verify-ui.cjs target/release/afs --identities
python3 tools/verify-scale.py target/release/afs
```

浏览器验收需要可由 Node.js 加载的 Playwright 和本机 Chromium。规模测试使用 10,000 个小文件、10 个工作区、跨区并发存档和 100,000 个合成依赖文件。可用 `--scenario repeat`、`parallel`、`deps` 分别运行。

## License 与致谢

本项目基于 [MIT License](LICENSE) 开源。

架构设计灵感部分来自 `assistant-ui/riftri`(https://github.com/assistant-ui/riftri)关于 Agent 工作区隔离与快照的思路，在此致谢；AetherFS 的实现（APFS COW、压缩 CAS、Seatbelt 沙箱与 `afs` 工具链）为独立编写。
