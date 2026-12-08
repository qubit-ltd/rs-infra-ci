# rs-infra-ci

[![Rust CI](https://github.com/qubit-ltd/rs-infra-ci/actions/workflows/ci.yml/badge.svg)](https://github.com/qubit-ltd/rs-infra-ci/actions/workflows/ci.yml)
[![Coverage](https://img.shields.io/endpoint?url=https://qubit-ltd.github.io/rs-infra-ci/coverage-badge.json)](https://qubit-ltd.github.io/rs-infra-ci/coverage/)
[![Crates.io](https://img.shields.io/crates/v/qubit-infra-ci.svg?color=blue)](https://crates.io/crates/qubit-infra-ci)
[![Rust](https://img.shields.io/badge/rust-1.94+-blue.svg?logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue.svg)](LICENSE)
[![English Document](https://img.shields.io/badge/Document-English-blue.svg)](README.md)

根据项目本地 CI 配置编排相互独立的 Rust 基础设施工具。

## 安装

```bash
cargo install --git https://github.com/qubit-ltd/rs-infra-ci.git --locked qubit-infra-ci
```

## 快速开始

在 Rust 项目根目录查看命令帮助：

```bash
cargo run --manifest-path /path/to/rs-infra-ci/Cargo.toml -- --help
```

项目的 `.infra` 配置仍然是行为的唯一来源。使用工具前运行 `./update-infra.sh`，安装由 `rs-infra-tools` 管理的公共配置 `.infra/tools/defaults.toml`。任务清单和项目专属参数仍放在 `.infra/ci/ci.toml`。

## 工作流契约

例如，一个 crate 需要测试最小 feature 集，并在打包前运行自己的集成检查。
本地与 GitHub Actions 可以使用同一入口：

```bash
rs-infra-ci --project /path/to/project plan
rs-infra-ci --project /path/to/project check
```

未指定任务列表时，按以下顺序执行：`style`、`clippy`、`coverage-cfg-clippy`、
`verify`、`feature-matrix`、`project-hook`、`package`、`coverage`、`audit`。
任一步失败都会停止后续任务。缺少矩阵或 hook、未开启 coverage cfg Clippy 时会
明确报告跳过。显式任务列表会替换默认列表；`--only` 按指定顺序执行已启用的任务。

在使用此工具的项目中配置 `.infra/ci/ci.toml`：

```toml
tasks = ["style", "clippy", "coverage-cfg-clippy", "verify", "feature-matrix",
         "project-hook", "package", "coverage", "audit"]

[local]
coverage_cfg_clippy = false
# CI 必须使用最新漏洞库、不允许缓存回退时，设为 false。
audit_cached_fallback = true
matrix = ".infra/ci/cargo-matrix.json"
matrix_jobs = 8
hook = "project-ci-check.sh"
# 项目启用相应配置时，将高级任务加入 `tasks`。
fuzz_mode = "smoke"
fuzz_seconds_per_target = 10
fuzz_max_len = 4096
# 可选：在已启用的 fuzz suite 前运行项目脚本。
# fuzz_preflight = ".infra/project-fuzz-check.sh"
```

设置 `fuzz_preflight` 后，项目相对路径必须指向可执行的普通文件。
`plan` 和 `check` 都会将它排在 fuzz 验证器之前，包括通过 `--only` 选择 fuzz
时；预检失败会停止验证器。默认不设置此项；`fuzz_mode = "disabled"` 时会同时
跳过预检和 fuzz 执行。

Linux smoke 检查一次构建全部 fuzz target，默认最多使用八个槽位，并受
可用 CPU 数量限制。可通过 `[local].fuzz_jobs` 或
`./.infra/bin/ci-check.sh --fuzz-jobs N` 覆盖槽位数。依赖 Cargo 运行环境或
共享可写 fixture 的 target 可设为 `0`，继续使用串行 `cargo fuzz run`。
每个 target 的运行时限保持原样，其他平台继续使用串行 Cargo 执行。

任务表中相邻的 `miri`、`coverage` 和 `audit` 默认并行。各活动任务使用独立的
Cargo 构建和临时目录，并分摊 Cargo 和测试线程的 CPU 预算。任务共享同一个
checkout。如果测试或工具要写入共享 fixture，或者依赖串行顺序，可设置
`[local].parallel_verification = false`。缺少锁文件、覆盖率组的锁文件检查失败或
仅有一个可用 CPU 时，自动串行执行。组外任务保持配置顺序，整组成功后才执行下一项。

公共的 `.infra/tools/defaults.toml` 提供 `build_toolchain`、`clippy_toolchain`、
`nightly_toolchain` 和 `fuzz_version`。迁移期间，项目中保留相同的旧值仍可运行；
不同值会校验失败。文件路径相对于项目根目录。未知的 `[local]` 配置项或无效配置
会在执行前报错。选项来自 `.infra`，不读取旧的 `RS_CI_*` 或
`RUN_COVERAGE_CFG_CLIPPY` 环境变量。

| 任务 | 实际行为 |
| --- | --- |
| `style` | `rs-infra-style check` |
| `clippy` | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `coverage-cfg-clippy` | 重复同一 Clippy 检查，仅对子进程设置 `RUSTFLAGS="--cfg coverage"` 并移除继承的 `CARGO_ENCODED_RUSTFLAGS`；默认关闭 |
| `verify` | 依次调用 `rs-infra-verify lock check` 和 build、test、doc、package suite；若显式选择了 `package`，打包仅在该任务的位置执行 |
| `strict-doc` | 使用 `RUSTDOCFLAGS="-D warnings -D missing-docs"` 执行 verifier 的 doc suite；同时选中时会替代 `verify` 中普通 doc 检查 |
| `readme` | `rs-infra-verify run --suite readme` |
| `release-build` | 使用 `build_toolchain` 执行 `cargo build --release --verbose` |
| `feature-matrix` | 按本机槽位执行 feature 检查，每档内部保持命令顺序 |
| `project-hook` | 在项目根目录运行指定的普通可执行文件；不存在则跳过，文件无效或非零退出则失败；Windows 使用 Bash |
| `miri` | 安装指定 nightly 的 Miri/rust-src 组件，运行 `miri setup`，再执行已配置的 Miri suite |
| `address-sanitizer` | 安装指定 nightly 的 rust-src 组件，再执行已配置的 AddressSanitizer suite |
| `fuzz` | 确保安装固定版本 cargo-fuzz，再按配置的模式及限制运行 fuzz suite；`disabled` 会跳过安装和执行 |
| `loom` | 使用 `RUSTFLAGS="--cfg loom"` 执行已配置的 release Loom 模型 |
| `package` | `rs-infra-verify run --suite package` |
| `coverage` | `rs-infra-coverage collect`，不再仅调用配置检查 `check` |
| `audit` | `cargo audit`；仅识别到漏洞库获取错误时才允许用 `--no-fetch --stale` 重试一次；漏洞或重试失败均阻断 CI |
| `pages` / `dependency` | 显式开启：`rs-infra-pages build` / `rs-infra-dependency check` |
| `platform` | 显式开启：`rs-infra-platform --project <path> check`；使用 `.infra/platform/platform.toml` 配置；将 `RS_INFRA_PLATFORM_CLEANUP` 透传给平台工具 |

使用 `.infra/ci/cargo-matrix.json` 配置 feature 和依赖兼容性检查：

```json
{
  "version": 1,
  "checks": [
    {"name": "minimal", "commands": ["check", "test", "clippy"], "defaultFeatures": false},
    {"name": "all", "commands": ["test", "doc", "doc-test"], "allFeatures": true}
  ]
}
```

支持 `check`、`build`、`test`、`doc`、`doc-test` 和 `clippy`。
`features` 指定 feature，`packages` 指定 workspace 中的包；`packages` 一旦出现
就不能为空，省略时使用 `--workspace`。`allFeatures` 不能与指定 feature 或
`defaultFeatures: false` 同时使用。矩阵 Clippy 带有 `--all-targets -- -D warnings`，
文档检查设置 `RUSTDOCFLAGS="-D warnings"`，文档测试调用 `cargo test --doc`。
项目有效 CI 任务包含全量 `clippy` 任务时，本地执行和 GitHub 矩阵计划会跳过
矩阵 Clippy；未启用全量任务时，仍按矩阵配置运行。此判断使用完整任务配置，
也适用于 `--only=feature-matrix` 和直接执行 `matrix` 命令。

单个检查可以设置 `"dependency": {"name": "example", "resolution": "precise",
"version": "1.2.3"}`，或 `"dependency": {"name": "example", "resolution": "latest"}`。
工具先更新依赖，验证只解析到一个版本（`precise` 还要求版本完全匹配），再以
`--locked` 执行检查。每次依赖检查结束后恢复原 Cargo.lock，命令失败也会恢复；
原先不存在锁文件时会删除本次生成的锁文件。进程被强制终止时可能无法恢复，
修改锁文件的命令应独占 checkout。

本机 feature 矩阵默认使用八个槽位。可以在 `.infra/ci/ci.toml` 中配置
`[local].matrix_jobs`，也可用 `./.infra/bin/ci-check.sh --matrix-jobs 8`
覆盖单次执行（直接调用为 `rs-infra-ci --project . --matrix-jobs 8 check`）。
设为 1 时串行。并行档使用 `--locked`，每个槽位复用自己的 target 目录，
Cargo 和测试线程默认预算分摊给活动槽。包含依赖切换或 `"parallel": false`
的档独占执行。对写入共享 checkout 路径或依赖独占测试资源的档，应显式关闭并行。
没有锁文件的项目串行执行。

可复用的 `github-ci.yml` 默认先校验这份配置，再为每个检查创建独立的
GitHub Actions job。默认最多同时运行八项，某项失败后其他项继续完成。项目可用
`feature-matrix-enabled: false` 关闭矩阵，或通过
`feature-matrix-max-parallel` 调整正整数并行上限。启用
`feature-matrix-prefetch: true` 时，规划 job 只获取一次锁定的依赖，并通过
本次工作流的 artifact 将 Cargo 下载内容交给各矩阵 job。GitHub 上的其他
job 矩阵也各自最多同时运行八个 job。feature 矩阵配置缺失或为空时不创建
矩阵 job；配置无效时规划失败，Pages 也不会部署。

可以在本地查看生成的 GitHub 矩阵，或只运行其中一项：

```bash
rs-infra-ci --project . matrix plan --output /tmp/feature-matrix.json
rs-infra-ci --project . matrix run --check minimal
```

省略 `--output` 时，`matrix plan` 把 JSON 写到标准输出。超过 GitHub Actions
的 256 项矩阵上限会报错。`matrix run` 在选中指定项前仍校验整份配置。本地的
`check --only=feature-matrix` 继续按顺序执行全部检查。

迁移脚本运行 `rs-infra-ci --project . plan` 可以查看完整 job 计划。
存在各职责目录下的 `tool.toml` 文件（例如 `.infra/ci/tool.toml`）时，计划还会输出每个选中工具的固定 revision
安装命令：

```toml
[rs-infra-style]
source = "https://github.com/qubit-ltd/rs-infra-style.git"
revision = "0123456789abcdef0123456789abcdef01234567"
binary = "rs-infra-style"
package = "qubit-infra-style"
```

工具 revision 必须是完整 Git SHA。安装使用带 `--rev` 和 `--locked` 的
`cargo install --git`。工具调用独立的 rs-infra-* 二进制、Cargo 和项目自有 hook，
不加载旧 rs-ci 运行时。`RS_INFRA_BIN_DIR` 仅用于定位基础设施二进制，Cargo 从
PATH 查找。完整默认流程需要预先安装 Cargo、Clippy、cargo-audit、所选基础设施
工具及覆盖率工具要求的组件。本工具输出安装计划，不自动安装这些工具。

Rust API 的 `jobs()` 返回静态模板；`workflow()` 根据项目配置展开命令，供
`plan` 与 `check` 共同使用。`CommandSpec.env` 表示仅对子进程生效的环境覆盖。

## 能力与限制

审核的旧脚本 revision 为 `ac84c7b4a439f703a6dee46faec805105ab5d714`，
依次执行：锁文件同步、格式/Clippy（可选 coverage cfg）、style、
debug/release 构建、默认/all-feature 测试、条件 Miri/sanitizer/fuzz/Loom、
严格文档、README 版本检查、feature matrix、项目 hook、package、coverage、audit。

本次补齐真实矩阵执行、严格 Clippy、coverage cfg、严格文档、README 版本检查、
release 构建、项目 hook、audit 及条件高级 suite 编排。已有显式 `verify` 调用仍
保留打包检查。新的默认顺序先运行 style，并将矩阵和 hook 放在独立的 package
任务之前。锁文件仍只校验，不执行旧脚本的自动同步。构建、测试、普通文档和打包
语义取决于安装的 `rs-infra-verify` revision；必须选择具备文档和实际打包验证能力
的版本。条件 Miri、
AddressSanitizer、fuzz 和 Loom 检查是可选任务；项目存在对应配置时，必须将
任务加入 `.infra/ci/ci.toml`。编排器会安装所需 nightly 组件和固定版本 cargo-fuzz。
Cargo home 管理和构建产物清理仍需由相应工具或工作流负责。
除非项目启用了全部必需任务，编排器通过不能单独证明与旧 CI 完全等价。

本仓库的 `./ci-check.sh` 通过自身二进制和已提交的 `.infra` 配置执行，
保留原有 all-feature 测试与严格 Clippy 门禁，无须另外安装基础设施工具。

## Linux Cargo 构建槽

本地 Linux CI 默认通过
[`cargo-run`](https://github.com/qubit-ltd/rs-infra-cargo) 运行 Cargo 构建和委托给
其他基础设施工具的任务。每个独立构建或委托任务单独申请槽位。共用并发上限的
CI 进程使用相同的 `CARGO_RUN_POOL_DIR` 和 `CARGO_RUN_SLOTS`。

```sh
export CARGO_RUN_POOL_DIR="$HOME/.cache/cargo-run"
export CARGO_RUN_SLOTS=24
./.infra/bin/ci-check.sh
```

CI 优先使用 `PATH` 中的 `cargo-run`，未找到时自动安装固定版本到
本机 rs-infra 缓存。首次安装需要联网，并行 CI 进程共享安装锁。
GitHub Actions 和显式借用调用方构建目录的任务沿用原有执行方式。
本地可以设置 `RS_INFRA_CARGO_RUN=0` 关闭槽位模式。

## 延伸阅读

可通过命令帮助和源码测试了解实际接口。切换到 [English README](README.md)。

## 测试

```bash
# 使用默认 feature 集运行测试
cargo test

# 使用项目声明的全部 feature 集运行测试
cargo test --all-features

# 运行项目 CI 检查
./ci-check.sh

# 检查代码覆盖率
./coverage.sh
```

## 许可证

Copyright (c) 2025 - 2026. Haixing Hu. All rights reserved.

本项目基于 Apache License 2.0 授权。完整许可证文本请参阅
[LICENSE](LICENSE)。

## 贡献

欢迎贡献。请遵循 Rust API 指南，及时更新公共 API 文档与测试，并在提交
Pull Request 前运行 `./align-ci.sh`格式化代码，运行`./ci-check.sh`对齐CI要求。

## 作者

**Haixing Hu** - *Qubit Co. Ltd.*

仓库地址：[https://github.com/qubit-ltd/rs-infra-ci](https://github.com/qubit-ltd/rs-infra-ci)

## 共享 GitHub 工作流的平台选择

下游统一引用 `qubit-ltd/rs-infra-ci/.github/workflows/github-ci.yml@main`。
普通验证默认使用 `verify-os: '["ubuntu-latest"]'`；Windows、macOS 普通测试需要显式指定 runner 列表。
独立的 Ubuntu 规划任务会先读取 workspace package metadata 和可选配置，再分配高级验证 runner；
未配置的 suite 不创建执行任务。
Miri 必须通过 `[package.metadata.rs-infra]` 中的 `miri = true` 启用，
AddressSanitizer 必须通过 `sanitizers = ["address"]` 启用。
兼容旧 `rs-ci` metadata，新配置优先；仅 workspace 成员参与判断，传递依赖不启用检查。
启用后的内存检查默认只使用 Ubuntu。如需增加 macOS，在调用任务的 `with` 中设置
`memory-check-os: '["ubuntu-latest", "macos-26", "macos-26-intel"]'`。
该输入独立于 `verify-os`，仅接受 Ubuntu/macOS runner 标签。Audit 仍默认在 Ubuntu 上启用。

Linux fuzz smoke 一次构建全部目标，默认同时运行最多八个目标。可在调用任务的
`with` 中通过 `fuzz-jobs` 调整上限，设为 `0` 时使用串行的 `cargo fuzz run`。
该参数仅用于 smoke 套件。

新运行及完整重跑会重新解析 `@main`；只重跑失败任务或单个任务会沿用首次运行的共享工作流 SHA。
