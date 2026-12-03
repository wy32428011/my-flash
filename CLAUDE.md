# CLAUDE.md

@AGENTS.md

以上为本项目的共享规范(产品目标、技术栈、架构、安全、测试),所有规则以 `AGENTS.md` 为准,此处不重复。

## Claude Code 专用约定

- 与用户沟通使用简体中文;代码标识符、命令、报错保持原文。
- 开始新功能前先对照 `AGENTS.md` 第 10 节路线,确认处于哪个阶段;不要跳阶段或实现"明确不做"的功能。
- 技术栈变更(如换掉 Tauri/Rust)必须先询问用户,并同步更新 `AGENTS.md`。
- 修改前后端接口时,同时更新 Rust 命令与 tauri-specta 生成的 `src/bindings.ts`(不手改该文件)。
- 声称功能完成前,必须运行 `AGENTS.md` 第 8 节所列检查并如实报告结果;未能运行(如尚未安装 Rust)要明说。
- 前端 UI 工作可使用 `ui-ux-pro-max`、`zustand-5`、`vercel-react-best-practices` 等已有 skill;UI 改动用 `browser-automation` 或 `pnpm tauri dev` 实际查看。
- Windows + Git Bash 环境:路径用正斜杠或加引号;注意下载测试文件放在项目外的临时目录,不要提交到仓库。
