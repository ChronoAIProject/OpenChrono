# OpenChrono

[English](README.md) · **简体中文**

**OpenChrono** 是面向 **Codex**、**Claude Code**、**Antigravity (`agy`)** 等主流插件客户端的 ChronoAI 跨平台工程插件与形式化验证配套 CLI（`openchrono`），围绕 **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)**、ChronoAI 共享基础设施（`NyxID`、`chrono-cd`）与标准 Rust/Verus/Web 技术栈构建。

- **仓库职责边界**：跨语言通用的变更图选测、工作树生命周期、PR 策略与进程回执执行由上游 **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** 负责；`OpenChrono` 承载 ChronoAI 专属基础设施规范（`NyxID`、`chrono-cd`、Rust + 严格 Verus + Web 架构约束）、8 个生命周期技能插件，以及 `openchrono` 二进制工具（`gates`、`logs`、`plan`、`check`、`verus`、`rehearse`、`kit`、`ci`、`frontend-scan`）。
- **支持平台与语言约束**：`openchrono` 全部使用 Rust 编写并用严格 Verus 证明核心决策（`sh` 仅用于 `.chrono-harness/ci/bootstrap.sh`、`.chrono-harness/install-tools.sh` 与 `.chrono-harness/installer/fetch.sh` 这三个工具安装引导脚本，零 Python 与 Node.js 代码）。预编译二进制仅支持 **`linux-x86_64`** 与 **`macos-aarch64`**；若未安装 `openchrono` 或当前平台不受支持，技能会明确报告并停止，绝不将未执行的门禁视为通过。

## “安装插件”与“仓库接入”分别带来什么

仅在客户端安装本插件**不会**自动改动业务仓库，也不会自动开启 CI 门禁：

