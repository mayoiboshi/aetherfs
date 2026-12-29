# AetherFS 2.0.0-rc.4

macOS arm64 · 本机 APFS · 当前源码使用 SQLite schema 7

本轮修改为本地源码，未发布新的安装包。`8af36ec` 对应的旧版程序使用 schema 3。首次打开非空旧库会写入备份并升级，切勿混用两个版本。先按下方流程演练完整回退。旧依赖底座必须用独立可信的原始依赖树重新运行相同的 `afs env build` 完成校验。没有可验证的原始内容时保留旧版本和完整副本。

本地候选版适用于个人或小范围试点，建议从可恢复的项目副本开始。保留原始项目、独立备份和原版程序。未做开发者证书签名、公证、外部发布或生产数据迁移。不要把唯一一份工作数据放进候选版。

## 验证与启动

候选文件名包含版本号、构建配置、目标数据结构、提交和源码摘要前缀。将同一构建的两个压缩包和外部 SHA256SUMS 放在一个新目录里。在该目录核对摘要并解压到一个新位置。目录一经初始化请勿搬移。

```bash
set -- AetherFS-*-stable-schema*-SHA256SUMS
[ "$#" -eq 1 ] && [ -f "$1" ] || exit 1
package="${1%-SHA256SUMS}"
shasum -a 256 -c "$1" || exit 1
mkdir AetherFS-install || exit 1
tar -xzf "$package-macos-arm64.tar.gz" -C AetherFS-install || exit 1
cd "AetherFS-install/$package" || exit 1
shasum -a 256 -c SHA256SUMS
./bin/afs --version
./bin/afs version --json
./bin/afs-rc status --json
```

- 双击 `打开工作台.command` 体验三仓示例。也可以用 `./scripts/start-trial-ui.sh` 启动，`./scripts/stop-trial-ui.sh` 停止。仅使用 `trial-home/` 和 `demo-origin/`。默认端口 4742，冲突时自动换端口。
- 试自己的副本用 `./bin/afs-rc`，独立数据目录为 `rc-home/`。运行 `./bin/afs-rc ui --port 0` 后使用终端打印的私有链接，在终端按 Ctrl+C 停止。不要分享带访问令牌的链接。
- 普通用户始终使用上述入口。直接运行 `libexec/afs` 可能访问默认数据目录。
- `apply --delivery ... --dry-run` 先生成计划，核实文件、目标路径和分支后才确认。确认操作会写入指定目标。回退本地数据目录不会撤销已导出文件或已建立的 Git 分支。 预演后会核对候选 Git 包的完整内容，旧 Git 计划缺少摘要或报目标变化时请重新预演。

## 数据安全与兼容性

- 只有 AFS 登记且对象身份仍匹配的顶层 `scratch/` 才作为临时区。新登记采用卷 UUID、文件号和创建时间。临时内容在脱水、回滚或派生后不会保留。原有同名路径和归属不明的目录按普通数据保留。旧快照无法证明曾保存当前用户的同名路径时，回滚会拒绝覆盖。
- 同区托管写者独占，检查点可在运行中保存。并发封版在同一工作区依次进行。繁忙超时后待前一请求结束再重试。Agent 运行时可封版，涉及替换目录的操作需等待。外部编辑器不受托管锁约束，脱水或回滚前先停止外部写入、关闭相关文件并保存检查点。
- 空间不足时停止写入并在卷上释放无关空间。保留整个数据目录的副本，运行同一入口的 `repair --json` 并查看 `errors` 和 `warnings`，再检查 `status --json`。如有未决日志、损坏记录或隔离文件，先核对内容，不要删除 `quarantine/` 或强行 GC。 中断时若保留了未提交的新目录，修复报告会说明位置。`quarantine/*.uncommitted` 保留至人工核对，GC 会跳过它。
- 普通文件保存内容、权限和修改时间。未承诺保留 xattr、ACL、硬链接关系、特殊文件、非 UTF-8 路径或外部 Git 对象库。请勿对数据库、虚拟机镜像等持续写入的数据直接使用。APFS 共享块随写入变化，逻辑字节数和去重对象数不等于实测物理节省。
- 未验证整机断电、跨卷与大规模长期运行。请勿混用版本或把独立试点目录当成唯一备份。源码构建需要 Rust 1.88 或以上、锁定依赖、Git，验收脚本还需要 Node.js 与 macOS 命令行工具。

