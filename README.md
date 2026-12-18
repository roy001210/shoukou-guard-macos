# 首口值守 — macOS Apple Silicon GitHub 一键构建

这是给 GitHub 网页上传用的精简源码包。不要直接打开 exe，也不需要运行任何命令。

## 生成 Mac 安装包

看 [如何生成Mac安装包.md](如何生成Mac安装包.md)。把所有内容上传到一个新的 GitHub 仓库，Actions 会自动构建。

- .github/workflows/build-macos.yml：推送后自动在 macOS runner 上构建 Apple Silicon 的 .dmg
- src-tauri/tauri.macos.conf.json：macOS 打包配置
- 不需要在本机安装 Rust、Node.js、Xcode

## 适用

Apple 芯片 Mac（M1/M2/M3/M4），macOS 11 或更新。Windows 的 exe 不能直接在 Mac 上运行，必须由 GitHub 构建出 Mac 的 .dmg。