1. **安装插件后立即可用（零仓库改动）：**
   - Agent 立即获得 4 份共享[工程规范](#共享工程规范guidelines)与 8 个[生命周期技能](#8-个核心生命周期技能skills)。
   - 在**仅配有旧版 `.agents/skills/verify/verify`** 的仓库中，`openchrono plan` 与 `openchrono check` 会直接透传调用该校验器并返回其结果；在**既无 `.chrono-harness/` 也无 `.agents/skills/verify/verify`** 的仓库中，`openchrono plan` 与 `openchrono check` 会返回 `[INPUT-MISSING]` 并停止。各技能直接在现有检出、分支与仓库原生 `--locked` 构建/测试命令上工作，如实列出未执行的 Chrono Harness 与 Verus 门禁，**绝不会**在用户未要求时擅自启动仓库接入。
2. **显式通过 [project-setup](skills/project-setup/SKILL.md) 完成仓库接入后启用：**
   - **Chrono Harness 本地与 GitHub 同源 CI**（[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)）：提交 `.chrono-harness/` 下的 `FILEMAP.json` 与 `projects.json` 依赖图选测、SHA-256 进程回执核验（`openchrono check`）、干净快照门禁、`contract_freeze` 两步解冻、Rust 生产函数契约盘点（`rust-contracts`）、严格 Verus 形式化证明（`openchrono verus`）、`chrono-worktree` 隔离与 `chrono-pr` 交付。
   - **ChronoAI 后端扩展门禁**（[样板工程](skills/verify/examples/chrono-harness-backend/README.md) · [后端门禁规范](guidelines/chrono-harness-ci.md#complete-backend-ci-gate-suite)）：通过经过严格 Verus 证明的 `openchrono gates`（`crates/openchrono`）执行 Crate 内外部依赖边界检查（`boundaries`；`cargo-deny` 与 `cargo-semver-checks` 通过 `external_checks` 按需选装）、基于 `tree-sitter-verus` 语法树的 `verus-boundary` 控制流检查（`boundary-flow`）、绑定目标函数的证明改错门禁（`proof-controls`）以及指定单测名称的变异门禁（`unit-mutants`）。
   - **服务端强制作业门禁**：需由仓库管理员在 GitHub 分支保护/Ruleset 中将 `check` 设为必需状态检查，并在使用 Dependabot 自动合并前开启仓库的 **Allow auto-merge** 选项。

### 仅使用工程规范（暂不接入 Chrono Harness）

暂不便改造目录接入 `.chrono-harness/` 的仓库，可直接按“仅规范模式”使用本插件（或在自身 `AGENTS.md` / `CLAUDE.md` 中链接 [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md)）。Agent 只读取 1 页核心准则和当前任务涉及的专题章节，调用仓库原有的 `--locked` 构建与测试命令，并将未配置的 Harness 门禁标记为未验证。

## 安装插件与已发布 CLI

| Agent Harness | 安装或加载方式 |
| --- | --- |
| **Codex** | 执行 `codex plugin marketplace add ChronoAIProject/OpenChrono`，再执行 `codex plugin add openchrono@openchrono` |
| **Claude Code** | 执行 `/plugin install openchrono --marketplace ChronoAIProject/OpenChrono`（或单次会话 `claude --plugin-dir /path/to/OpenChrono`） |
| **Antigravity (`agy`)** | 执行 `agy plugin install https://github.com/ChronoAIProject/OpenChrono`（或本地目录 `agy plugin install /path/to/OpenChrono`） |
| **其他支持插件的 Agent Harness** | 直接读取仓库根目录遵循 Agent Plugins 1.0.0 标准的 `plugin.json` |

### 安装指定已发布版本（`plugin-v0.5.7` / CLI `v0.5.7`）

1. **锁定已发布的插件标签版本**：检出附注插件标签（`git clone --branch plugin-v0.5.7 --depth 1 https://github.com/ChronoAIProject/OpenChrono.git`，打在已写入 `v0.5.7` CLI SHA-256 校验和的提交上），将客户端指向该本地检出目录（`claude --plugin-dir ./OpenChrono`、`agy plugin install ./OpenChrono`），或导出确定性独立压缩包（`mise exec -- openchrono kit export ./openchrono-plugin-v0.5.7.zip --root ./OpenChrono`）。
2. **通过 `mise` 锁定已发布的 `openchrono` 二进制**（参见 [`skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml`](skills/verify/examples/chrono-harness-backend/.config/mise/conf.d/openchrono.toml) 与 [GitHub Releases](https://github.com/ChronoAIProject/OpenChrono/releases/tag/v0.5.7)）：

   ```toml
   # .config/mise/conf.d/openchrono.toml
   [tools."http:openchrono"]
   version = "0.5.7"
   bin = "openchrono"
   [tools."http:openchrono".platforms]
   linux-x64 = { url = "https://github.com/ChronoAIProject/OpenChrono/releases/download/v0.5.7/openchrono-linux-x86_64", checksum = "sha256:eb9543e233b06b933bd5e28e1f8d68e277ac1b7e08b24ac7a229aa91830e3d9d" }
   macos-arm64 = { url = "https://github.com/ChronoAIProject/OpenChrono/releases/download/v0.5.7/openchrono-macos-aarch64", checksum = "sha256:8c5e597883ddacd0201edc5781a9976a21010a75900869fcd1b51e1014b2649f" }
   ```

   然后运行 `mise trust && mise install && mise exec -- openchrono --version`。

## 共享工程规范（`guidelines/`）

各技能先读取 1 页核心准则，再按任务按需加载唯一归属的专题章节：

- [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md) — 单页必读核心不变量、无 Harness 独立使用方式，以及“主题 → 唯一归属章节与验收证据”路由表
- [guidelines/standard-patterns.md](guidelines/standard-patterns.md) — 单点权威实现规范：NyxID 鉴权、定时任务、四层幂等、跨系统原子长操作、背压限流、多副本 fence、Redis/Valkey 规则、五步迁移、实时事件流与长周期任务
- [guidelines/delivery-and-ops.md](guidelines/delivery-and-ops.md) — 分支与合并证据、依赖准入规则、ChronoAI 官方包成熟度与基准版本、Dependabot 升级、`chrono-cd` 部署及新旧版本并存滚动上线
- [guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md) — Chrono Harness 接入、Crate 内外部依赖边界规则、8 道后端 CI 门禁，以及 `verus-boundary` 机械 I/O 写法与扫描边界

## 8 个核心生命周期技能（`skills/`）

| 研发阶段 | 技能名称 | 核心职责 |
| --- | --- | --- |
| **1. 仓库接入** | [project-setup](skills/project-setup/SKILL.md) | 仅在用户显式要求新建或接入仓库时执行 Chrono Harness、官方包、Dependabot 与 `chrono-cd` 配置 |
| **2. 架构设计** | [architect](skills/architect/SKILL.md) | 编码前设计模块边界、鉴权、状态与运行库选型、多副本协调与零停机迁移方案 |
| **3. 挑刺评审** | [interrogate](skills/interrogate/SKILL.md) | 基于最小反例对设计方案、PR Diff、依赖升级与权限/密钥/隐私边界做只读红队审查；以及基于提交历史与代码计数的[前端架构评审](skills/interrogate/references/frontend-architecture.md)（`openchrono frontend-scan`） |
| **4. 编码实现** | [implement](skills/implement/SKILL.md) | 在 ChronoAI 仓库中完成功能开发、重构或经用户确认的缺陷修复，完成后自动触发 `verify` |
| **5. 验证门禁** | [verify](skills/verify/SKILL.md) | 执行 Chrono Harness 本地 CI（`openchrono check`）、严格 Verus 验证（`openchrono verus`）与真实调用方验收 |
| **6. 故障排查** | [whythishappened](skills/whythishappened/SKILL.md) | 本地复现排障、Harness 回执诊断或显式授权的 `chrono-cd` 线上日志只读排查（`openchrono logs`）；先讲清根因并请示确认后再进 `implement` |
| **7. 本地运行** | [deploy-local](skills/deploy-local/SKILL.md) | 本地开发启动（`mise run app-dev`）、三副本故障接管验收（`mise run app-dev check`）及本地 `chrono-cd` 演练（`openchrono rehearse`） |
| **8. 协同交付** | [ship-change](skills/ship-change/SKILL.md) | 多 Agent `chrono-worktree` 并行协同、PR 准备、预发布验收与 `@sha256` 摘要晋级 |

## 后端 CI 样板工程

双 Crate Rust 工作区与 Chrono Harness + 严格 Verus + `openchrono gates` 扩展门禁接线示例见 [skills/verify/examples/chrono-harness-backend](skills/verify/examples/chrono-harness-backend/README.md) 与 [guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md)。

## 自举治理与校验本插件仓库

OpenChrono 对本仓库自身执行同一套工程规范：

- `.chrono-harness/` 基于 [`chrono-harness-copier`](https://github.com/chrono-harness/chrono-harness-copier) 安装（记录于 `.chrono-harness/template-answers.yml`，支持无冲突 `copier update`），根目录 `CLAUDE.md` 与 `AGENTS.md` 由 `chrono-instructions` 生成并在项目指引区链接 [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md)。`openchrono kit export` 导出独立插件包时排除根目录 `AGENTS.md` 与 `CLAUDE.md`（且继续禁止 `.agents/`、`.claude/` 与 `.openchrono/`），`.github/workflows/check.yml` 执行 Chrono Harness 检查（根插件清单受 `contract_freeze` 冻结保护，`crates/openchrono` 通过严格 Verus、`rust-contracts`、`rustfmt`、`clippy -D warnings`、`cargo-deny` 与 `openchrono gates` 自检）。
- GitHub `main` 分支已启用 Ruleset 强制保护：所有变更须经 Pull Request、通过必需状态检查 `check` 并以合并提交（`--no-ff`）合入，禁止强推与删分支，并已开启 **Allow auto-merge** 仅对通过 `check` 的兼容型 Dependabot 升级（`>= 1.0` 稳定依赖的单项次版本或补丁更新）自动合并。
- 日常开发保持主检出干净停留在 `main`，统一在独立的 `chrono-worktree` 工作树中修改与验证。

```sh
mise trust && mise run harness-setup
mise exec -- cargo run --quiet --locked --manifest-path crates/openchrono/Cargo.toml --target-dir .chrono-harness/state/openchrono-cargo -- check --json
```