## 删除与恢复

- 删除前用 `afs remove --ws <ID> --dry-run --json` 查看本区风险。检查包含来源文件、Git 的分支与暂存栈、配置、忽略项和本区历史。仅有 URL 或内置镜像时，程序无法核实外部仓库，可能保守拒绝。请先验证独立保留的副本。扫描不完整或操作未决时请先处理原因。
- 项目默认仅解除分组。需要连同工作区删除时，请先使用 `afs project delete <ID> --delete-workspaces --dry-run --json` 核实成员和仓库登记。`afs project deletions --pending --json` 查看尚未完成的批次及每项相对位置。`committed` 代表登记事务的结果，清理仍有可能待续。
- 历史页可恢复回滚前版本。命令行可通过 `afs rollback --ws <ID> --history --json` 查看保护点、实际提交状态和冲突副本。恢复前停止编辑器与其他写入者。AFS 会复查目录，但无法阻止进程通过早已打开的文件句柄继续写入。
- `afs repair` 报告未解决的错误时退出 3。若同时使用 `--json-errors`，请检查 `REPAIR_INCOMPLETE` 和报告中的 `errors`。保留提示的冲突路径，先核对内容再重试。

## 构建与兼容性

`afs --version` 仍提供简短版本号。`afs version --json` 可只读检查版本、提交、源码摘要、运行配置、数据库结构和可升级范围。`--build-only` 跳过数据目录。工作台设置显示同一组信息。源码摘要针对 Cargo 清单、锁文件、各 crate 源码及静态资源。试用包的 `BUILD.json` 记录构建身份，归档校验清单覆盖全部分发文件。复制的源码缺少可核实的提交时以摘要为准。

本版本直接读取结构 7。打开旧库前先保留旧程序和整库副本。通过 `python3 tools/verify-upgrade.py <新程序> <结构3程序> <结构5程序> [结构6程序]` 可在临时目录演练升级、旧版拒绝、原路径恢复和升级后新工作保留。结构 4 在脚本中由结构 5 的空素材库样本合成，恢复后由结构 5 程序验证。

## 存储标识迁移

先按下文完成整库备份。升级前可用 `afs version --json` 只读核对程序与数据库版本。首次使用新版打开旧库时会升级结构版本，以阻止旧程序误读新标识。结构升级不扫描素材，也不改变已有绑定。

在宿主机预览已升级库中的登记。`--ws` 仅涉及本区已挂载的素材和本区临时目录。`--project` 只检查指定项目的全部共享素材，包括未挂载项，不更新任何工作区的临时目录。也可在工作台的工作区设置或项目素材库中核对。

```sh
afs repair --identities --ws "$WS" --dry-run --json
afs repair --identities --project "$PROJECT" --dry-run --json
```

检查 `assets`、`verification_bytes` 和 `scratch`。预览不会读游戏文件。确认已核对范围、工作区托管写入已结束后，将该次返回的 `confirmation` 用于同一范围。例如工作区可执行 `afs repair --identities --ws "$WS" --confirm "$CONFIRMATION" --json`。无需更新时不会返回有效确认值。

- 共享素材逐项核对规范路径、对象类型、只读权限、原文件号、创建时间、完整摘要、文件数和逻辑大小。工作区范围还会核对挂载入口。确认后同一素材在整个项目内继续使用原 ID。所有候选通过才在一个事务内更新登记。
- 设备号变化的 `scratch/` 必须有原始托管登记、同一工作区当前存档的托管记录以及一致的文件号和创建时间。`preserve_as_data` 表示证据不足，保留为普通数据。不能根据目录名或素材校验结果把它改为临时区。确认本身不会清空临时文件。
- 目录被替换、卷 UUID 改变、权限异常或内容不符时，停止并核对备份。仅在可信的完整离线副本恢复后使用 `asset verify --rebind`，不要用它替代设备号迁移。修复后重新检查 `afs status --ws "$WS" --json`、差异和需要保存的工作。
- `python3 tools/verify-remount.py <新程序> <结构5程序> <结构6程序>` 只在 macOS 上创建和挂载两个临时 APFS 映像，验证真实的设备号变化、二次挂载、存档、素材引用和历史派生。

