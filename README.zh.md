# OpenChrono

[English](README.md) · **简体中文**

**OpenChrono** 是基于 **[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)** 构建、并直接提炼自 **NyxID**、**CMA** 与 **Lean4Human** 生产实战经验的 ChronoAI 跨平台 Agent 工程插件。

任何加载并使用本插件的业务仓库（Client Repository）都将自动继承：

- **Chrono Harness 全套本地与 GitHub 同源防伪 CI**（[Chrono Harness](https://github.com/chrono-harness/chrono-harness-main)）：基于 `FILEMAP.json` 显式依赖图的增量选测、本地与 GitHub Actions 完全一致的执行与 SHA-256 进程回执核验、干净提交快照门禁、`contract_freeze` 关键契约两步解冻、Rust 生产函数契约全覆盖盘点（`rust-contracts`）、严格 Verus 形式化证明（`--no-cheating --no-external-by-default`）、`chrono-worktree` 多 Agent 工作树隔离以及绑定提交 SHA 的 `chrono-pr` 交付流程。
- **ChronoAI 后端 CI 扩展门禁**（[后端 CI 样板工程](skills/verify/examples/chrono-harness-backend/README.md) · [门禁执行器](skills/verify/scripts/backend_gates.py)）：直接作为 Chrono Harness 动作挂载运行，覆盖 **Crate 分层依赖边界与 SemVer/漏洞审计（`boundaries`）**、**`verus-boundary` 豁免函数防藏分支检查（`boundary-flow`）**、**证明故意改错反例门禁（`proof-controls`）** 与 **单元测试故意改错变异门禁（`unit-mutants`）**。
- **ChronoAI 官方基础库、基础设施与标准研发方法论**：统一采用 **`nyxid-client`**（Rust）、**`@nyxids/oauth-core`** 与 **`@nyxids/oauth-react`**（前端 OAuth PKCE）、**`@chronoai/nyx-assistant-sdk`**、**`chrono-app-runtime`**、**`chrono-kameo-es`**、**`summer` / `summer-web` / `summer-job`**、**`meteroid-utoipa`**、**`chrono-cd-telemetry`**，以及 MongoDB 唯一权威 + Valkey/Redis 五铁律与投影、带 fence 的多副本协同、五步零停机数据迁移与 **`chrono-cd`** 不可变 `@sha256` 摘要晋级上线流程。

本仓库仅包含纯粹的跨平台插件清单、4 份集中式工程规范与 8 个零重叠生命周期工作流技能（不含宿主 `.agents`、`.claude`、`AGENTS.md` 或 `CLAUDE.md`），开箱适用于 **Codex**、**Claude Code**、**Antigravity (`agy`)** 等所有主流支持插件的 Agent Harness。

## 安装插件

| Agent Harness | 安装或加载方式 |
| --- | --- |
| **Codex** | 执行 `codex plugin marketplace add ChronoAIProject/OpenChrono`，再执行 `codex plugin add openchrono@openchrono` |
| **Claude Code** | 执行 `/plugin install openchrono --marketplace ChronoAIProject/OpenChrono`（或单次会话 `claude --plugin-dir /path/to/OpenChrono`） |
| **Antigravity (`agy`)** | 执行 `agy plugin install https://github.com/ChronoAIProject/OpenChrono`（或本地目录 `agy plugin install /path/to/OpenChrono`） |
| **其他支持插件的 Agent Harness** | 直接读取仓库根目录遵循 Agent Plugins 1.0.0 标准的 `plugin.json` |

## 共享工程规范（`guidelines/`）

所有工作流技能统一引用 `guidelines/` 下源自 NyxID、CMA 与 Lean4Human 的 4 份权威规范：

- [guidelines/engineering-guidelines.md](guidelines/engineering-guidelines.md) — 核心架构不变量、**包边界与分层隔离规范**、**包依赖准入与统一规范**、ChronoAI 官方内部库/SDK 清单与变更验收证据矩阵
- [guidelines/standard-patterns.md](guidelines/standard-patterns.md) — “遇到什么用什么”标准实现手册：NyxID 双通道鉴权、3 类定时任务、**四层端到端幂等**、**长事务跨系统原子操作（All-or-Nothing）**、**高并发背压与过载保护**、多副本 fence 互斥、Redis/Valkey 五铁律与查询投影、五步零停机数据迁移、**实时事件流**、**有 Agent 与人工参与的长时间任务**
- [guidelines/delivery-and-ops.md](guidelines/delivery-and-ops.md) — `dev` + `chrono-worktree` 分支规范、Main Merge Guard 预发布到生产 `@sha256` 摘要免重编晋级、合并与发布的证据要求、标准库发版与 Dependabot 自动升级、`chrono-cd` 持续部署与日志追踪、新旧版本并存期间的上线规则
- [guidelines/chrono-harness-ci.md](guidelines/chrono-harness-ci.md) — Chrono Harness 接入方式、`.chrono-harness/` 必需登记清单与 8 道后端完整 CI 门禁

## 8 个核心生命周期技能（`skills/`）

| 研发阶段 | 技能名称 | 核心职责 |
| --- | --- | --- |
| **1. 仓库接入** | [project-setup](skills/project-setup/SKILL.md) | 新建全栈应用/标准库或将存量仓库接入 Chrono Harness、ChronoAI 官方包、Dependabot 与 `chrono-cd` |
| **2. 架构设计** | [architect](skills/architect/SKILL.md) | 编码前设计模块边界、NyxID 鉴权、`chrono-app-runtime` / `chrono-kameo-es` 状态选型、多副本 fence 与五步数据迁移 |
| **3. 挑刺评审** | [interrogate](skills/interrogate/SKILL.md) | 基于真实反例对设计方案、PR Diff、依赖升级与权限/密钥/隐私安全边界做只读红队审查 |
| **4. 编码实现** | [implement](skills/implement/SKILL.md) | 按 ChronoAI 标准完成前后端、Verus 契约与 MongoDB/Valkey 开发或重构，完成后自动触发 `verify` |
| **5. 验证门禁** | [verify](skills/verify/SKILL.md) | 统一执行 Chrono Harness 本地 CI、严格 Verus 证明（`verus.sh`）、`backend_gates.py` 四道扩展门禁与调用方/多副本验收 |
| **6. 故障排查** | [whythishappened](skills/whythishappened/SKILL.md) | 本地复现排障、Harness 回执诊断或经生产 NyxID 只读查 `chrono-cd` 线上日志；先讲清根因并请示确认后再进 `implement` |
| **7. 本地运行** | [deploy-local](skills/deploy-local/SKILL.md) | 本地开发启动（`mise run app-dev`）、三副本故障接管验收（`app-dev check` / `lab-up`）及本地 `chrono-cd` 演练 |
| **8. 协同交付** | [ship-change](skills/ship-change/SKILL.md) | 统筹多 Agent `chrono-worktree` 并行开发、`chrono-pr` 提单合并 `dev`、预发布验收、生产 `@sha256` 摘要晋级与紧急 `hotfix/` |

## 后端 CI 样板工程

完整的双 Crate Rust 工作区与 Chrono Harness + 严格 Verus + 扩展后端门禁接线示例见 [skills/verify/examples/chrono-harness-backend](skills/verify/examples/chrono-harness-backend/README.md) 与 [backend_gates.py](skills/verify/scripts/backend_gates.py)。

## 校验本插件仓库（Chrono Harness 硬门禁）

本仓库自身也采用 Chrono Harness 硬门禁治理（`.chrono-harness/` 与 `.github/workflows/check.yml`，根插件清单受 `contract_freeze` 冻结保护，且不生成宿主 `AGENTS.md` / `CLAUDE.md`）：

```sh
mise trust && mise run harness-setup
python3 -B skills/verify/scripts/local_ci.py check --json
```
