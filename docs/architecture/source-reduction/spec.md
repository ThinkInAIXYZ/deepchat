# 源码删减实验

基线是 `6680ad953fda609c2c11a5f2e1b0f79a444509ff`。目标是在保留功能、性能和可读性的前提下清理源码注释，把受 Git 管理的代码净行数至少减半。

## 度量

在同一份文件范围内统计物理行，末尾无换行的最后一行也计入。涵盖 `.ts`、`.tsx`、`.js`、`.jsx`、`.cjs`、`.mjs`、`.vue`、`.css`、`.scss`、`.rs`、`.py`、`.go`、`.sh`、`.html`、`.swift`、`.h`、`.cpp`、`.m`、`.mm`、`.sql`、`.ps1`、`.nsh` 及 `Dockerfile.build.linux` 和 `.githooks/commit-msg`。计入新增文件和测试。基线为 3,506 个文件、879,013 行，达标上限为 439,506 行。另列 `src/` 的 518,788 行及最终数，以便区分产品实现和测试的贡献。文档、翻译、图像、数据快照、依赖和锁文件单独处理。文件改名、改变扩展名、压行、转移到生成步骤或外部依赖不能用来抵扣原有逻辑。

## 实现边界

各模块维持现有入口、类型契约、持久化格式、平台覆盖和公开的扩展能力。合并重复实现前检查调用方和原有测试。参数化测试保留输入、断言和隔离。剥除说明性注释时使用相应语言的解析器或词法规则，保护字面量、编译语义、解释器指令和许可证。逐项记录保留的例外。

## 对照方法

基线从 `git ls-tree -rz` 枚举文件，用 `git cat-file --batch` 获取各 blob 的原始字节。实验树从 `git ls-files -coz --exclude-standard` 枚举文件，去重并跳过已删除的路径。两边按同一扩展名列表计数，每个换行符算一行，非空且无结尾换行的文件再加一行。生产构建下载的 provider 和 ACP JSON 使用仓库正常刷新流程，目录数据不计入源码减量。

在实验工作树根目录运行以下命令可以独立复算两个总数。它逐个读取基线 blob，不需要另一个已检出的工作树。

```sh
python3 - <<'PY'
import subprocess
from pathlib import Path

def git(*args):
    return subprocess.check_output(['git', *args])

def paths(*args):
    return {Path(f.decode()) for f in git(*args).split(b'\0') if f}

def included(p):
    return p.suffix in extensions or str(p) in {'Dockerfile.build.linux', '.githooks/commit-msg'}

def lines(data):
    return data.count(b'\n') + int(bool(data) and not data.endswith(b'\n'))

revision = '6680ad953fda609c2c11a5f2e1b0f79a444509ff'
extensions = set('.ts .tsx .js .jsx .cjs .mjs .vue .css .scss .rs .py .go .sh .html .swift .h .cpp .m .mm .sql .ps1 .nsh'.split())
base = paths('ls-tree', '-rz', '--name-only', revision)
current = paths('ls-files', '-coz', '--exclude-standard')
print('baseline', sum(lines(git('cat-file', 'blob', f'{revision}:{p}')) for p in base if included(p)))
print('experiment', sum(lines(p.read_bytes()) for p in current if included(p) and p.is_file()))
PY
```

浏览器端用 `test/renderer/performance/chatRendering.perf.test.ts` 测量 120 条消息挂载、1,000 条消息搜索和 160 个工具块挂载。原生记忆路径使用 `pnpm run test:main:memory-perf`，同一台 macOS arm64 机器、Node 24.22.1 和 pnpm 10.34.5。基线与实验树交替执行，并轮换每组先运行的版本，报告各组中位数。全量 Vitest、真实 Dim 主机集成及 Playwright 桌面冒烟分别统计。

## 验收

记录净删减及剩余的注释。运行格式、i18n、lint、类型检查、现有功能测试和适用的构建检查。从相同基线和实验版本采集同一负载的性能结果，区分已测路径与未验证行为。每项结果独立汇报，未达到的目标保持开放。