## 升级前的离线副本

rc.4 不改变数据库结构 7。新命令直接只读检查已经停写的结构 5–7 数据目录。预览和确认均在初始化或迁移数据库前执行。先停掉使用源库的工作台、Agent 和外部写入者，保留配套旧程序和服务配置。确认已正常关闭 SQLite。遇到 WAL 或日志拒绝时用匹配的旧版完成正常关库，切勿手动删除数据库旁的文件。

在原目录之外的同一 APFS 卷上指定尚不存在的目标。下例使用隔离演练目录。仅示范预览。

```sh
afs --home ./test-home storage backup --destination ./before-upgrade --dry-run --json
afs --home ./test-home storage backup --destination ./complete --full --dry-run --json
```

1. 默认方案只提议排除已核实工作区的托管 `work/scratch/` 和 `tmp/build-cache/` 的内容，目录保留。查看每个工作区的 `decision`、`excluded` 和 `excluded_bytes`。不确定的标识、非活动工作区、发现的临时依赖、未完成扫描、嵌套 Git 元数据或 `.afs-keep` 均使该区临时内容保留。静态检查不能证明可重建。逐区确认排除内容已可重建，对仍需保留的工作区重复传 `--keep-temporary WS_ID` 并重新预览。无法完成核实时用 `--full` 完整保留。
2. 经授权后将同一命令的 `--dry-run` 换为 `--confirm "$CONFIRMATION"`。命令先在目标父目录暂存，核对源目录变化、保留树的元数据、数据库摘要、可读性及外键，再以不覆盖方式发布 `home/` 和 `backup.json`。源目录不删文件。封存回执、原程序和配置。该副本同盘共享数据块，另行准备异盘灾备。它不保证保留所有目录的扩展属性、ACL 或硬链接关系。
3. 回退时停写，单独保留当前整库及新版工作。将配套旧程序与副本 `home/` 恢复到原路径。核对 HEAD、挂载、成果和冷构建。恢复期间不得从备份目录直接启动服务。已排除的缓存不能从此副本找回。
4. 恢复造成新文件标识时，先确认程序与库结构兼容。已有旧设备号变化走[存储标识迁移](#存储标识迁移)。对确认来自该备份、当前 HEAD 明确托管、恢复后为空的替换目录，可在支持新命令的兼容版本上预览 `afs storage restore-scratch --ws "$WS" --dry-run --json`。验证来源后单独授权，改为 `--confirm "$CONFIRMATION"`。注册只更新这一条空目录标识。非空目录、未托管路径或有矛盾记录的目录仍保留为普通数据。不要为通过检查而腾空目录。旧库回退时不要仅为注册而运行会升级结构的程序。

用 `python3 tools/verify-storage.py ./new-afs ./previous-afs` 在全新的临时目录做备份、旧版本原路径恢复与无缓存重建演练。

## 已有数据的升级演练与回退

本包默认采用并行安装。原版与原数据均无需更改。停用示例或空白实例后，继续使用原安装即可。试点期间的新增成果需单独保留。

以下仅供有意迁移已有独立实例时使用。首次验证应使用完全独立的测试来源及数据目录。生产来源的绝对路径可能记录在元数据中，单独复制数据库无法隔离回流。

1. 关闭该数据目录的所有 UI、CLI、Agent 和外部写入者。记录原程序版本、绝对路径、工作区 HEAD 与重要文件摘要。按上方流程创建经核实的离线副本，保留工作区、Git 对象、依赖、CAS、日志和交付包。旧结构或无法确认排除项时完整复制整个目录。将备份放在另一个新目录并校验可读取。
2. 仅在明确指定测试目录后运行新程序，如 `./libexec/afs --home "$TEST_HOME" status --json`。先确认 TEST_HOME 为预期的非空绝对路径。非空旧库自动备份至 `backups/meta-v<版本>-<时间>-<PID>.db` 后事务迁移。该文件只含元数据。新版本会拒绝打开更高 schema 的数据库。
3. 核对工作区、快照、交付和文件内容，在测试副本中完成一次封版与恢复。未经核对不要确认回流或执行 GC。需要回退时先停止所有新进程，将升级后的整个目录移至另一个未占用位置，保留升级后的新工作。把离线备份恢复到原绝对路径，用原版程序核对历史 HEAD、文件摘要和工作区状态。禁止用旧版直接打开升级后的库。

## 从源码复验

在源码根目录运行。离线构建需事先备齐 Cargo.lock 中的依赖。脚本在临时目录里建立新实例，空间故障测试会创建、挂载并卸载一个 96 MiB 的一次性 APFS 镜像。

```bash
export RUSTFLAGS='-D warnings'
cargo test --release --locked --offline --workspace --no-fail-fast
cargo build --release --locked --offline
node tools/verify-rc.mjs target/release/afs
python3 tools/verify-build.py
node tools/verify-retention.mjs target/release/afs
node tools/verify-ui.cjs target/release/afs --protection --alias
bash tools/verify-space.sh target/release/afs
bash tools/package-rc.sh /tmp/afs-fresh-release
node tools/verify-trial.mjs /tmp/afs-fresh-release/AetherFS-*-macos-arm64.tar.gz
```

仅检查待打包目录时，可给 `bash tools/package-rc.sh` 的新输出路径追加 `--stage-only`，不会生成归档。`node tools/verify-trial.mjs` 接受试用目录或归档。

完整演练使用 `node tools/verify-rc.mjs target/release/afs /path/to/previous-v2-afs /path/to/repo-a /path/to/repo-b /path/to/repo-c`。旧程序须为 schema 2、3、4 或 5 的原始可执行文件，传 `-` 可略过升级演练。提供三个干净、受信任且独立的本地 Git 仓库。脚本仅读取原目录并在副本中演练，最终核对三个来源的完整文件摘要。

## 共享素材验收与恢复

- `node tools/verify-ui.cjs target/release/afs --assets --alias` 使用独立数据目录验证两区挂载、卸载、删除保护、存档和项目设置。附加 `--webkit` 复测 WebKit。
- `python3 tools/verify-scale.py target/release/afs --scenario assets` 导入 10,001 个测试文件，5 个工作区保存 20 次。子目录不可读时存档仍须成功，内容库新增对象须为零。
- `bash tools/verify-space.sh target/release/afs` 在独立小卷验证跨卷素材导入、写满恢复和回滚。
- 从 schema 4 升级后，已有本区文件保持原样。请随整个数据目录离线备份 `assets/`。原路径还原后，若根对象标识变化，使用 `afs asset verify --project "$PROJECT" "$ASSET" --rebind` 校验可信备份并重新关联。勿将其他版本的同名游戏替换到库中。

## DeepSeek Harness 桌面启动验收

`node tools/verify-ui.cjs target/release/afs --harness --alias` 检查两个独立工作区、精确路径、拒绝剪贴板权限、未安装及重新检测。附加 `--webkit` 可复测 WebKit。测试会模拟桌面唤起和剪贴板，不会发送任务。实际启动使用宿主命令 `afs dsh --ws "$WS"`。核对窗口和所打印的路径，在应用内选择该目录。

## 交付状态验收

执行 `node tools/verify-ui.cjs target/release/afs --delivery --alias`，追加 `--webkit` 可使用 WebKit 复测。测试创建独立本地仓库，实际执行预检、交付、合并与目录导出，覆盖改名分支、切换版本、失败重试、部分合并、窄屏和中英文深浅色。已存在的应用数据不需要迁移。
